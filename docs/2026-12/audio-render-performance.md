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
  - `cargo test -p yinhe-audio --lib`：227 通过（含 span 派发状态/端到端输出回归；24 ignored）。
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

## 6. 第二轮（2026-12-27 续，基线 `a70545f1`）

### 6.1 提交与测量口径

- 本轮提交：`f0c64394`（单层 NoteOn 出生帧预淘汰）、`32cc6e23`（SF2 合唱/混响按块处理）、
  `3e30d361`（SF2 每轨效果器与尾音并行）、`62c14f2e`（导出基准 `YINHE_BENCH_FRAMES`），以及本报告。
- 环境：Apple M5（4P+6E）/ 32GB / macOS 27.3，release；共享机 load average 约 4.7–9.6
  （最差样本有孤立尖峰）。所有 A/B 同轮交替 5 轮取中位数并记录 min–max；`wall_ms` 是
  `ExportStart` 到导出完成的端到端墙钟（音色库加载不计入），`cpu_ms` 是进程累计 CPU，
  `PROF_*` 是各阶段中位墙钟/阶段累计，峰值内存取进程峰值 RSS。
- 统计注意：共享机不同轮次绝对值可差 1.3–2 倍；跨提交的单次值只作趋势参考，不把
  不同轮次的绝对毫秒直接相减。Tracy 采集构建与关闭 feature 的普通 release 构建分别验证。

### 6.2 单层 NoteOn 出生帧预淘汰（`f0c64394`）

**语义与改动**：只在单层可合批 NoteOn 的 `CpuVoice::new` 之前，按
`enforce_key_voice_limit` 完全相同口径计算最弱旧组：新组排序更弱、旧最弱组同帧 pending、
淘汰新组后旧组不超过每键上限时，跳过创建（新组原本出生包络为 0，同帧 kill 不贡献
音频）。同时维护 `evicted_per_key` 与存活时长统计；多层、历史组已超限或任意不确定
条件继续走原循环。回归测试 `early_key_reject_matches_reference_state_and_audio` 对比
开关 `set_early_key_reject(false/true)` 的音频（≤1e-6）以及活跃 voice、索引、淘汰计数、
存活时长分桶完全一致。

**最终同轮 5 轮 A/B（`yinhe-bench audio-render --scenario burst --notes 1000000 --seconds 1 --breakdown`）**：

| 指标 | 基线 `a70545f1` | 当前 | 变化 |
|---|---:|---:|---:|
| wall（中位数，范围） | 439.3 ms（434.7–697.3，含一次尖峰） | 263.8 ms（259.7–289.9） | **1.66×** |
| render（端到端） | 427.9 ms | 250.9 ms | 1.71× |
| CPU 累计 | 707.5 ms | 376.4 ms | 1.88× |
| 峰值 RSS | 1046.6 MB | 628.6 MB | **-418 MB** |
| `note_on` 阶段 | 189.6 ms | 90.7 ms | 2.09× |
| `par` 阶段 | 92.7 ms | 41.5 ms | 2.23× |
| `voice_calls` / `voice_frames` | 948,494 / 71.1M | 52,682 / 26.3M | -94% / -63% |
| `retain` / `block_end` | 6.3 / 9.6 ms | 0.2 / 0.3 ms | 预淘汰后的顺带收益 |

- 小规模定点 A/B（同轮 5 轮，另一时段）：10k burst 64.1→58.0 ms，100k burst
  105.8→82.3 ms；100k burst 的 `on_new_ms` 5.4→0.1 ms。
- 实时合成核 `realtime_synth_bench --scenario burst --sf starry --block 256`：
  60k 同采样爆发首块 max 20.5→13.1 ms（3 轮交替，`audio_peak` 完全一致）；100k 首块
  max 35–38→19–21 ms。`live_midi_e2e` 60k 同采样爆发 null 路径测试也完成，无队列丢弃。
- 边界：只覆盖单层、可合批、出生帧必被每键上限淘汰的组；多层组、同帧最后强弱竞争、
  全局上限淘汰和释放层继续走原路径。同一 tick 原始顺序、跨轨道合批、`dup` 引用计数和
  显式 NoteOff/end_sample 语义不变。

### 6.3 SF2 效果器按块处理与并行（`32cc6e23`、`3e30d361`）

**算法改动（`32cc6e23`）**：

- Reverb 的 Comb/Allpass 按循环缓冲回绕切段连续扫完整块，去掉每帧回绕分支和重复索引；
  Comb 的 `damp` 原本恒为 0，删除无效的 `store` 状态；Allpass 串联顺序不变。
