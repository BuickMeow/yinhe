# Yinhe Synth：实时合成拆分与独立软音源生命周期/输出方案

日期：2026-12-25
范围：基于本轮重构后的实际源码（`live_timeline.rs` / `live_queue.rs` / `live_synth.rs` /
`midi_live.rs`），以及 C/D 层端到端实验结论。**尚未实现正式设置界面、后台导出或应用级
共享输出流**；本文给出已落地边界与下一步设计方案。

## 1. 已完成的职责拆分

| 文件 | 职责 | 依赖 |
|---|---|---|
| `live_timeline.rs` | 主机时钟 ↔ 输出帧锚点、`LiveEventScheduler`（未来事件留后续块、迟到批平移保留间隔、同时间戳稳定顺序、采样率重建） | 无工程/设备依赖 |
| `live_queue.rs` | CoreMIDI 回调 → 音频线程无锁 SPSC 队列（容量 65536）、丢弃计数、峰值/占用统计 | 无工程依赖 |
| `live_synth.rs` | ① `LiveInputPipeline`：队列 drain + 调度 + 溢出批次丢弃/清空；② `LiveSynthCore`：`CpuSynth` + 16 输入通道独立 DSP（CC7/10/11）+ 16 路混出；③ 公开 `LiveSynth`：可独立运行、可注入线程池、可开关自适应复音预算 | 只依赖合成/队列/调度/DSP，不依赖工程、插件、混音台 `AudioEngine` |
| `midi_live.rs` | **工程直通**：当前写入轨道/通道目标、工程自动化 chase 初始化、目标轨道插件 MIDI 透传与释放、把实时输出注入目标混音通道（走工程 mix + Master） | `AudioEngine`、播放模型、插件、布局 |
| `midi_input.rs`（egui） | 设备连接、录音/步进/和弦显示；核心 MIDI 流可 `open_virtual` 创建虚拟目的端（本轮新增） | UI + `yinhe-midi-io` |

工程实时直通现在复用 `LiveInputPipeline` + `LiveSynthCore`（不再自己维护一套调度/合成），
独立 `LiveSynth` 复用同一套核心与调度，因此 C/D 层实验测到的是生产合成链路。

## 2. 独立软音源（Yinhe Synth）生命周期设计

### 2.1 目标

- 无工程时也能存在（欢迎页/关闭最后一个工程/切换工程不断音）；
- 外部 MIDI 只进入 SoftSynth 自己的实例，绝不污染工程播放、试听或导出；
- 与工程 AudioEngine 各自拥有独立状态、时间轴、混音与生命周期；
- 共享进程内不可变音色采样/KeyMap；可控制 CPU 竞争；后台离线渲染可复用同一合成核心。

### 2.2 服务对象与生命周期

```text
应用级 SoftSynthService（进程级，可选启用）
 ├─ MidiInputStream::open_virtual("Yinhe Synth")  // 常驻虚拟目的端（多端口是后续扩展）
 ├─ 输入日志/诊断（峰值、丢弃、late、panic）
 ├─ 渲染输出（下一节：共享输出流 vs 独立流）
 ├─ 配置：音色库路径、复音上限/每键层数、通道增益/CC 映射、自适应预算开关
 └─ 渲染线程拥有的 LiveSynth（CpuSynth + 16 通道 DSP + LiveInputPipeline）
```

生命周期对照：

| 事件 | 工程 AudioEngine | SoftSynthService |
|---|---|---|
| 欢迎页/无工程 | 不存在 | 可存在（按用户开关懒启动） |
| 打开/关闭/切换工程 | 引擎可 teardown/respawn；切页优先 adopt | **不重建、不断音**；不读工程模型 |
| 工程换音色库 | `SetSoundFonts` 在线替换工程通道 | SoftSynth 使用自己的音色配置；共享缓存命中同一 Arc |
| 换输出设备/采样率/缓冲 | EngineSpawnKey 变化 → teardown + respawn | SoftSynth 自己的配置变化 → 重建自己的输出流/合成实例（`LiveSynth::new(sr, interp)`），与工程解耦 |
| 应用退出 | 释放 | 释放虚拟端口、输出流、渲染线程、队列 |

建议实现形态：`SoftSynthService` 持有命令通道（与 `AudioHandle` 类似的非阻塞发送）和渲染
线程；渲染线程持有 `LiveSynth`；命令包括替换音色库（后台解析/预展开后切换）、更新复音/
自适应配置、Panic、改变通道参数、切换输出缓冲。不要在 UI 帧循环里消费 MIDI 或推进调度
（CoreMIDI 回调直接写 `midi_live_queue` 已在本轮修好）。

### 2.3 输出混合方案对比

