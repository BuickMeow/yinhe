//! MIDI 设备输入（midir 封装）。
//!
//! - 枚举系统 MIDI 输入端口（macOS: CoreMIDI / Windows: winmm / Linux: ALSA / Android: NDK）。
//! - 打开端口后由 midir 回调线程解析消息并推入无锁环形队列，
//!   UI/MIDI 消费方按需 drain()，不阻塞回调线程。
//! - 事件解析见 events（纯函数，可单测）；每条事件保留原始时间戳与换算后的
//!   `Instant`，录音落点不再依赖 UI 帧率。

mod error;
pub mod events;

pub use error::MidiIoError;
pub use events::{MidiEvent, parse_event};

use midir::{MidiInput, MidiInputConnection};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// 输入队列容量。物理键盘/控制器按帧批量消费，留出足够突发余量；
/// 队列满时丢弃新事件并计数（绝不阻塞 CoreMIDI 回调）。
const QUEUE_CAPACITY: usize = 8192;

/// 一条带时间戳的 MIDI 输入事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedMidiEvent {
    /// 后端原始时间戳（微秒）。midir 文档保证各后端使用微秒。
    pub timestamp_us: u64,
    /// 由流内首条事件锚定的单调 `Instant`，用于录音等相对时间计算。
    pub instant: Instant,
    pub event: MidiEvent,
}

/// 枚举系统全部 MIDI 输入端口名（按系统顺序）。
pub fn list_input_ports() -> Result<Vec<String>, MidiIoError> {
    let input = MidiInput::new("yinhe")?;
    Ok(input
        .ports()
        .iter()
        .filter_map(|p| input.port_name(p).ok())
        .collect())
}

/// 已打开的 MIDI 输入流。
///
/// midir 回调线程把已解析消息推入内部无锁队列；消费方调用 `drain` 取走。
/// Drop 时自动断开端口。
pub struct MidiInputStream {
    _conn: MidiInputConnection<()>,
    consumer: rtrb::Consumer<TimedMidiEvent>,
    dropped: Arc<AtomicU64>,
}

/// 把后端微秒时间戳锚定到墙钟 `Instant`：首条事件锚定当前时刻，
/// 后续按微秒差平移（不依赖 UI drain 节奏）。
fn map_timestamp(anchor: &mut Option<(u64, Instant)>, timestamp_us: u64) -> Instant {
    let now = Instant::now();
    match anchor {
        Some((base_ts, base_at)) if timestamp_us >= *base_ts => {
            *base_at + Duration::from_micros(timestamp_us - *base_ts)
        }
        Some(_) => now,
        None => {
            *anchor = Some((timestamp_us, now));
            now
        }
    }
}