- Chorus 局部保存 `idx`，去掉每帧 `rem_euclid`/取模，负位置用加 len 与回绕判断。
- 与逐帧参考实现的差分回归 `optimized_reverb_chorus_match_reference`（`effects.rs`，
  64/512/513 帧、多块）通过：Reverb 最大差 ≤1e-6、Chorus ≤1e-5。
- 隔离微基准（390×512，单轨）：Chorus 3.92→2.81 ms、Reverb 6.58→1.50 ms、
  TrackFx 8.25→5.01 ms。SF2 5k/1s 的 `reduce_ms` 在仅算法提交前后约 78.9→46.6 ms。

**并行改动（`3e30d361`）**：

- 活跃轨：先把需处理的 TrackFx 借到按 slot 的临时数组，按轨道并行处理，再按原 slot
  顺序写回、取峰值、汇总通道；只有 1 个任务时直接顺序处理。
- 无声部轨道的 4 秒效果尾音：各轨独立处理到临时块，再按原轨道顺序累加并扣减尾音计时。
- 回归 `parallel_track_fx_and_tails_match_single_track_runs` 覆盖活跃段 + 尾音段，
  多轨并行与逐轨串行输出最大差 ≤1e-6；`fx_tail`/湿声断言确认进入尾音路径。

**最终同轮 5 轮 A/B（`sf2 --notes 5000 --seconds 1 --breakdown`，5 轮交替）**：

| 指标 | 基线 | 当前 | 备注 |
|---|---:|---:|---|
| wall（中位数，范围） | 355.2 ms（333.8–453.5） | 326.3 ms（306.8–335.4） | 约 1.09× |
| render | 346.2 ms | 319.1 ms | |
| CPU 累计 | 939.1 ms | 1023.8 ms | 并行唤醒 Rayon 线程的额外 CPU（约 +9%） |
| `reduce_ms` | 84.6 ms | 40.9 ms | 效果器算法 + 并行尾音 |
| `par_ms` | 248.2 ms | 262.7 ms | 该轮工作线程调度/负载波动，非优化方向 |
| `note_on` / `retain` / `block_end` | 3.8 / 3.2 / 3.8 ms | 4.0 / 2.8 / 4.0 ms | sf2 主成本是 voice + 效果器 |

- 并行提交同轮（算法版 vs 并行版，7 轮交替）：wall 276.1（258.7–292.9）→
  267.6（266.2–284.7）ms，`reduce_ms` 48.2→34.5 ms；CPU 840.1→912.0 ms。
- 代价与边界：并行只对多条独立效果轨道启用，单轨/单任务不唤醒线程；CPU 累计会高于
  串行（此处约 +8%），共享机或 CPU 受限时会压缩 wall 收益。多引擎并发、SF2 轨道数
  很多、Windows/Android 线程调度未测；未给并行化增加人为阈值/缓存。

### 6.4 Tracy 采集链路修正与埋点开销复核

- 版本：`tracy-client 0.19.1` / `tracy-client-sys 0.31.0`（Tracy 0.15.0，
  ProtocolVersion=83）与本机 `tracy-capture 0.15.0` **兼容**。此前握手失败是
  capture 在客户端监听 8086 前就连接/重试；不是版本不兼容。
- 正确顺序（客户端先启动并监听，capture 后连接）：

```sh
cargo build --release -p yinhe-bench --features tracy
./target/release/yinhe-bench audio-render --scenario sf2 --notes 50000 --seconds 10 &
for i in $(seq 1 400); do nc -z 127.0.0.1 8086 2>/dev/null && break; sleep 0.005; done
tracy-capture -o /tmp/final.tracy -s 4
wait
tracy-csvexport /tmp/final.tracy > /tmp/final.csv
```

- 本次得到的 trace：1.76 s / 12,523 zones / 18 个命名 zone（`Frames: 3` 是 Tracy
  帧统计，不是音频块）；所有音频阶段计数都是 1228 次（每块/每段），没有逐音符/逐事件
  Zone。`sf2 50000/10s` 的 trace 阶段分解（占总 trace 时间）：

