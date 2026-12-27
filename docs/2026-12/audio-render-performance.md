# 音频合成器与离线渲染性能专项（P1）

日期：2026-12-27
环境：Apple M5（4 性能核 + 6 能效核）/ 32GB / macOS 27.3，`--release` 构建，
48 kHz、512 帧块（块时限 10.667 ms）。机器为共享开发机，测量期间有其他应用负载
（load average 约 7–25 波动），所以所有前后对比均采用同轮交替运行、记录中位数与范围，
不把单次绝对值当基线。历史 `export-performance-baseline.md` 的 30.6× 也是共享机结果。

代码基线：`af24c238`（本轮开始前）；本轮提交：
`1555d682`（基准扩展）、`4794db0b`（Tracy 埋点）、`0de49cfb`（成本分解选项）、
`e3101035`（整块派发）、`7d3e83fa`（常数包络立体声快路径）、
`0b10ee73`（span 归并派发）、`cb7e5ccf`/`c8a53587`/`348f29a6`（回归测试）。

## 1. 基准与归因方法

### 1.1 入口与场景

- 生产导出链路口径：`yinhe-bench audio-render`（`cargo xtask bench audio-render`），
  真实 `spawn_cpal_audio` → `ExportStart` → `ExportJob`（engine.render + limiter + WAV）。
  本轮新增 `--scenario piano|rate|short|burst|pedal|layers|sf2`、`--rate/--gate-ms/--keys/--per-key/--max-voices`、
  `--breakdown`（读取 `PROF_*` 计数器）与 `--prof-mode 0..3`（合成器成本分解模式）。
- 真实 MIDI 密集片段：`bench_export_matrix`（`YINHE_BENCH_FIXTURES=bw` 或任意 MIDI 路径、
  `YINHE_BENCH_START_SECS`、`YINHE_BENCH_IGNORE_VEL=0`）。`start.mid` 99.876% 音符力度为 1，
  不设 `YINHE_BENCH_IGNORE_VEL=0` 会几乎全部被默认阈值过滤。
- 场景说明：
  - `piano`：沿用历史基准（50,000 音符 / 30 s / 25 键 / 门长半拍 / Starry No Hammer SFZ），
    卡在每键 4 声部上限时峰值约 102 voices。
  - `rate`：每秒 N 个短音（1 ms 门长）铺满时长；本轮测 10k（3 s）、100k（1 s）、1M（0.5 s）/s。
  - `short`：固定 50k 音符 / 10 s / 1 ms 门长；`layers`：使用带 Hammer 层的
    `Studio Grand - Standard.sfz`（5k 音符/s / 3 s）。
  - `burst`：单 tick 全部 NoteOn（100k 常规，另测 1M），跨 128 键 + 力度分散，避免同参数合批。
  - `pedal`：CC64 全程踩下 + 1k 音符/s（10 s）；`sf2`：GeneralUser-GS 16 轨/16 通道
    不同 Program，5,000 音符 / 1 s。
  - 注意导出会在主内容之后渲染 release 尾音直到声部静音（上限 30 s）。
    `sf2` 主内容 1 s 实际总渲染约 4.2 s（390 个 512 帧块含尾音），故 `x_realtime=音频主时长/墙钟`
    会显著低估每秒实际吞吐；下表保留该口径，因为它就是用户一次导出的真实墙钟。

### 1.2 归因证据

1. **`PROF_*` 阶段分解（优化前，piano 50k/30s 一轮）**
   - 31,834 个渲染段 / 1,406 个块 = 每块约 22.6 段。30 s 音频只有 28,800 个 tick，
     即引擎在每个 tick 边界都切了一次 `render_range`（再加块/尾音边界）。
   - 323 万次 voice 调用（每段 × 活跃 voice），`par_ms` 占 `render` 约 89%；
     `block_end` 46 ms、`note_on` 30 ms、`reduce` 13 ms、`due_release` 9 ms。
   - `segments` 高不是因为事件本身需要，而是 `AudioEngine::render_span` 按
     `dispatch_and_find_next` 返回的每个 tick 渲染一段。
2. **macOS `sample` 系统采样（优化前 100k/60s 进程）**
   - 4 个 `yinhe-synth` 工作线程栈顶集中在 `CpuVoice::render_block`（内联 `render_sub`），
     占全部工作样本约 9 成；主 `audio-renderer` 线程 398 个块样本中约 283 个停在
     `CpuSynth::render_range`、70 个停在引擎 `render_span` 的 tick 派发
     （`peek_merged` / `has_region_notes` / `dispatch_note_offs`），其余为限幅与写盘。
