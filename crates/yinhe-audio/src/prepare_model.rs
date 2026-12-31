use std::sync::Arc;

use yinhe_core::YinModel;

use crate::audio_model::{
    AudioEvent, AudioModel, ChannelAudioEvent, ControlEvent, PreparedModel, SortedCC,
    flatten_automation_to_cc_events_filtered,
};

/// 全曲时长（秒）：MIDI/自动化末尾与音频片段末尾取大者。
pub(crate) fn model_duration_seconds(model: &YinModel) -> f64 {
    // 音频片段按秒存储，0 BPM 剪切后需要跟着左移/截断。
    let audio_end = model
        .tracks
        .iter()
        .flat_map(|t| t.audio_clips.iter())
        .filter_map(|c| {
            model
                .tempo_map
                .cut_clip_times(c.start_seconds, c.end_seconds())
        })
        .map(|(_, end)| end)
        .fold(0.0, f64::max);
    model
        .tempo_map
        .tick_to_seconds(model.view_tick_length())
        .max(audio_end)
}

/// Build `PreparedModel` on a worker thread (no `&mut AudioEngine` needed).
/// This is the expensive part; the result is applied cheaply on the audio thread.
///
/// `density`: Linear/Curve 自动化段的中间事件 tick 间隔。
/// 不接收 AM M/S 旁通：所有 lane 全量展平，旁通由 dispatch 动态掩码负责。
pub(crate) fn prepare_model(
    model: &Arc<YinModel>,
    sample_rate: u32,
    density: u32,
    midi_only: bool,
) -> PreparedModel {
    #[cfg(feature = "tracy")]
    let _prepare_span = tracy_client::span!("Audio::PrepareModel");
    let cc_events = {
        #[cfg(feature = "tracy")]
        let _flatten_span = tracy_client::span!("Audio::FlattenCC");
        flatten_automation_to_cc_events_filtered(model, density, midi_only)
    };

    let duration_samples = (model_duration_seconds(model) * sample_rate as f64) as u64;
    let sysex_timeline = crate::midi_device::build_sysex_timeline(model);

    PreparedModel {
        model: AudioModel::from_model(model),
        yin_model: Arc::clone(model),
        cc_events,
        sysex_timeline,
        duration_samples,
    }
}

/// Notes-only 准备：只换模型引用与派生快照，不再构建任何音符副本。
///
/// 旧的「dirty 桶 + `audible_notes` 增量」整条链已删除：dispatch 直接从
/// `YinModel.notes[key]` 顺序读，力度过滤/0 BPM 剪切在派发时逐音符现算。
pub(crate) fn prepare_notes(
    model: &Arc<YinModel>,
    sample_rate: u32,
) -> (AudioModel, Arc<YinModel>, u64) {
    let duration_samples = (model_duration_seconds(model) * sample_rate as f64) as u64;
    (
        AudioModel::from_model(model),
        Arc::clone(model),
        duration_samples,
    )
}