| 阶段 | 次数 | 累计墙钟 | 占比 | 说明 |
|---|---:|---:|---:|---|
| `Export::RenderBlock` | 1228 | 1683.0 ms | 84.5% | 导出主循环 |
| `Audio::Render` / `RenderSpan` | 1228 | 1682.8 / 1671.0 ms | 84.5 / 83.9% | 引擎渲染/span |
| `Audio::CpuSynth` / `Synth::RenderRange` | 1228 / 1228 | 1666.8 / 1666.8 ms | 83.7% | 软音源渲染段 |
| `Synth::VoiceFrames` | 1238 | 1601.1 ms | 80.4% | voice 主循环 |
| `Audio::Mixer` / `ChannelDsp` | 1228 | 6.9 / 1.9 ms | 0.3 / 0.1% | 混音/通道 DSP |
| `Export::WriteBlock` / `LimitBlock` | 1228 | 5.9 / 2.5 ms | 0.3 / 0.1% | 写盘/限幅 |
| `SF::ReadSamples` / `ExpandPresets` / `BuildKeyMap` | 210 / 1 / 16 | 24.8 / 6.2 / 6.2 ms | 1.2 / 0.3 / 0.3% | 音色库加载（本次暖缓存） |

- 埋点开销复核（同轮交替 5 轮，普通 release vs `--features tracy` 但**不连接 capture**）：
  - burst 1M：普通 wall 259.9（258.6–262.6）ms vs tracy 261.6（260.1–276.6）ms，
    render 249.7 vs 251.1 ms，CPU 377.0 vs 378.2 ms，约 +0.7%（范围重叠）。
  - sf2：普通 wall 271.1（266.8–299.9）ms vs tracy 255.7（247.0–268.3）ms；
    两种构建在不同时段的差异方向不稳定，说明代码布局/线程调度噪声大于埋点开销，
    未观察到埋点导致的可复现退化。生产发布不启用 `tracy` feature，所有 span 均在
    `#[cfg(feature = "tracy")]` 下，普通 release 零 zone 开销；最终端到端数字全部用
    关闭 feature 的 release 复测。

### 6.5 真实密集 MIDI 持续性能（最终构建）

**离线 `bench_export_matrix`（render 变体，1 轮/项；另有 deadline 变体）**：

| 素材 / 窗口 | 块长 | 峰值 voices | 块数 | render p50 / p95 / max (ms) | x 实时（render/export） | `note_on% / par% / block_end%` |
|---|---:|---:|---:|---|---:|---|
| `start.mid` @282.35 s ×1 s | 512 | 3131 | 94 | 7.668 / 8.797 / 10.026 | 1.40 / 1.37 | 6.4 / 83.2 / 0.6 |
| `start.mid` @282.35 s ×1 s | 256 | 3153 | 188 | 3.682 / 4.653 / 13.558 | 1.46 / 1.42 | 6.8 / 81.6 / 1.1 |
| `start.mid` @282.35 s ×0.25 s | 512 | 2339 | 24 | 8.440 / 9.164 / 9.577 | 1.38 / 1.29 | 7.4 / 81.6 / 0.6 |
| Broken World @415.38 s ×1 s | 512 | 2129 | 94 | 1.502 / 3.392 / 6.817 | 6.26 / 6.52 | 1.3 / 93.0 / 1.0 |
| `tau2.5.9.mid` @321.78 s ×1 s | 512 | 4332 | 94 | 4.826 / 6.282 / 7.070 | 2.19 / 2.20 | 13.8 / 76.7 / 1.5 |
| `cyber-night.mid` @177.65 s ×1 s | 512 | 1616 | 94 | 1.117 / 1.656 / 2.213 | 9.94 / 9.65 | 3.7 / 87.1 / 1.3 |

- `start.mid` deadline 模式（只跑 render，1 s 窗口）：512 帧 p50/p95/p99/max =
  7.476/9.013/10.581/10.581 ms，misses=0/94；256 帧 p50/p95/p99/max =
  3.888/4.582/5.127/5.341 ms，misses=1/188（首位块 1 次超时）。256 帧详细轮出现一个
  13.558 ms 孤立尖峰（同轮 512 帧 max 10.026 ms）；共享机负载下此类尖峰不能归因于算法。
- 256 帧 1 s 的 export/export_sleep：x 实时 1.42/1.00，p95 4.573/6.473 ms；
  512 帧 0.25 s export 为 1.29×、p95 9.903 ms。`start.mid` 仍是 voice 内核主导
  （`par` 81.6–83.2%），`note_on` 已降到 6–7%，且新增了 1 s 长窗口证据。

**实时链路（release，starry SFZ，256 帧）**：