3. **`--prof-mode` 成本方向（10 s 钢琴，高负载下仅作方向参考）**
   - 全功能 ~215–780 ms；关滤波 ~13% 差值；跳过采样读取/插值/输出再降约 40%；仅保留
     位置/循环控制流再降约 8%。模式 1–3 会绕过常数包络快路径，不能直接当精确比例。
4. **Tracy 埋点**
   - 已补块级 span：`Audio::Render/RenderSpan/CpuSynth/ChannelDsp/Mixer`、
     `Synth::RenderRange/VoiceFrames`、`Export::RenderBlock/LimitBlock/WriteBlock`；
     未按音符/事件建 zone，生产（未开 `tracy` feature）零开销。
   - 本机 `tracy-capture 0.15` 与 `tracy-client 0.19.1` 连接握手失败，未拿到 trace 文件；
     本轮归因以系统 `sample` + `PROF_*` 为准，Tracy span 留待匹配版本 capture 复核。

## 2. 优化空间排序与预计收益

排序依据：优化前实际占比 × 可改动性 × 风险。

| 优先级 | 方向 | 依据 / 预计收益 | 本轮处理 |
|---|---|---|---|
| P0 | 引擎按 tick 切段 → 整块/整 span 派发 | 每块 22.6 段、323 万 voice 调用、主线程约 2 成引擎开销；预计 tick 密集场景 1.5–3× | 已实施 `e3101035` |
| P0 | 纯 CPU span 归并派发，减少逐 tick 扫 256 键 | 采样中 `peek_merged`/`has_region_notes` 约占引擎渲染 3–4 成；预计整机 10–15% | 已实施 `0b10ee73` |
| P0 | 常数包络线性立体声 voice 快路径 | `par` 占剩余墙钟 ~8 成；预计 voice 内核 5–15% | 已实施 `7d3e83fa`（实测 8–10%） |
| P1 | SF2 每轨 TrackFx（合唱/混响）与 reduce | SF2 场景 `reduce_ms` 78/276 ms（28%），单线程处理 16 轨；预计 SF2 1.2–1.3× | 未实施（见 §4） |
| P1 | 高密度 NoteOn/淘汰（rate 1M、burst 1M） | rate1M `note_on` 101/222 ms（45%）；burst 1M 386 ms、峰值 RSS +~510 MB；预计 1.3–2× 需复用/延迟淘汰/通道常量缓存 | 未实施（见 §4） |
| P2 | 引擎杂项（每块 `channel_sends.clone`、`refresh_channel_mask` 二次扫 voice、每次 note_on 的通道常量 powf/sincos） | 单点在钢琴 1–3%，加总 5% 内；低风险 | 未实施 |
| 不做 | Note template cache / 固定力度/阈值 / 更换块长 / GPU | 模板缓存属于缓存路线且要处理截断与失效，违背“不引入缓存、不要阈值”的约束；更换块长需重验插件与全部语义 | 明确不做 |

## 3. 本轮实施与同轮 A/B

### 3.1 已实施改动

1. **`e3101035` 整块向合成器派发**
   - 引擎仍按 tick 顺序调用 `dispatch_and_find_next` 以保持同 tick 顺序（CC→音符→NoteOff）
     与精确事件时间，但不在 tick 边界调用 `render_range`；一个 span 只在末尾调用一次
     `render_cpu_segment(offset, frames)`。CpuSynth 已有的事件 sample 切段、
     `defer_events`/`deferred_release_frame`/`deferred_kill_frame`/`dup_steps` 负责块内语义。
   - piano 50k/30s 的 `segments` 31,834 → 2,907（后者即块数含尾音）；
     `voice_calls` 323 万 → 34 万。
   - 语义：同轮交替 A/B 中 `wall` 约 3.4 s → 1.7 s（高负载段），`cpu_ms` 约 8.6 s → 4.3 s；
     事件派发顺序、控制事件语义不变；225 项 `yinhe-audio` 单测通过。
2. **`7d3e83fa` 常数包络立体声线性快路径**
   - 在 `render_sub` 常数包络分支内，针对 `linear + is_stereo + !loop_active + !sends_on`
     增加独立循环：样本预切成 `[L,R]` 帧切片并限制到有效长度，去掉循环回绕/声道/插值/发送分支，
     减少边界检查；保持逐样本运算顺序。
   - 与通用路径逐样本一致由新增回归 `stereo_constant_fast_path_matches_generic_loop_path`
     覆盖（滤波开/关、攻击后常数 Hold 段），另 `lfo_grid_output_is_independent_of_block_size`
     保持逐样本跨块长一致。
   - 隔离 A/B（上一版 vs 本版，交替）约 5–10% 提升；本次全链最终结果见 §3.2。