| 方案 | 做法 | 优点 | 代价/风险 |
|---|---|---|---|
| A. 独立输出流（当前 `LiveSynth`/实验 harness 可占用） | SoftSynth 自己建一条 CoreAudio 输出流；系统把工程流与它混合 | 生命周期完全独立；实现快；工程 teardown 不影响 | 多一条流/多套 ring 与设备缓冲；CoreAudio 混音器之外的统一限幅/总线不可用；两路同时大声可能削波；延迟各自不同；设备切换要各自重建 |
| B. 应用级共享输出流 + 源混合（推荐长期） | 应用只保留一条 CoreAudio 输出流；`ProjectRenderer`、`SoftSynthRenderer`、`Preview/Thru` 各自产出立体声并提交到一个源混音器（源级增益/声明式 limiter，再 Master limiter） | 只占一个设备流；输出缓冲/延迟/设备切换统一；软音源与工程可各自 teardown 而不断流；离线导出不碰该流 | 需要新的应用级输出服务，把工程 `AudioRenderer` 的 ring/设备所有权上移；源混音需要固定预算/优先级与无锁提交；本次不做 |

建议：第一版 SoftSynth 可先用方案 A 快速可用（与 `LiveSynth` 当前接口一致），但把
`LiveSynth::render_block` 产出的立体声块作为唯一契约，后续可无痛切到方案 B：由应用级
`AudioOutputService` 统一持有设备流、ring 与输出缓冲目标；各源只负责渲染立体声块
（或注册回调）。工程当前的“实时直通混入工程 mixer 通道”是工程试听语义（受工程混音
台推子/限幅/Master），保留在工程 `midi_live.rs`；独立 SoftSynth 不应依赖工程 mixer。

### 2.4 共享资源与并发

- **音色采样/展开 KeyMap**：进程级 `KEY_MAP_CACHE` 以 `(path, sr, interpolation)` 为键，
  单库返回同一 `Arc`，多实例共享 PCM（Starry 首载 ~474MB/0.6–1.3s，后续实例 0.1–0.2MB/0.2ms）。
  不要为了隔离把 SoftSynth 放独立进程，否则会重复占用数百 MB；如必须独立进程，需要重新
  评估内存预算。
- **线程池**：`CpuSynth::new_with_pool` 可注入 `Arc<ThreadPool>`。工程主/试听/直通已共享
  同一池；独立 SoftSynth 可选注入同一池（线程数固定、互相等待）或独立池（争抢物理核）。
  目前没有“工程 + SoftSynth + 导出同时满载”的对照实验，**不能仅凭线程数判断方案优劣**；
  这是下一轮需要实测的决策点。离线导出建议独立池并降低优先级/限声，避免抢占实时池。
- **CPU 优先级与预算**：目标优先级：实时输出 > MIDI 输入/软音源合成 > 工程实时播放 >
  后台导出。`LiveSynth` 已可开关自适应复音预算；D 层实验证明过载时它能把 6400 帧欠载降
  到 0，但会多淘汰约 3.3 万声部；正式策略需要区分软音源与工程播放的声部优先级，并考虑
  实时线程 QoS/绑定 P 核、渲染提前量（ring 目标）与最大并行块耗时。实时路径仍需进一步
  消除分配（`CpuSynth` 首块 scratch/voice Vec 扩容、`LiveSynth::render_block` 无分配验证）。

## 3. 离线渲染扩展空间（本轮不实现）

- `LiveSynthCore` 与设备/队列无关：离线任务可自建实例、注入独立池与 key map 快照，按
  任意块长驱动事件时间线；无需 CoreAudio。
- 工程离线导出目前仍与实时共用 `AudioEngine`（`ExportJob::step` 在渲染线程里切换导出
  模式、清空实时 ring、不发布状态），所以仍不能一边试听一边导出。后续要把工程快照
  （`Arc<YinModel>`/分桶 CoW）、通道状态、混音/插件实例做成独立 `RenderEngine`。
- 最大阻碍仍是第三方插件：内部状态不可克隆，需要独立实例（授权/主线程/离线处理能力
  需逐个验证）；自研 CpuSynth 已具备多实例独立状态 + 共享不可变资源的条件。
- 实时输出流共享方案（上节 B）完成后，离线导出只需不接输出设备，复用同一渲染核心与源
  混音契约即可。

## 4. 闭环与后续验证清单

1. 在真实工程（`spawn_cpal_audio` + `AudioEngine` remote）中跑 D 层实验；当前 harness 的
   D 层直接驱动 `LiveSynth` + cpal，未经过工程混音台/Limiter 与生产 ring 管理。
2. 工程实时直通路径接入自适应预算（目前仅独立 `LiveSynth` 支持开关），并对比启用前后
   的 D 层欠载与声部淘汰。
3. 并发实测：工程播放 + MIDI 直通/SoftSynth + 后台离线渲染同时满载时，比较共享池 vs
   独立池、ring 目标 512/2048/4096、线程优先级；补充 CPU/内存峰值。
4. 100k 突发策略：当前 65536 队列会丢 34464 条并 panic 静音；60k 能进但产生 20ms 峰。
   需在不直接扩大 10 倍的前提下定背压/降采样/分批消费/预分配策略，并验证恢复过程。
5. 正式虚拟目的端：当前 `MidiInputStream::open_virtual` 依赖 midir（macOS 可见一个虚拟
   输入端口），尚未做多端口命名、热插拔持久化与设置界面。