| 入口/素材 | 指标 |
|---|---|
| `realtime_synth_bench` `tau` @321.78 s ×1 s | messages=1,433,456；peak voice=4951；missed=11/188（5.85%）；p50/p99/max=3.641/5.726/5.904 ms；realtime_x=1.44；`evicted_per_key`=632,320 |
| `realtime_synth_bench` `cyber-night` @177.65 s ×1 s | messages=36,848；peak voice=1615；missed=0/188；p50/p99/max=0.578/1.079/1.289 ms；realtime_x=9.66；`evicted_per_key`=15,857 |
| `live_midi_e2e --output null` `tau` | received=1,433,456；queue peak=21,717；dropped=0/overflow=0/panic=0；missed=55/188（29.3%）；p50/p99/max=3.964/8.601/8.965 ms；scheduled 全部事件 |
| `live_midi_e2e --output coreaudio` `cyber-night` | received=36,848；drops=0；missed=0/217；p50/p99/max=1.469/3.324/3.431 ms；underrun_frames=0/underrun_callbacks=0；device_status=ok |

- `live_midi_e2e` 的 null tau 超时率高于直接实时核（29% vs 5.85%），且该轮 load average
  较高；只能说明实时链路在共享机负载下仍有调度余量风险，不能把差值归因于某一个函数。
  CoreAudio 仅测了 cyber-night 的 0 欠载；tau 的真实设备欠载本轮未复测。

### 6.6 SIMD 精准调查（未改代码）

- 方法：`cargo rustc -p yinhe-synth --release --lib -- --emit=asm` 与 `--emit=llvm-ir`，
  定位 `CpuVoice::render_sub` 被内联进 `CpuVoice::render_block` 的符号
  （`...cpu_synth5voice6renderNt...12render_block`，第 2 个 codegen unit）。
- 结果：该函数约 2,031 行汇编 / 2,291 行 LLVM IR，**0 个 `<N x float/double>` 向量类型**；
  153 个标量 `fmul`、88 个 `fadd`、48 个 `fsub`，无 `fmla`；向量指令仅用于 `movi.2d`
  清零和初始化。也就是说 §4.3 原先假设的“自动向量化”并未发生。
- 阻塞原因：常数包络立体声快路径每帧都要执行 `t = time0 + (offset+i)*speed`（f64）、
  `idx = t as u64` 后按数据相关索引 gather `stereo[f]` 与 `stereo[f+1]`，再做线性插值；
  循环里还有 biquad 的串行 `s1/s2` 状态、`idx < sample_length/max_frame` 边界分支和
  stride-6 输出写入。LLVM 无法把这些变成连续 load/store 的向量循环；手写 2-lane NEON
  只能包住少量乘加，gather/滤波递推/分支仍保留，且要维持严格 f32 顺序与跨块一致。
- 历史证据：`simd-envelope-negative.md` 的包络预计算 SIMD 实测让 realtime
  4.09→3.57×（ns/voice-sample 9.4→10.7）；剩余主要是逐帧包络/控制流与采样访问，
  不是单纯乘加。按“不做大规模重写、不保留无收益代码”的约束，本轮仅记录调查，
  不提交 SIMD/SoA 改动；若后续要在 voice 内核继续提速，应优先做跨 voice SoA 或减少
  voice/音符数量，而不是局部手写 2-lane。

### 6.7 第二轮未覆盖与遗留

- 未覆盖平台：Windows/Android/iOS 构建与实机性能；并行效果器仅在本机 macOS
  4 性能核 Rayon 池测试。
- 未覆盖规模：`start.mid` 只测峰值附近 0.25/1 s；未导出完整 1.64 亿音符工程；
  真实实时入口用 `tau`/`cyber`，CoreAudio 只测 cyber-night；未测多引擎并发/带插件乐器
  场景下的效果器并行 CPU 竞争。
- 未做旧发布包与当前 WAV 逐样本听测对比；差异回归集中在早期淘汰/效果器参考实现与
  并行/串行输出，真实 MIDI 的 checksum 只作同构建重复性记录。
- 旧引擎 dispatch 相关探索（缓存 `tick_to_sample`、跳过 span 内结束音符的 active_notes
  记账）在同轮 A/B 无稳定 wall 收益，已撤销未提交，不保留代码；1M burst 的剩余成本在
  voice 预淘汰后的 `note_on` 检查（约 90 ms）和引擎事件队列/派发（约 90 ms）两侧，仍是
  后续低风险优化候选。
- 机器噪声：本轮多次出现单块 10–13 ms 尖峰，范围列已保留最差值；不要把中位数外的
  单次异常值当作稳定回归。

## 7. 第三轮（2026-12-27 续，基线 `8d1545aa`）

### 7.1 提交与测量口径

- 本轮提交：`5adc072d`（NoteOn 按需借用通道状态）、`99207e57`（span 派发批量清理
  + 路由表缓存）、`25904bf8`（结束音符清理成本切换），以及本节报告。
