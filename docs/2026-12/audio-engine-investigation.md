# 音频引擎生命周期与资源共享调查

日期：2026-12-25
范围：基于当前 `AudioEngine` / `CpuSynth` / `AudioState` / `midi_live` 源码与
`examples/lifecycle_probe.rs` 实测。为 Yinhe Synth 的挂载位置与模块拆分提供依据。

## 1. 多实例的资源占用（实测）

环境：Apple M5，macOS 27.3，release；用 `lifecycle_probe` 在进程内依次创建 3 个
`CpuSynth`，每个都用 `load_dense_soundfonts_many` 登记 16 个 dense 通道（同一路径）。

| 阶段 | Starry Studio Grand v2.7 SFZ RSS | 线程数 |
|---|---:|---:|
| 基线（未创建 synth） | 5.1 MB | 1 |
| 创建第 1 个 CpuSynth（未加载） | 6.5 MB | 5（+4：Rayon 池） |
| 加载 Starry 到第 1 个实例 | 478.9 MB（+472.4） | 5 |
| 加载 Starry 到第 2 个实例 | 479.0 MB（+0.1） | 9（+4） |
| 加载 Starry 到第 3 个实例 | 479.2 MB（+0.2） | 13（+4） |
| drop 第 2、3 个实例 | 479.0 MB | 5（线程回收） |

加载耗时：第 1 次 1331.7 ms，第 2/3 次各 0.2 ms。
`Arc::ptr_eq`：3 个实例的 `dense_key_map` 指向同一份 `Arc<Vec<KeyMapEntry>>`，样本
`KeyInfo.sample_data` 也指向同一 `Arc<[f32]>`。GeneralUser-GS.sf2（287 个 preset）
同样共享 keymap/sample：首次约 2–5 ms，后续 0.2 ms，RSS 增量约 1 MB/实例级别。

结论：

- **采样 PCM 与展开后的 KeyMap 已经共享**：`yinhe-synth/src/sf_cache.rs` 的进程级
  `KEY_MAP_CACHE` 以 `(path, sample_rate, interpolation)` 为键，单库时返回同一个
  `Arc`；多库拼接才复制 `Vec<KeyMapEntry>` 外壳，条目内部的样本/展开表仍是 `Arc`。
  只有同进程、同采样率、同插值才命中；跨进程（独立进程的 Soft Synth）无法共享。
- **Rayon 线程池已提供注入能力（本轮已落地）**：原来每个 `CpuSynth::new` 都建一个
  `render_thread_count()` 线程的专用池（M5 P 核=4）。现在新增
  `CpuSynth::new_with_pool(sample_rate, Option<Arc<rayon::ThreadPool>>)` 与
  `yinhe_synth::build_render_pool()`，`AudioEngine` 在创建时建一个渲染池并让主 synth、
  预览 synth、实时直通 `midi_live` 共享（主/预览/直通从 12 线程降为 4 线程）；
  独立 Soft Synth / 后台导出可以各自注入独立池，避免抢占实时池。`CpuSynth::new`
  仍保留自建池的独立行为供单测/独立工具使用。
- Voice 本身：源码注释 `CpuVoice` 约 400B，14336 全局上限 × 400B ≈ 5.5 MB/实例
  （实际按活跃 voice 增长）；每个实例还有独立 `channels[256]`、`key_indices`、
  `par_scratch`/`track_mix` 等临时区（随块长/活跃轨数增长，主要是一次性分配）。
- 音色库切换时：`sweep_key_map_cache` 只回收无外部引用的 `Arc`；在线换库不会重建
  `AudioEngine`，但 `midi_live` 与 Soft Synth 若引用旧 keymap 会延迟旧库释放，需要注意
  主动切换/释放。
- 采样率变化会让缓存键变化，下一次加载重新解析/重采样（Star 类库 ~0.5–1s）。

## 2. 工程 AudioEngine 的生命周期（源码核查）

关键入口：`yinhe-egui/src/app/audio.rs`、`audio_state.rs`、`app.rs`、`actions/file.rs`。