/// 构造 midir 回调：解析事件、按流内时间戳锚定 `Instant`、先旁路实时 sink 再入 UI 队列。
fn make_callback<F>(
    mut producer: rtrb::Producer<TimedMidiEvent>,
    dropped: Arc<AtomicU64>,
    mut live_sink: Option<F>,
) -> impl FnMut(u64, &[u8], &mut ()) + Send + 'static
where
    F: FnMut(&TimedMidiEvent) + Send + 'static,
{
    let mut anchor: Option<(u64, Instant)> = None;
    move |timestamp_us: u64, data: &[u8], _: &mut ()| {
        let Some(event) = parse_event(data) else {
            return;
        };
        let event = TimedMidiEvent {
            timestamp_us,
            instant: map_timestamp(&mut anchor, timestamp_us),
            event,
        };
        if let Some(sink) = live_sink.as_mut() {
            sink(&event);
        }
        if producer.push(event).is_err() {
            dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// 只走实时旁路回调的虚拟目的端回调：不分配 UI 队列、不写入无人消费的 ring。
fn make_live_only_callback<F>(mut live_sink: F) -> impl FnMut(u64, &[u8], &mut ()) + Send + 'static
where
    F: FnMut(&TimedMidiEvent) + Send + 'static,
{
    let mut anchor: Option<(u64, Instant)> = None;
    move |timestamp_us: u64, data: &[u8], _: &mut ()| {
        let Some(event) = parse_event(data) else {
            return;
        };
        let event = TimedMidiEvent {
            timestamp_us,
            instant: map_timestamp(&mut anchor, timestamp_us),
            event,
        };
        live_sink(&event);
    }
}

impl MidiInputStream {
    /// 打开指定名字的输入端口；找不到返回 PortNotFound。
    ///
    /// 每次打开都会新建 midir 客户端（midir 0.10+ 的 connect 拿走所有权）。
    pub fn open(name: &str) -> Result<Self, MidiIoError> {
        Self::open_with(name, None::<fn(&TimedMidiEvent)>)
    }

    /// 同 [`Self::open`]，并允许在 CoreMIDI 回调线程注册一个实时旁路回调
    /// （例如转发给音频引擎的独立无锁队列）。回调在事件入 UI 队列前调用，
    /// 必须非阻塞；它不消费 UI 队列，录音/显示仍可通过 `drain()` 获得同一批事件。
    pub fn open_with<F>(name: &str, live_sink: Option<F>) -> Result<Self, MidiIoError>
    where
        F: FnMut(&TimedMidiEvent) + Send + 'static,
    {
        let input = MidiInput::new("yinhe")?;
        let ports = input.ports();
        let port = ports
            .iter()
            .find(|p| input.port_name(p).as_deref() == Ok(name))
            .ok_or_else(|| MidiIoError::PortNotFound(name.to_string()))?;
        let port_name = input.port_name(port)?;
        let (producer, consumer) = rtrb::RingBuffer::new(QUEUE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let callback = make_callback(producer, Arc::clone(&dropped), live_sink);
        let conn = input.connect(port, &port_name, callback, ())?;
        Ok(Self {
            _conn: conn,
            consumer,
            dropped,
        })
    }

    /// 创建一个虚拟 MIDI 输入目的端（其他进程/应用可作为输出端口连接发送）。
    ///
    /// 适用于独立软音源；macOS/Linux 等 Unix 平台由 midir 虚拟端口实现。
    #[cfg(unix)]
    pub fn open_virtual(port_name: &str) -> Result<Self, MidiIoError> {
        Self::open_virtual_with(port_name, None::<fn(&TimedMidiEvent)>)
    }

    /// 同 [`Self::open_virtual`]，并允许注册实时旁路回调（语义同 [`Self::open_with`]）。
    #[cfg(unix)]
    pub fn open_virtual_with<F>(port_name: &str, live_sink: Option<F>) -> Result<Self, MidiIoError>
    where
        F: FnMut(&TimedMidiEvent) + Send + 'static,
    {
        use midir::os::unix::VirtualInput;
        let input = MidiInput::new("yinhe")?;
        let (producer, consumer) = rtrb::RingBuffer::new(QUEUE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let callback = make_callback(producer, Arc::clone(&dropped), live_sink);
        let conn = input.create_virtual(port_name, callback, ())?;
        Ok(Self {
            _conn: conn,
            consumer,
            dropped,
        })
    }

    /// 创建一个**仅实时旁路**的虚拟 MIDI 输入目的端。
    ///
    /// 与 [`Self::open_virtual_with`] 相同地注册实时回调，但不分配也不写入
    /// UI 消费队列：独立软音源（无人调用 `drain`）不会因队列满产生无意义的
    /// 丢弃计数与内存写入。仅在 Unix/macOS 上可用。
    #[cfg(unix)]
    pub fn open_virtual_live<F>(port_name: &str, live_sink: F) -> Result<Self, MidiIoError>
    where
        F: FnMut(&TimedMidiEvent) + Send + 'static,
    {
        use midir::os::unix::VirtualInput;
        let input = MidiInput::new("yinhe")?;
        // 保留一个永不写入的 consumer 占位（接口形状与普通输入流一致）。
        let (_producer, consumer) = rtrb::RingBuffer::new(1);
        let callback = make_live_only_callback(live_sink);
        let conn = input.create_virtual(port_name, callback, ())?;
        Ok(Self {
            _conn: conn,
            consumer,
            dropped: Arc::new(AtomicU64::new(0)),
        })
    }

    /// 取出队列中全部事件（按到达顺序）。
    pub fn drain(&mut self) -> Vec<TimedMidiEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.consumer.pop() {
            out.push(ev);
        }
        out
    }

    /// 队列满导致丢弃的事件数（累计）。
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use midir::MidiOutput;
    use midir::os::unix::VirtualOutput;
    use std::sync::atomic::AtomicUsize;
    use std::thread;

    static NEXT_PORT: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn virtual_source_preserves_order_and_timestamps_for_channel_messages() {
        let id = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let name = format!("yinhe-midi-io-test-{}-{id}", std::process::id());
        let output = MidiOutput::new("yinhe-midi-io-test-out").expect("创建 MIDI 输出");
        let mut conn = output.create_virtual(&name).expect("创建虚拟 MIDI 源");

        let live_seen: Arc<std::sync::Mutex<Vec<MidiEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut input = None;
        for _ in 0..200 {
            let seen = Arc::clone(&live_seen);
            if let Ok(stream) = MidiInputStream::open_with(
                &name,
                Some(move |item: &TimedMidiEvent| {
                    seen.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(item.event.clone());
                }),
            ) {
                input = Some(stream);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let mut input = input.expect("虚拟源应能被 MidiInputStream 发现");

        let sent: [&[u8]; 7] = [
            &[0x90, 60, 100],
            &[0xB1, 64, 127],
            &[0xE2, 0x00, 0x60],
            &[0xC3, 42],
            &[0xD4, 33],
            &[0xA5, 67, 77],
            &[0x80, 60, 0],
        ];
        for msg in sent {
            conn.send(msg).expect("发送 MIDI");
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got: Vec<TimedMidiEvent> = Vec::new();
        while got.len() < sent.len() && Instant::now() < deadline {
            got.extend(input.drain());
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(got.len(), sent.len(), "全部 7 条消息都必须收到，不能丢");

        let expected = vec![
            MidiEvent::NoteOn {
                channel: 0,
                key: 60,
                velocity: 100,
            },
            MidiEvent::ControlChange {
                channel: 1,
                controller: 64,
                value: 127,
            },
            MidiEvent::PitchBend {
                channel: 2,
                value: 0x3000,
            },
            MidiEvent::ProgramChange {
                channel: 3,
                program: 42,
            },
            MidiEvent::ChannelPressure {
                channel: 4,
                value: 33,
            },
            MidiEvent::PolyphonicPressure {
                channel: 5,
                key: 67,
                value: 77,
            },
            MidiEvent::NoteOff {
                channel: 0,
                key: 60,
            },
        ];
        let events: Vec<MidiEvent> = got.iter().map(|e| e.event.clone()).collect();
        assert_eq!(events, expected);
        let live = live_seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // 旁路回调同样收到全部事件，且顺序一致（UI 队列与音频队列各一份）。
        assert_eq!(live, expected, "实时旁路回调应收到与 drain 相同的事件");
        assert!(
            got.windows(2)
                .all(|w| w[0].timestamp_us <= w[1].timestamp_us),
            "时间戳不应倒退: {:?}",
            got.iter().map(|e| e.timestamp_us).collect::<Vec<_>>()
        );
        assert!(
            got.windows(2).all(|w| w[0].instant <= w[1].instant),
            "Instant 映射不应倒退"
        );
        assert_eq!(input.dropped(), 0, "低速率测试不应触发队列丢弃");
    }
    #[test]
    fn virtual_live_destination_forwards_without_ui_queue() {
        let id = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let name = format!("yinhe-midi-io-live-{}-{id}", std::process::id());
        let seen: Arc<std::sync::Mutex<Vec<MidiEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_cb = Arc::clone(&seen);
        let mut live = MidiInputStream::open_virtual_live(&name, move |item| {
            seen_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(item.event.clone());
        })
        .expect("创建 live-only 虚拟目的端");

        let mut conn = None;
        for _ in 0..200 {
            let output = MidiOutput::new("yinhe-midi-io-live-out").expect("创建 MIDI 输出");
            let port = output
                .ports()
                .into_iter()
                .find(|p| output.port_name(p).ok().as_deref() == Some(name.as_str()));
            if let Some(port) = port
                && let Ok(c) = output.connect(&port, "yinhe-live-test")
            {
                conn = Some(c);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let mut conn = conn.expect("应能连接到 live-only 虚拟目的端");
        conn.send(&[0x90, 60, 100]).expect("发送 NoteOn");
        conn.send(&[0x80, 60, 0]).expect("发送 NoteOff");

        let deadline = Instant::now() + Duration::from_secs(2);
        while seen.lock().unwrap().len() < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        let got = seen.lock().unwrap().clone();
        assert_eq!(
            got,
            vec![
                MidiEvent::NoteOn {
                    channel: 0,
                    key: 60,
                    velocity: 100
                },
                MidiEvent::NoteOff {
                    channel: 0,
                    key: 60
                },
            ]
        );
        assert_eq!(live.dropped(), 0);
        assert!(live.drain().is_empty(), "live-only 不写 UI 队列");
    }
}