- 环境：Apple M5（4P+6E）/ 32GB / macOS 27.3，release；共享机负载偏高
  （load average 约 5–16，Logic Pro/Edge 等后台应用占用），所有 A/B 同轮交替、
  报告中位数与 min–max；负载尖峰轮次已在范围中保留，不做跨时段绝对值比较。
- 基线二进制在隔离 worktree 构建：`af24c238`（第一轮前）、`a70545f1`（第一轮后）、
  `8d1545aa`（第二轮后）；未切换或重置当前工作树。

### 7.2 ReptilianDarkRitual 长期基准

素材 `ReptilianDarkRitual.mid`（4000 万音符）@219.33s、Starry Studio Grand、
48 kHz。deadline 模式只跑 render（固定预算）:

**512 帧、1s 窗口（94 块），5 轮交替，四基线同轮：**

| 基线 | p50 (ms) | p95 (ms) | p99 (ms) | misses/94 | checksum |
|---|---:|---:|---:|---:|---|
| `af24c238` | 7.881 (7.743–8.094) | 32.968 (32.628–40.470) | 45.959 | 33 | 8ba26…（与后续不同） |
| `a70545f1` | 7.668 (7.575–7.817) | 31.053 (30.689–33.189) | 41.870 | 33 | 9bc10… |
| `8d15` | 7.557 (7.386–7.608) | 32.513 (32.005–33.889) | 42.491 | 33 | 9bc10… |
| 第三轮 | 6.622 (6.510–6.848) | 18.988 (18.692–19.105) | 23.188 | 32 | 9bc10… |

**512 帧、1s 窗口（94 块），另一时段 5 轮交替（`8d15` vs 第三轮最终版）：**

- `8d15`：p50 7.901（7.159–9.357）/ p95 32.985（31.914–39.232）/ p99 45.904 / misses 34。
- 第三轮：p50 6.787（6.687–9.468）/ p95 21.010（18.450–22.977）/ p99 25.764 / misses 33。

**512 帧、3s 窗口（282 块），3 轮交替：**

| 模式 | 基线 | p50 | p95 | p99 | misses/282 |
|---|---|---:|---:|---:|---:|
| 固定预算 | `8d15` | 3.972 | 26.696 | 40.959 | 43 |
| 固定预算 | 第三轮 | 3.792 | 17.928 | 23.963 | 34（34–65，含一轮尖峰） |
| 自适应预算 | `8d15` | 0.538 | 8.955 | 10.353 | 2 |
| 自适应预算 | 第三轮 | 0.528 | 8.907 | 9.757 | 2 |

**256 帧、1s 窗口（188 块），5 轮交替（第三轮为批量清理版，与最终版仅差清理
切换策略）:**

- `8d15`：p50 3.517 / p95 16.667 / p99 22.216 / misses 65。
- 第三轮：p50 2.921 / p95 9.813 / p99 11.863 / misses 57。

**归因结论（有保留）**：`af24→a705→8d15` 三版 p95/p99 基本不变（31–33 / 42–46 ms），
第三轮降到 19–21 / 23–26 ms。`8d15` 到第三轮之间生产代码只有三项：
`5adc072d`（通道借用）、`99207e57`（批量清理+路由缓存+同 tick 换算缓存）、
`25904bf8`（清理成本切换）。burst 定点实验（§7.5）显示其中批量清理占绝大部分，
通道借用单独测只有约 0–3% 且不稳定。因此 Reptilian 密集段的改善主要来自
span 派发结束时的批量清理。但固定预算下仍有约 33 块连续超时
（misses 中位 33、streak 33），即该密集段约 0.35s 内每块仍 >10.67ms——
听感上的平滑改善（p95/p99 约降 40%）与数据一致，但固定预算实时达标未达成；
自适应预算两版都把 misses 压到 2/282（代价是预算收缩，checksum 逐轮变化）。

### 7.3 VoiceFrames 继续分解

**Tracy（当前版，sf2 50k/10s，1228 块）**：`Synth::VoiceFrames` 累计 2543.4ms
（占 trace 85.0%），`Audio::RenderSpan` 2649.8ms（88.6%），`Audio::Mixer` 11.3ms
（0.4%），`Audio::ChannelDsp` 2.6ms（0.1%），`Export::WriteBlock` 8.7ms（0.3%），
`Export::LimitBlock` 3.7ms（0.1%）。全部为块级 Zone（每阶段 1228 次，
`VoiceFrames` 1238 次含尾音段），无逐音符 Zone。