| 操作 | 行为 |
|---|---|
| 欢迎页 / 无工程启动 | 没有活动文档，`rebuild_audio_if_needed` 直接返回，不创建 `AudioEngine` |
| 打开第一个工程 / 新建工程 | `rebuild_audio_if_needed` 走 spawn：后台 `spawn_cpal_audio` 创建 cpal 输出流、renderer 线程、worker 线程、主 `CpuSynth` + 预览 `CpuSynth`（2 个 Rayon 池）|
| 切标签页 | 先尝试 `try_adopt_engine`：设置快照一致、布局覆盖新文档的 channel、机架无插件、音色库配置覆盖 → **不重建引擎**，复用 cpal 流/渲染线程/采样，只重载模型与状态；否则 teardown + respawn |
| 关闭文档 | `take_document` 若该文档绑定引擎则 `teardown_audio`；关闭最后一个文档后 `active_doc=None`，无引擎 |
| 更换音色库（全局/工程覆盖） | `sync_soundfonts_online` 发 `SetSoundFonts`，worker 预解析并由 renderer 在线替换；**不 teardown**，不中断流 |
| 更换输出设备 / 采样率 / 缓冲 / 插值 | `EngineSpawnKey` 变化 → 设置关闭时 `teardown_audio`，下一帧重建（新流/新 CpuSynth/重载音色库） |
| 增删音轨 / 改 port/channel / 改路由 / 加轨 | `ChannelLayout` 创建后不可变，或机架插件状态变化 → 多处显式 `teardown_audio` + 重建 |
| 系统默认设备变更 / 设备流错误 | `respawn_audio`：teardown + 重建，恢复播放位置 |
| 力度阈值 / 复音上限 / 自动化密度 | 在线命令，不重建 |

结论：**`AudioEngine` 是“文档级”对象**；切页、关最后一个文档、改音频设置、增删轨、
改路由都可能销毁并重建它，连同其 `CpuSynth`、线程池、cpal 流和插件实例。Soft Synth
不能作为 `AudioEngine` 的一个子模块寄居（否则无工程、切页、设备切换都会断音或重建）；
需要应用级/独立进程的常驻服务，持有自己的 `CpuSynth`/混音/输出流与音色配置。

## 3. 现有 `midi_live.rs` 的复用与拆分建议

当前 `midi_live.rs`（a8035d0d 后）混合了：实时合成（CpuSynth + 16 通道）、独立
channel DSP（CC7/10/11）、输入队列/块内时间戳调度、panic/溢出恢复、工程写入轨道目标、
初始 chase 状态、插件透传、以及向工程混音台的注入。拆分建议（不复制 CC/踏板/NoteOff
逻辑）：

- `live_synth.rs`（可抽取到 `yinhe-audio` 公共供体或新 crate）：`CpuSynth` + 16 通道
  DSP 链 + 带时间戳事件扫描 + 块内偏移调度 + configure/reset/panic；不依赖工程目标、
  混音台或插件。
- `live_midi.rs`：输入队列（CoreMIDI 回调 → 无锁 SPSC，容量与溢出策略）、事件时间戳
  到块内偏移的映射；只负责“何时送入 engine”，不碰通道语义。
- `midi_thru.rs`：工程键盘直通：决定目标轨道/通道、初始 chase 状态、插件 MIDI 透传、
  输出注入目标混音 dense；当前 `midi_live.rs` 的工程相关部分搬到这里。
- `soft_synth.rs`：独立虚拟 MIDI 目的端（CoreMIDI virtual destination，默认 1 端口
  16 通道、底层保留多端口身份）、独立音色配置/音量/Panic、独立输出流（或应用级共享
  CoreAudio 设备但独立 renderer），不依赖工程、可无工程常驻。

边界：目前块内时间偏移是**同一 drain 批次内相对最早事件**排布（最早事件立即出声，
间隔按微秒差映射到块内采样），不是 CoreMIDI host time 到输出设备时钟的绝对对齐；
渲染线程仍会提前预渲染到 ring（实时直通 lead ~512 帧 + 回调缓冲），完整低延迟/绝对
时间对齐属于下一步软音源调度的设计内容。

## 4. 并发与实时路径审计

### 线程与 CPU 竞争