/// 从展平后的播放事件流提取每通道会使用到的 `(bank_msb, bank_lsb, program)`。
///
/// 初值对应通道默认状态（program=0 / bank=0）及鼓组声明（bank=128）；按事件
/// 顺序应用 CC0/CC32/ProgramChange，记录每次状态变化。音色库加载等待期用它
/// 预展开实际会用到的 SF2 preset，避免首次 NoteOn 在音频线程上触发惰性展开。
pub(crate) fn used_programs_by_channel(
    cc_events: &[SortedCC],
    percussion_declarations: &[(u16, bool)],
) -> Vec<Vec<(u8, u8, u8)>> {
    const CHANNELS: usize = 256;
    let mut bank = [0u8; CHANNELS];
    let mut bank_lsb = [0u8; CHANNELS];
    let mut program = [0u8; CHANNELS];
    for &(ch, on) in percussion_declarations {
        if let Some(b) = bank.get_mut(ch as usize) {
            *b = if on { 128 } else { 0 };
        }
    }
    fn record(used: &mut [Vec<(u8, u8, u8)>], ch: usize, state: (u8, u8, u8)) {
        if let Some(list) = used.get_mut(ch)
            && !list.contains(&state)
        {
            list.push(state);
        }
    }
    let mut used = vec![Vec::new(); CHANNELS];
    for ch in 0..CHANNELS {
        record(&mut used, ch, (bank[ch], bank_lsb[ch], program[ch]));
    }
    let raw_cc = |value: f32| value.round().clamp(0.0, 127.0) as u8;
    for ev in cc_events {
        let ch = ev.channel as usize;
        if ch >= CHANNELS {
            continue;
        }
        match ev.event {
            AudioEvent::Cc {
                controller: 0,
                value,
            } => {
                let vi = raw_cc(value);
                // 与 ChannelState::process_control 一致：鼓 bank 128 拒绝 <120 的 CC0。
                if (bank[ch] != 128 || (120..=127).contains(&vi)) && bank[ch] != vi {
                    bank[ch] = vi;
                    record(&mut used, ch, (bank[ch], bank_lsb[ch], program[ch]));
                }
            }
            AudioEvent::Cc {
                controller: 32,
                value,
            } => {
                let vi = raw_cc(value);
                if bank_lsb[ch] != vi {
                    bank_lsb[ch] = vi;
                    record(&mut used, ch, (bank[ch], bank_lsb[ch], program[ch]));
                }
            }
            AudioEvent::ProgramChange(p) => {
                if program[ch] != p {
                    program[ch] = p;
                    record(&mut used, ch, (bank[ch], bank_lsb[ch], program[ch]));
                }
            }
            AudioEvent::Channel(ChannelAudioEvent::ProgramChange(p)) => {
                if program[ch] != p {
                    program[ch] = p;
                    record(&mut used, ch, (bank[ch], bank_lsb[ch], program[ch]));
                }
            }
            AudioEvent::Channel(ChannelAudioEvent::Control(ControlEvent::Raw(0, value))) => {
                let vi = value.min(127);
                if (bank[ch] != 128 || (120..=127).contains(&vi)) && bank[ch] != vi {
                    bank[ch] = vi;
                    record(&mut used, ch, (bank[ch], bank_lsb[ch], program[ch]));
                }
            }
            AudioEvent::Channel(ChannelAudioEvent::Control(ControlEvent::Raw(32, value))) => {
                let vi = value.min(127);
                if bank_lsb[ch] != vi {
                    bank_lsb[ch] = vi;
                    record(&mut used, ch, (bank[ch], bank_lsb[ch], program[ch]));
                }
            }
            _ => {}
        }
    }
    used
}