**埋点开销复核（普通 release vs `--features tracy`、不连 capture，5 轮交替）**：
burst 1M wall 中位 188.3 vs 187.5ms、render 178.7 vs 178.0ms、CPU 306.5 vs 302.4ms；
sf2 wall 367.2（281.7–502.7）vs 314.3（267.9–358.9）ms（范围重叠、负载尖峰主导）。
未观察到埋点可复现退化；最终数字均用关闭 feature 的 release 复测。

**prof-mode 受控消融（当前版，export render 中位数，2 轮；mode1=无滤波、
mode2=仅位置/循环+包络、mode3=仅包络推进）**：

| 场景 | mode0 全量 | mode1 无滤波 | mode2 无采样读取 | mode3 仅包络 |
|---|---:|---:|---:|---:|
| piano 50k/10s | 162.9ms (1.00×) | 132.8 (0.82×) | 99.0 (0.61×) | 70.5 (0.43×) |
| short 50k/10s | 381.4 (1.00×) | 309.5 (0.81×) | 199.5 (0.52×) | 154.2 (0.40×) |
| sf2 5k/1s | 346.3 (1.00×) | 311.8 (0.90×) | 145.3 (0.42×) | 112.0 (0.32×) |
| burst 100k/1s | 86.3 (1.00×) | 73.9 (0.86×) | 47.1 (0.55×) | 38.6 (0.45×) |

按差分得到的方向性带宽（占全量比例）：位置推进+循环控制流（mode2−mode3）约
10–17%；采样读取+线性插值+输出（mode1−mode2）约 21–48%（sf2 最高，含发送写入）；
滤波+常数包络快路径（mode0−mode1）约 10–19%。注意 mode1–3 都绕过常数包络
立体声快路径，所以这些是 bounds 而非精确归因。结论：采样访问/插值与输出是最大
可变成本，包络推进本身（mode3）仍占 32–45%——它包含了整段的循环控制流与
`advance_env` 的阶段判断，不能全部归因于包络数学。

**macOS `sample`（5M burst，未 strip 构建，修复前）**：`audio-renderer` 线程
538 个样本中，`BinaryHeap<Reverse<ActiveNote>>::pop` 叶节点 363 个（span 派发
末尾逐项清理 1M 同刻结束音符），`dispatch_event`（note_on 路径）两分支合计
约 105 个，其中 `select_layers_inner → select_key_infos` 47 个；Rayon 工作线程
在 `CpuVoice::render_block`。这直接定位了 burst 剩余成本的第一大块不在
synth 内部，而在 engine 的 span 清理（随后被 `99207e57` 消除，见 §7.5）。

### 7.4 稳定区间与输出布局实验（负结果，已撤销）

两项实验都已回滚，未保留生产代码：

1. **稳定区间旁路**（常数包络立体声快路径内先算整段采样上界、全在界内时
   跳过逐帧边界判断）：`bench_voice_kernel` 7 轮交替，sustain p50 0.243→0.252ms、
   short 1.306→1.354ms、funnel 0.325→0.337ms，全部慢 3–7%，checksum 不变。
   现有快路径的边界判断已被编译器处理得足够便宜，额外分支不值得。
2. **紧凑干声布局**（纯干声 slot 用 2 路 `[L,R]`、含发送 slot 用 6 路，
   含 `out_stride` 透传与按 wet slot 索引的效果器借用）：正确性回归
   （紧凑 vs 6 路逐样本一致）通过，但微基准 sustain/short/funnel 无稳定收益
   （中位数在噪声内、个别慢 1–8%），sf2/short 端到端在负载下无可复现改善。
   实际收益不成立，撤销以避免双布局长期维护成本。
3. 采样切片 `[f32;2]` + `chunks_mut::<6>` 输出实验同样慢 3–8%，已撤销。

### 7.5 极端同采样爆发（本轮主要收益）

**机制**：burst 模型的音符全部 `end_tick=1`，主时长只有 1 tick
（50 samples @48k/120bpm/480ppq），导出第一个块只有 50 帧；900,000+ 个音符在该块
被派发并全部进入 `active_notes`（`keep_active` 因 `end_tick == end_exclusive`
为真），下一块（尾音）结束时逐项 `pop` 全部过期音符，成本 O(k·log V)。
`sample` 采样确认这占 `audio-renderer` 线程约三分之二。

**修复**（`99207e57` + `25904bf8`）：span 末尾清理改为先逐项 pop，当累计
pop 成本（约 2·log2(V)/次）接近一次 O(V) 扫描仍未清理完时，切换为
`into_vec + retain + BinaryHeap::from` 一次过滤+堆化；同时每 span 缓存
每轨 dense 路由表、同 tick 的 sample 只换算一次、连续相同 `end_tick` 只换算一次、
无 0 BPM 剪切段时 `audible_end` 走 O(1) 快路径、不跨 span 的音符不进入
`active_notes`。span 路径与逐 tick 路径的活动音符集合/结束时刻回归断言已补全
（排序集合一致）。