3. **`0b10ee73` span 归并派发**
   - 对满足条件的 span（无 region、无插件乐器、无 CC 事件、无 onset 限流）：
     每个块只扫一次 256 键的下一音符建最小堆，按原顺序 `(start_tick, key, 桶内顺序)`
     k 路归并，用精确 `tick_to_sample(start_tick)` 写入 CpuSynth（clamp 到本块），
     `audible_end`/skip_track/active_notes 记账同原路径；不满足条件自动回退原逐 tick 路径。
   - 单测对比快速路径与加无害 CC 的逐 tick 回退路径：256 键游标/active_notes/位置一致；
     另用真实立体声采样渲染 4 块比较输出，最大样本差 ≤1e-6。
   - 引擎在 `engine.render` 中除 `CpuSynth::render_range` 外的耗时：约 70–150 ms → 8.6 ms
     （30 s 钢琴样本）。

### 3.2 场景矩阵 A/B（3 轮交替，中位数）

命令：`/tmp/yinhe-bench-base-ext`（`af24c238` + 基准/Tracy 埋点，无本轮优化）对比当前构建；
同进程加载音色库时间不计入 `wall_ms`。`x` 为 `audio_seconds / wall`（含尾音渲染，见 §1）。

| 场景 | 基线 Wall (ms) | 新 Wall (ms) | 加速比 | 基线 CPU (ms) | 新 CPU (ms) | 基线 x | 新 x |
|---|---:|---:|---:|---:|---:|---:|---:|
| piano 50k/30s | 1128.6 | **324.2** | **3.48×** | 3405 | 932 | 26.6× | **92.5×** |
| piano 稀疏 300/30s | 147.1 | 138.9 | 1.06× | 381 | 346 | 203.9× | 216.0× |
| rate 10k/s ×3s | 228.1 | **116.4** | **1.96×** | 704 | 310 | 13.2× | 25.8× |
| rate 100k/s ×1s | 141.3 | **95.1** | **1.49×** | 389 | 224 | 7.1× | 10.5× |
| rate 1M/s ×0.5s | 225.3 | 214.0 | 1.05× | 442 | 390 | 2.2× | 2.3× |
| burst 100k 单 tick | 83.7 | 84.0 | 1.00× | 218 | 217 | 3.0× | 3.0× |
| pedal 1k/s ×10s | 593.5 | **249.3** | **2.38×** | 1855 | 787 | 16.8× | 40.1× |
| short 50k/10s | 660.3 | **273.1** | **2.42×** | 2033 | 830 | 15.1× | 36.6× |
| layers (Hammer SFZ) 5k/s ×3s | 210.0 | **94.8** | **2.21×** | 660 | 265 | 14.3× | 31.6× |
| sf2 16 通道 5k/1s | 404.2 | **332.1** | **1.22×** | 1155 | 936 | 2.5× | 3.0× |

- 1M 单 tick burst 单次测量：基线 389.6 ms / 峰值 RSS 1056.6 MB → 新 386.1 ms / 1049.6 MB，
  无改善；`note_on`/瞬时 voice 队列仍是瓶颈（100 万次同 tick NoteOn 造成约 500 MB 临时 voice 内存）。
- 50 万音符（1M/s×0.5s）单次：基线 692 ms/1.22 s CPU → 新 227–260 ms/0.4 s CPU（约 2–3×，
  不同负载下波动；A/B 表中位数 214 ms 偏高，因该场景 `note_on` 占比 45%）。
- 最终 piano 50k/30s 阶段分解（一次安静时段，`--breakdown`）：
  - wall 298.6 ms（**100.5×**，A/B 中位 324.2 ms / 92.5×）；Export render 280.4 ms，
    其中 `CpuSynth::render_range` 271.8 ms；
  - `par_ms` 243.1 ms（占 render 81%）、`note_on_ms` 13.1 ms、`reduce_ms` 5.7 ms、
    `block_end_ms` 4.5 ms、`due_release_ms` 0.7 ms；引擎在合成器之外约 8.6 ms（~3%）；
  - 限幅 + WAV + 进度/等待约 18 ms；`segments` 2,907、`voice_calls` 341,445、
    `voice_frames` 174,811,640、`ns_per_frame` 1.39（wall 口径）。

### 3.3 真实 MIDI 密集片段

`bench_export_matrix`（48 kHz、512 帧、Starry SFZ、逐块开启 `PROF_*` 计时，p50/p95/max 为块耗时）：