/// dispatch 时的可听性判定：力度过滤 + 0 BPM 剪切。
///
/// 返回截断后的 `end_tick`；`None` = 这个音符不发声。
/// 逐音符现算的成本 = 一次比较 + 一次 skip-range 查找（通常为空），
/// 整曲只随光标顺序扫一遍，不需要预构建 `audible_notes` 副本。
#[inline]
pub(crate) fn audible_end(
    model: &YinModel,
    note: &yinhe_types::Note,
    ignore_velocity: u8,
) -> Option<u32> {
    if note.velocity <= ignore_velocity {
        return None;
    }
    model
        .tempo_map
        .playable_note_end(note.start_tick, note.end_tick)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use yinhe_core::{ChannelInstrument, ConductorData, NoteEvent, TrackData, YinModel};
    use yinhe_types::{AutomationEvent, PcEvent, SegmentShape};

    use crate::audio_model::{AudioModel, flatten_automation_to_cc_events_filtered};

    use super::{audible_end, used_programs_by_channel};

    fn note(start: u32, end: u32, key: u8, velocity: u8) -> NoteEvent {
        NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity,
        }
    }

    fn model_with(notes: Vec<NoteEvent>) -> YinModel {
        let mut m = YinModel::default();
        m.load_track_notes(vec![notes]);
        m.rebuild();
        m
    }

    fn first(model: &YinModel, key: usize) -> yinhe_types::Note {
        model.notes[key].iter().next().copied().expect("note")
    }

    /// 力度 ≤ 阈值不发声；> 阈值按原样发声。
    #[test]
    fn velocity_threshold_filters_at_dispatch() {
        let m = model_with(vec![
            note(0, 10, 60, 0),
            note(10, 20, 60, 1),
            note(20, 30, 60, 2),
            note(30, 40, 60, 100),
        ]);
        assert_eq!(audible_end(&m, &first(&m, 60), 1), None, "vel 0 被过滤");
        // 第二个音符 vel=1 同样被过滤
        let second = m.notes[60].iter().nth(1).copied().unwrap();
        assert_eq!(audible_end(&m, &second, 1), None);
        let third = m.notes[60].iter().nth(2).copied().unwrap();
        assert_eq!(audible_end(&m, &third, 1), Some(30));
        // 阈值 0：只有 vel 0 被过滤
        assert_eq!(audible_end(&m, &second, 0), Some(20));
        // 阈值 100：全部过滤
        let last = m.notes[60].iter().nth(3).copied().unwrap();
        assert_eq!(audible_end(&m, &last, 100), None);
    }

    #[test]
    fn zero_bpm_cut_filters_and_clamps_notes() {
        let mut conductor = ConductorData::default();
        for (tick, bpm) in [(0u32, 120.0f32), (480, 0.0), (960, 60.0)] {
            conductor.tempo.events.push(AutomationEvent {
                id: 0,
                tick,
                value: bpm,
                shape: SegmentShape::Step,
            });
        }
        let mut m = YinModel {
            conductor: Arc::new(conductor),
            ..Default::default()
        };
        m.load_track_notes(vec![vec![
            note(0, 1000, 60, 100),   // 跨剪切起点 → 截断到 480
            note(600, 700, 61, 100),  // 剪切内 → 不发声
            note(960, 1440, 62, 100), // 剪切后 → 保留
        ]]);
        m.rebuild();

        let cross = m.notes[60].iter().next().copied().unwrap();
        assert_eq!(audible_end(&m, &cross, 0), Some(480));
        let cut = m.notes[61].iter().next().copied().unwrap();
        assert_eq!(audible_end(&m, &cut, 0), None);
        let after = m.notes[62].iter().next().copied().unwrap();
        assert_eq!(audible_end(&m, &after, 0), Some(1440));
    }

    /// 加载期预展开的程序集合要覆盖通道默认乐器、PC 变 bank/程序、鼓通道默认 bank。
    #[test]
    fn used_programs_cover_channel_defaults_program_changes_and_drums() {
        let mut track0 = TrackData::new(0, 0);
        track0.program_change = vec![
            PcEvent {
                tick: 0,
                program: 42,
                bank_msb: 2,
                bank_lsb: 0xFF,
            },
            PcEvent {
                tick: 100,
                program: 7,
                bank_msb: 0xFF,
                bank_lsb: 0xFF,
            },
        ];
        let track1 = TrackData::new(0, 9);
        let mut model = YinModel {
            tracks: vec![Arc::new(track0), Arc::new(track1)],
            ..Default::default()
        };
        model.channel_instruments[4] = Some(ChannelInstrument {
            bank_msb: 17,
            bank_lsb: 3,
            program: 40,
            is_drum: false,
        });
        model.rebuild();
        let events = flatten_automation_to_cc_events_filtered(&model, 1, false);
        let audio_model = AudioModel::from_model(&model);
        let used = used_programs_by_channel(&events, &audio_model.percussion_declarations());

        let ch0 = &used[0];
        assert!(ch0.contains(&(0, 0, 0)), "通道初始默认程序：{ch0:?}");
        assert!(
            ch0.contains(&(2, 0, 42)),
            "PC 前 bank 变化 + program 42：{ch0:?}"
        );
        assert!(ch0.contains(&(2, 0, 7)), "后续 PC 保留当前 bank：{ch0:?}");

        let ch4 = &used[4];
        assert!(
            ch4.contains(&(17, 3, 40)),
            "通道默认乐器 bank + program：{ch4:?}"
        );

        let ch9 = &used[9];
        assert!(
            ch9.contains(&(128, 0, 0)),
            "GM 默认鼓通道 bank 128：{ch9:?}"
        );
    }

    /// UpdateNotes 生产链路：PrepareNotes 只复用模型 Arc 与派生元数据，
    /// 不复制音符数据或重建 cc_events；撤销通知因此不随音符总量线性变慢。
    #[test]
    fn prepare_notes_reuses_model_arc_and_only_derives_metadata() {
        let track0 = Arc::new(TrackData::new(0, 0));
        let track9 = Arc::new(TrackData::new(0, 9));
        let model = Arc::new(YinModel {
            tracks: vec![Arc::clone(&track0), Arc::clone(&track9)],
            ..Default::default()
        });
        let (audio_model, yin_model, _duration) = super::prepare_notes(&model, 48_000);
        assert!(
            Arc::ptr_eq(&yin_model, &model),
            "PrepareNotes 必须复用原模型 Arc，不得复制音符"
        );
        assert_eq!(audio_model.track_channel(0), Some(0));
        assert_eq!(audio_model.track_channel(1), Some(9));
        assert!(
            audio_model
                .percussion_declarations()
                .iter()
                .any(|&(ch, on)| ch == 9 && on),
            "GM 鼓通道声明应来自派生元数据"
        );
    }
}