**A/B（`yinhe-bench audio-render --scenario burst`，5 轮交替）**：

| 场景 | 基线 `8d15` wall | 纯批量版 wall | 最终版 wall | CPU（基线→最终） | 峰值 RSS |
|---|---:|---:|---:|---:|---:|
| burst 1M/1s | 285.6 (277.2–312.8) | 190.5 (188.1–197.6) | 211.8 (208.0–225.7) | 402.5→约340ms | 627→628MB |
| burst 5M/1s | 1152.8 (1135.6–1176.4) | 697.5 (692.6–729.5) | 757.0 (740.0–783.4) | 1277.1→约880ms | 905→917MB |

CPU 累计同轮：1M 402.5→310.9ms（纯批量版）；最终版因切换前少量 pop 略高于纯批量版
（338ms），换取“海量活跃中只结束少数音符时不付全堆扫描”的复杂度保证。
`note_on` 阶段仍约 95–103ms/1M（其中 `on_select` 约 37ms、门控求值与
预淘汰扫描其余），`par` 约 40ms。`5adc072d`（不再整份复制约 400B 的
`ChannelState`）单独 A/B：5 轮 282.9→274.4ms，7 轮配对中位 268.9 vs 266.6ms
（范围重叠），属于小额且不稳定的收益，保留理由是严格更少的工作量而非大幅加速。

**实时直连路径注意**：`realtime_synth_bench` 与 `live_midi_e2e` 直接向 `CpuSynth`
投递事件，不经 `AudioEngine` span 派发，因此本轮 dispatch 修复不作用于这两条路径
（只有 `5adc072d` 的通道借用生效）。同轮 3 轮交替（负载偏高）：

| 场景 | `8d15` total_render / missed | 第三轮 total_render / missed | audio_peak |
|---|---|---|---|
| realtime tau 1s/256 | 784.9 (765.6–1262.4) / 57 (42–111) | 945.4 (672.8–1008.3) / 79 (32–83) | 两版均为 11.111 |
| realtime cyber 1s/256 | 181.7 / 0 | 215.0 / 0 | 两版均为 2.326 |
| realtime Reptilian 1s/256 | 1259.9 / 87 (74–88) | 1336.1 / 95 (87–143) | 两版均为 6.371 |
| realtime burst 60k/256 | 471.7 / 1，max 25.9 | 491.1 / 1，max 25.2 | 两版均为 34.726 |

该负载下两版范围大幅重叠，不可归因；`audio_peak`、峰值 voice 与淘汰数逐项一致
（正确性信号正常）。第二轮安静时段的 60k 首块 max 为 13.1ms，本轮两版同测约 25ms，
差异来自系统负载而非代码。

**LiveSynth/CoreAudio（`live_midi_e2e`，2 轮交替，负载偏高）**：

- tau null：两版 received 1,433,456；`8d15` missed 中位 69、丢弃 0；
  第三轮 missed 71、有一轮 queue_peak 47,514 并丢弃 2,754（负载尖峰）。
- cyber CoreAudio：`8d15` missed 中位 2、欠载 640 帧/2.5 次；
  第三轮 missed 中位 0.5、欠载 0 帧（2 轮）。
- Reptilian CoreAudio：发送端在 1s 窗口灌入 7,046,005 条消息，
  两版 queue_peak 均顶满 65,536、丢弃约 180–195 万条、overflow/panic 约 49–54 次——
  这是 65536 实时输入队列的传输层瓶颈，与合成器改动无关，两版无实质差异。

### 7.6 其他真实素材（引擎导出，512 帧/1s，3 轮交替，除注明外）

| 素材 | `8d15` p50 / p95 / misses | 第三轮 p50 / p95 / misses | 结论 |
|---|---|---|---|
| tau @321.78s | 4.781 / 6.346 / 0 | 4.668 / 6.261 / 0（0–1） | 基本中性 |
| cyber-night @177.65s | 2.124 / 3.272 / 0 | 1.767 / 3.007 / 0 | 噪声内中性 |
| Broken World @415.38s | 3.123 / 6.656 / 0 | 3.321 / 7.101 / 0（0–1） | 噪声内中性 |
| start.mid @282.35s（5 轮） | 7.022 / 8.268 / 0 | 6.998 / 8.482 / 0 | 中性 |
| start.mid @282.35s 256 帧（5 轮） | 3.142 / 4.343 / 2 | 3.036 / 4.218 / 2 | 中性 |