| 素材 / 窗口 | 峰值 voices | 块数 | p50 / p95 / max (ms) | x 实时倍率 (render / export) | 结构 |
|---|---:|---:|---|---:|---|
| Broken World @415.38 s ×1 s | 2129 | 94 | 1.374 / 2.722 / 3.275 | 7.33× / 7.50× | `par` 92.1%，`note_on` 1.5%，`block_end` 1.1% |
| start.mid @282.35 s（峰值拍前 2 拍）×0.25 s | 2339 | 24 | 7.785 / 8.672 / 9.379 | 1.44× / 1.41× | `par` 81.8%，`note_on` 7.5%，`block_end` 0.6% |

- `start.mid`：`bench_midi_profile` 给出峰值拍 1602（ppq=1920，约 340 BPM，解析 2.18 s），
  窗口内 302.7 万音符、100% 力度 1–8、59.3% 门长 ≤1 tick；`start.mid` 全量模型解析
  本机 0.87–2.18 s（暖缓存/负载差异）。0.25 s 窗口 2339 voices 已接近 512 帧 10.67 ms 时限，
  均值 7.8 ms；若要提升实时余量，剩余瓶颈是 `CpuVoice::render_sub` 的每 voice-sample 成本，
  `note_on` 仅 7.5%。未测 1 s 长窗口与 256 帧块（块减半后每帧预算相同但调度开销更大）。

## 4. 未实施项与后续排期

1. **SF2 每轨效果器**：`reduce_ms` 78 ms/276 ms（16 轨合唱 + Freeverb 单线程）；可优化
   `Chorus::process` 的每帧 `sin`（两份 sin 可合并）与 `Reverb` 的索引/边界，或把互不相交的
   每轨 TrackFx 放进 Rayon 并行（piano 单轨无发送时零开销）；需保持每轨效果状态独立与确定性。
   `block_end` 在 2156 voices 时占 3 ms（retain/rebuild 每块 O(V)），长尾音场景可增量维护索引。
2. **1M/s NoteOn 与同 tick burst**：`note_on` 101 ms（rate1M 0.5 s）、1M burst 的 500 MB 瞬时
   voice 内存；可考虑 `CpuVoice` 池化/延迟 materialize、按 (key,vel) 缓存通道常量、
   同 tick 超限时在分配前淘汰（当前 `enforce_key_voice_limit` 等 voice 已 push 后按组杀）。
   属于中等风险改动，涉及 per-key/全局上限与 dup 合批语义，需单独回归。
3. **Voice 内核 SIMD / 跨 voice SoA**：当前常数包络立体声已用 `[L,R]` 帧切片引导向量化；
   剩余 8 成墙钟在 `render_sub`，全量 SoA 或 NEON 2-lane 手写预计再 1.2–1.5×，但改动大、
   需保持块长无关逐样本一致（`lfo_grid_output_is_independent_of_block_size` 是硬门）。
4. **引擎杂项**：`channel_sends.clone()`（mixer 每块每通道）、`refresh_channel_mask` 二次扫
   voices、`voice_params` 每次 note_on 重算通道常量 `powf/sincos`、`VoiceParams` 缓存；
   每项预计 1–3%，适合独立小提交。

## 5. 验证与边界

- 自动化：
  - `cargo test -p yinhe-synth --lib`：108 通过（含新增立体声快路径逐样本回归）。
  - `cargo test -p yinhe-audio --lib`：251 通过（含 span 派发状态/端到端输出回归；24 ignored）。
  - `cargo clippy -p yinhe-audio -p yinhe-synth -p yinhe-bench --all-targets`：通过，无新增警告。
  - 回归覆盖：快速 span 派发与逐 tick 回退的 256 键游标/活动音符/端到端输出（≤1e-6）；
    常数包络快路径与通用循环逐样本相等（滤波开/关）；LFO 网格跨块长逐样本一致；
    强 tempo（多 tick 映射同 sample）、循环、单声道、SFZ/SF2 既有测试。
- 未覆盖 / 未验证：
  - Windows/Android/iOS 构建与实机性能未测；本轮快路径仅用标准切片/浮点代码，不依赖平台 intrinsics。
  - 未对旧版发布包做完整 WAV 逐样本听测/差分；等价性由上述逐样本/输出回归与既有测试保证。
  - 带插件乐器/插入效果器、循环区间、MIRINAE region、实时自适应 onset 限流的片段自动走回退派发，
    未在本轮做额外性能优化；`start.mid` 仅测 0.25 s 窗口；SF2 仅测 GeneralUser-GS 16 声道 5k/1s。
  - Tracy trace 未采集（本机 capture 版本握手不兼容），系统采样与 `PROF_*` 已覆盖归因结论。
  - 机器负载波动大：表中加速比是同一时段交替运行的相对值；跨时段绝对值可差 2 倍以上。