- 工程播放、预览、`midi_live` 现在共享同一引擎渲染池（已落地），不会再各自开
  4 线程；但跨独立引擎/独立 Soft Synth/后台导出仍各有池：后台导出应使用独立池，
  并通过声部预算/调度限制其 CPU 占用，避免抢占实时池。共享池内仍需要优先级/预算
  （例如 Soft Synth 与工程各自声部预算）来避免同一池被后台任务占满。
- 当前工程实时路径已有 `AdaptiveVoiceBudget`（按块耗时/ring 余量收缩复音，最低
  64），但 `midi_live` 独立实例尚未接入该预算（只有用户全局上限/每键上限），
  高密度输入下会继续满速打满 CPU 并拖慢工程（同一渲染线程与线程池竞争）。
- 独立 Soft Synth 若使用独立输出流，CoreAudio 会混音，工程 teardown 不影响它；
  同进程时采样缓存共享，独立进程则不共享（需要重复 ~478MB Starry 加载）。

### 实时路径分配/阻塞点

- `MidiInputStream`：回调不再逐消息分配（UI 队列 + 可选 `live_sink`）；UI 的
  `drain()` 仍每帧生成 `Vec<TimedMidiEvent>`（只影响 UI 录音，不在音频路径）。
- `MidiLiveSender::send`：`rtrb::Producer::push` 无分配、无锁、非阻塞；队列满只计数
  丢弃并触发引擎 panic 复位。
- `AudioEngine::drain_live_midi_queue`：复用 `drain_scratch` / `LiveMidiEngine.pending`
  / `dsp_events` / 16 路 buffers；不会为每条消息分配。注意 `ensure_live_midi_engine`
  在**渲染线程首次遇到事件时**才 `CpuSynth::new`（创建 4 个线程）+ configure/chase +
  buffers 扩容，会产生首音尖峰；Soft Synth 应提前在后台准备好。
- `CpuSynth` 渲染路径仍有 `par_scratch.clear(); resize(...)`、`track_mix.resize(...)`、
  `voices.push`、`key_indices` Vec 扩容、`TrackFx` 懒创建；首块/声部数或活跃轨数变化
  时可能在渲染线程分配。`CpuVoice` 构造也走堆分配（`Vec<CpuVoice>`）。后续需做
  buffer 预热或对象池/预分配，并在真实音频路径测量。
- `LiveMidiEngine::render_add` 目前每个块结束后才处理 DSP，现改为按 CC 偏移分段；
  注意其 `buffers` 首次扩容、`pending` Vec 增长；应预热。
- 插件目标：`slot.events` Vec 按块 push，容量复用但增长时分配；切目标/panic 时会在
  渲染线程构造 `Vec` 与 HashMap 操作，低频率可接受。

## 5. 对 Yinhe Synth 的建议（第一版）

1. 新建应用级/独立进程 `Yinhe Synth` 服务：持有自己的 `CpuSynth`、通道 DSP、主音量/
   limiter、独立 cpal 输出流与 CoreMIDI 虚拟目的端；不依赖活动文档。
2. 共享 `yinhe-synth` 进程级 keymap/sample 缓存（同进程才有效）；线程池改为可注入
   共享池，至少把工程主/预览/直通/Soft Synth 的总 Rayon 线程数固定。
3. 抽取 `live_synth.rs` / `live_midi.rs` / `midi_thru.rs` / `soft_synth.rs`，避免
   `midi_live` 与软音源各维护一套 NoteOff/踏板/CC 状态机。
4. 启动顺序：音色库解析/预热、Rayon 池/voice/scratch 预分配在后台完成后才接受
   CoreMIDI 队列事件；队列有界，溢出计数→panic（已有）。
5. 工程与软音源各自独立渲染线程/输出流；同时播放时由 CoreAudio 混音；后续按实测
   竞争决定是否加优先级或共享预算策略。

## 6. 未覆盖

- 真正多核并发（工程播放 + `midi_live` / 独立软音源同时满载）下的欠载与 CPU 调度
  测量；
- CoreAudio 设备层实际欠载（当前只有 `yinhe-audio` 内部 ring underrun 计数，需
  真实 256 帧 cpal 回调测量）；
- 跨进程音色资源（无法共享，需测量重复加载的内存成本）。