tau/start 的主要成本仍在 `par`（voice 渲染），span 清理不是其瓶颈；
第三轮改动没有在这四份素材上显示可复现的退化或收益，保持中性。

### 7.7 SIMD 复核（未改代码）

当前 HEAD 重新生成 release 汇编与 LLVM IR 并定位
`CpuVoice::render_block`（内联 `render_sub`，cgu.02）：

- 汇编 2,031 行：标量 `fmul` 153、`fadd` 88、`fsub` 48、`fmla` 0；
  向量指令仅 31 条 `movi.2d`（清零/初始化）。
- LLVM IR 2,264 行：`<N x float/double>` 向量类型 0 个；`fmul` 143、`fadd` 78、
  `fsub` 54、`load` 202。
- 热循环（标量 `LBB24_78`）每帧仍是 `ucvtf`/`fmul`/`fadd`/`fcvtzu`
  + 数据相关索引 gather（`ldp`）+ 边界分支，之后是串行 biquad 递推。
  与第二轮结论一致：没有自动向量化，且手动 2-lane NEON 只能包住少量乘加；
  gather、串行滤波状态与控制流仍在。结合 §7.4 的稳定区间/布局实验均为负结果，
  以及历史 SoA/帧内 SIMD 负结果（`0a95843f`、`c63fc0e9`、包络预计算 -13%），
  本轮不做 SIMD/SoA 原型，不保留只有汇编层面的猜测性改动。

### 7.8 SF2 效果器并行并发对照

2 实例并发（同一二进制同时跑 2 个 sf2 5k/1s 进程，3 轮交替，每轮每版 2 条）:

- 仅算法版（串行 TrackFx）：wall 中位 574.4ms（359.6–601.3），CPU 中位 1662.2ms，
  `reduce_ms` 中位 104.2ms。
- 算法+并行版（`3e30d361`）：wall 中位 467.5ms（410.3–535.4），CPU 中位 1485.2ms，
  `reduce_ms` 中位 62.8ms。

单实例时并行版 CPU 约 +9%（第二轮数据）；2 并发 trial 中并行版 wall 与 CPU 中位
反而更低，但范围重叠且负载偏高，不能下强结论。至少没有观察到并行效果器在
双实例并发下系统性恶化，保留 `3e30d361`，后续多引擎产品形态下再复测。

### 7.9 停止结论与遗留

- **已确认的本轮收益**：同 tick 海量 NoteOn 的 span 清理从 O(k·log V) 降为
  有界批量清理（1M burst wall 约 -26% 至 -33%，5M 约 -34% 至 -39%），
  Reptilian 密集段 p95/p99 约降 40%，峰值 RSS 仍由第二轮的预淘汰决定
  （1M burst 约 628MB vs 第一轮前约 1047MB）。
- **仍未达标/未解决**：
  1. Reptilian 固定预算 512 帧仍有约 33 块连续超时（密集段总量未变）；
     自适应预算可压到约 2/282 misses，但以削减复音为代价。
  2. Voice 内核成本主要是采样 gather+串行滤波+控制流（prof-mode 带宽与
     汇编双重证据）；稳定区间、紧凑布局、切片输出三项实验均为负结果，
     SIMD 受串行 biquad 与 gather 阻塞，不适合再投入。
  3. `note_on` 仍约 95ns/事件（select 约 37ms/1M 为最大单项，其余为门控求值、
     预淘汰扫描与合批扫描），`LiveSynth` 的 65536 输入队列在 Reptilian 这类
     灌入速率下溢出约 180 万条——这两项属于事件层/传输层，不在本轮 synth
     内核范围内，需要单独设计（批量选层、队列背压/丢弃策略），不能靠降复音
     或吞事件换成绩。
  4. tau/start/Broken World/cyber 在引擎导出路径上与 `8d15` 中性；
     实时直连路径（`realtime_synth_bench`/`live_midi_e2e`）的 tau/Reptilian
     在当前负载下仍有两位数 misses，噪声大，未做强结论。
- **停止建议**：三轮下来，低风险的结构性重复工作已基本消除（事件切段、LFO
  重算、256 键重扫、span 逐项清理、出生帧必淘汰的 voice、效果器逐帧取模）。
  剩余项要么需要架构级改造（跨 voice SoA、队列背压、批量选层），要么收益只剩
  个位数百分比。建议结束性能专项，回到 Yinhe Synth 正式产品开发；
  后续若再开性能工作，优先以 Reptilian/tau/start 的 p95/p99 与
  1M burst wall 为回归门，并先在安静负载下复测本节中性结论。

