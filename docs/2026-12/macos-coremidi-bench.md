# macOS CoreMIDI 输入吞吐基准（初步）

日期：2026-12-25
环境：Apple M5（arm64），macOS 27.3（26C62），rustc 1.100.1，`--release`
代码：`crates/yinhe-midi-io/examples/coremidi_bench.rs`

## 目的

验证 CoreMIDI 虚拟 MIDI 端口在「外部发送端 → 接收回调 → 解析/入队」这段链路上的
吞吐、丢消息和延迟，给 Soft Synth 的实时输入管道选型提供数据。本轮**不接合成器/
音频设备**，也不包含真实物理 MIDI 接口。

发送负载统一为 3 字节通道消息（交替 NoteOn/NoteOff，key 与 velocity 轮转），
每条消息都经 `yinhe_midi_io::parse_event` 解析。

## 路径

| 路径 | 发送端 | 接收端 |
|---|---|---|
| `inproc` | 无 CoreMIDI | 进程内 `parse_event` + `rtrb` 环形队列 |
| `raw` | 原生 CoreMIDI `PacketBuffer`（可选批量） | 原生 `PacketList` 回调内批量解析 |
| `midir` | midir 虚拟源逐条 `send` | `yinhe_midi_io::MidiInputStream`（midir → rtrb） |
| `xproc-raw` | **独立子进程**原生 CoreMIDI 批量发送 | 父进程原生 `PacketList` 回调 |
| `xproc-midir` | **独立子进程** midir 逐条发送 | 父进程原生 `PacketList` 回调 |

`max` 模式不限速发固定条数；`paced` 模式按目标速率发送并记录 `send → 接收回调`
的延迟分位（同进程/同机时钟）。`--batch N` 控制原生发送端每次 `PacketBuffer::push_data`
打包的消息数（CoreMIDI 会合并进同一个 Packet 的数据区）。跨进程模式通过 stdin/stdout
握手排除子进程启动与连接开销，发送子进程在收到收尾确认后才退出（避免退出时丢掉
尚未投递的出站队列）。

## 复现命令

```sh
cargo build --release -p yinhe-midi-io --example coremidi_bench
BIN=target/release/examples/coremidi_bench

$BIN inproc --messages 2000000
$BIN raw --messages 2000000 --batch 1 --no-latency
$BIN raw --messages 2000000 --batch 64 --no-latency
$BIN midir --messages 2000000 --no-latency
$BIN xproc-raw --messages 2000000 --batch 64
$BIN xproc-midir --messages 2000000

$BIN raw --mode paced --rate 2000000 --seconds 1 --batch 64
$BIN midir --mode paced --rate 2000000 --seconds 1
```

## 结果（单次代表运行，数值随机器负载波动）

### 最大吞吐（2,000,000 条，不限速）

| 路径 | 批量 | 收到 | 丢失/队列丢弃 | 接收端耗时 | 吞吐 |
|---|---:|---:|---:|---:|---:|
| inproc | - | 2,000,000 | 0 | 9.0 ms | 221.6M msg/s |
| raw | 1 | 2,000,000 | 0 | 195.3 ms | 10.2M msg/s |
| raw | 16 | 2,000,000 | 0 | 50.5 ms | 39.6M msg/s |
| raw | 64 | 2,000,000 | 0 | 30.4 ms | 65.7M msg/s |
| raw | 256 | 2,000,000 | 0 | 30.2 ms | 66.2M msg/s |
| raw | 1024 | 2,000,000 | 0 | 20.5 ms | 97.5M msg/s |
| midir | 1 | 2,000,000（另一轮 1,996,106） | 0（另一轮 3,894 条队列溢出） | 205–258 ms | 发送 7.7M–9.7M msg/s |
| xproc-raw | 64 | 2,000,000 | 0 | 36.5 ms | 54.7M msg/s |
| xproc-midir | 1 | 2,000,000 | 0 | 312.6 ms | 6.4M msg/s |

### 限速持续流（1 秒，无丢失）

| 路径 | 目标速率 | 实际接收 | 丢失 | 延迟 p50 / p99 / p999 / max |
|---|---:|---:|---:|---|
| raw batch=64 | 1,000,000 msg/s | 1,000,000 | 0 | 8 / 11 / 14 / 48 µs |
| raw batch=64 | 2,000,000 msg/s | 2,000,000 | 0 | 8 / 10 / 11 / 31 µs |
| raw batch=64 | 20,000,000 msg/s | 20,000,000 | 0 | 未测（关闭延迟采样） |
| midir | 1,000,000 msg/s | 1,000,000 | 0 | 5 / 80 / 496 / 4097 µs |
| midir | 2,000,000 msg/s | 2,000,000 | 0 | 5 / 14 / 29 / 166 µs |

## 观察

1. **合规的黑乐谱消息速率远低于 CoreMIDI 上限。** 500k–2M msg/s 的限速流在当前机器上
   零丢失；`raw` 批量发送在 20M msg/s 仍能全部送达。真正需要关注的是发送端是否逐条
   调用 `MIDISend`，以及接收端是否在回调里分配/加锁。
2. **打包发送收益很大。** `raw` 单条 2M 条约 10M msg/s，batch=64 约 66M msg/s；跨进程
   batch=64 也约 55M msg/s。说明高突发场景应优先走批量发送/批量接收，而不是靠追加端口。
   但 BASSMIDI/KDMAPI 类外部播放器大多逐条发，per-message 的 ~10M msg/s 才是它们触达
   的实际上限，依然比 2M/s 目标多约 5 倍。
3. **同进程虚拟回环很快，但不能代替跨进程数据。** 同进程 raw 的发送与回调都在同一进程
   线程间完成；跨进程 `xproc-*` 已单独测过，batch=64 约 55M msg/s、midir 逐条约 6.4M
   msg/s，说明跨进程 IPC 没有把限速 2M/s 的黑乐谱流卡住。
4. **当前 `MidiInputStream` 的瓶颈是消费策略，不是 CoreMIDI。** 无界突发下 2M 条时曾
   出现 3,894 条队列溢出（内部 rtrb 容量 8192），而限速 2M/s 零丢失；同时它的
   `drain()` 依赖 UI 每帧调用，若持续满负荷，按 60 FPS 估算单端口长期平均消费上限约
   8192×60≈49 万条/秒，且会把 UI 线程拖住。因此 **Soft Synth 的实时直通不能复用
   `MidiInputStream::drain` 的 UI 轮询路径**，需要 CoreMIDI 回调直接接无锁队列到音频
   渲染线程，并把队列容量/溢出语义做成可观测指标。
5. 延迟采样是「发送前 Instant → 接收回调内 Instant」；同进程 raw batch=64 在中低速率下
   p99 约 10–15 µs。跨进程尚未加延迟采样，且这些数字只代表本机虚拟回环，不代表
   物理 USB/蓝牙 MIDI 接口延迟。

## 边界与后续

- 未覆盖：物理 MIDI 接口、多个同时发送源、多个 CoreMIDI 端口、SysEx/大包、长时间
  （分钟级）稳定性、音频设备欠载。
- 同进程 `midir max` 的队列溢出会触发 10 秒等待，因此其 `msgs_per_sec` 会被超时拉低；
  以 `received/missing/dropped_queue` 为准。
- 下一步：把 `CpuSynth` 按显式 NoteOn/NoteOff 接入本基准（实时事件流 → 块渲染 → 音频
  欠载统计），并给跨进程 `paced`/延迟加采样；再决定实时输入队列容量和溢出策略。
