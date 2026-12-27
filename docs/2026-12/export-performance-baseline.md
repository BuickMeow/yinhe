# Yinhe 全链路导出性能基线（第一轮）

## 环境与方法

- 机器：Apple M5（10 核）/ 32GB / macOS；同时有其他应用在运行（存在后台负载，未关闭）
- 构建：`cargo build --release -p yinhe-bench`，测量用提交 `8a3bb913`（包含本轮导出/音频修复）
- 入口：`cargo xtask bench <name>`（`yinhe-bench` 独立进程、单场景、单行 JSON）
- 计时：每个场景先构造/解析样本，样本准备不计入导出 wall；导出期间用 `getrusage` 取进程 user+sys CPU 与 lifetime 峰值 RSS，并另记导出前 RSS
- 临时文件：2ms 采样输出目录中隐藏临时文件峰值；短于采样间隔的临时文件可能记为 0
- 音频渲染样本：合成 50,000 音符 / 30s、48k、16-bit、Starry Studio Grand SFZ；`render_ms/limiter_ms/write_ms` 来自 `ExportProgress`
- 说明：这是首轮 release 基线，不是优化前后的最终验收；导入/导出器多数仍是同步链路，尚无独立 Tracy spans，阶段时间来自导出进度回调

重复次数：常规场景 5 轮，`start.mid` 加载与 5,555,555 音符 MIDI 导出各 3 轮。表中为「中位数（最小–最大）」。

## 首轮结果

### 1. MIDI 加载 / 导出

| 场景 | 样本 | Wall | CPU | Peak RSS（导出前 RSS） | 输出 | 临时峰值 | 吞吐 | 阶段 |
|---|---|---:|---:|---:|---:|---:|---:|---|
| `midi-load` | `cyber-night.mid`（20 万音符，46 轨，2.2MB） | 6.5ms（6.0–11.2） | 28.1ms | 43.0MB（5.5） | — | — | 30.8M 音符/s | — |
| `midi-load` | `start.mid`（1.64 亿音符，799 MTrk，1.31GB） | 801.9ms（778.8–1445.7） | 5637ms | 5276.8MB（5.5） | — | — | 204.8M 音符/s | 单次暖缓存暖页缓存；峰值含解析期临时缓冲 |
| `midi-export` | 合成 100 万音符 / 1 轨 | 54.4ms（51.4–55.2） | 49.7ms | 67.1MB（57.2） | 6.00MB | 5.72MB | 18.4M 音符/s | indexing 2.3ms，writing 49.4ms |
| `midi-export` | 合成 100 万音符 / 16 轨 | 37.0ms（33.2–38.8） | 32.3ms | 57.6MB（53.4） | 6.88MB | 6.56MB | 27.0M 音符/s | indexing 2.7ms，writing 31.2ms |
| `midi-export` | `cyber-night.mid`（20 万音符，46 轨） | 9.0ms（9.0–12.1） | 9.2ms | 45.9MB（42.9） | 1.74MB | 1.07MB | 22.2M 音符/s | indexing 0.63ms，writing 8.31ms |
| `midi-export` | `5K ... 5,555,555 notes`（555 万音符，74 轨） | 183.7ms（179.1–184.4） | 182.8ms | 218.4MB（176.0） | 33.59MB | 31.50MB | 30.2M 音符/s | indexing 14.6ms，writing 168.7ms |

- 1M 1 轨 / 16 轨与 5.55M 真实样本均做了导出后回读校验（1M 两个场景 `correctness: true`；真实样本仅校验写出成功，未回读以避免加载时间混入，正确性由既有 roundtrip 测试覆盖）。
- 写出阶段占 85%–92% wall：排序、NoteRef 索引、NoteOff 顺序表与事件编码都在 writing 内；`EventBuf` 单轨仍整轨缓冲，临时文件峰值约等于输出大小。
- 1M 16 轨比 1M 1 轨快约 1.5×：排序工作量随每轨音符数下降，说明排序和单轨缓冲是关键路径，而非单纯索引扫描。

### 2. 多工程合并导出

| 场景 | 样本 | Wall | CPU | Peak RSS（导出前） | 输出 | 临时峰值 | 吞吐 | 分段 |
|---|---|---:|---:|---:|---:|---:|---:|---|
| `midi-merge` | 3 个 `.yin` 工程 × 20 万音符 = 60 万音符 | 57.6ms（57.5–58.0） | 77.1ms | 51.1MB（30.3） | 3.60MB | 2.29MB | 10.4M 音符/s | load_merge 26.2ms，finish_sort 0.9ms，export 27.6ms（indexing 1.7ms + writing 25.9ms） |

- 合并阶段（读取 `.yin` + `NoteLoader` 写入临时 `YinModel`）占 46% wall，随后 MIDI 导出再次构造全量 `NoteRef` 索引，占 48% wall；与直接导出 1M 16 轨比，600k 合并吞吐仅 10.4M 音符/s。
- 峰值 RSS 比导出前增加约 21MB，临时模型与 MIDI 导出索引同时常驻；回读校验 `note_count_match: true`。

### 3. MIDI 压缩包（7z / ZIP）

| 场景 | 样本 / 格式 | Wall | CPU | Peak RSS（导出前） | 输出 | 临时峰值 | 分段 |
|---|---|---:|---:|---:|---:|---:|---|
| `archive-export` | 30 万音符 → 7z（LZMA2） | 230.2ms（229.8–233.3） | 224.5ms | 120.7MB（22.6） | 1.18MB | 2.84MB | 生成 MIDI 14.4ms，压缩 214.0ms |
| `archive-export` | 30 万音符 → ZIP（Deflate） | 42.4ms（40.3–42.5） | 35.9ms | 28.9MB（22.6） | 1.26MB | 2.92MB | 生成 MIDI 26.3ms（含回调口径抖动），压缩 13.5ms |

- 7z 压缩占 93% wall；CPU 时间约等于 wall（未见有效多核加速），且峰值 RSS 比导出前增加约 98MB（LZMA2 字典/线程缓冲）。
- 两种格式都会先写完整临时 MIDI（约 1.8MB/30 万音符）再读入压缩，临时峰值接近临时 MIDI + 压缩包半成品之和；本轮已将目标替换改为临时压缩包 + `sync_all` + rename，取消/失败保留旧文件有回归测试。

### 4. FLP / FLP ZIP 导出

| 场景 | 样本 / 格式 | Wall | CPU | Peak RSS（导出前） | 输出 | 临时峰值 | 分段 |
|---|---|---:|---:|---:|---:|---:|---|
| `flp-export` | 100 万音符 → FLP | 27.9ms（24.2–30.1） | 23.5ms | 57.0MB（56.7） | 24.01MB | 22.90MB | indexing 2.5ms，sorting 16.3ms，writing 6.3ms |
| `flp-export` | 100 万音符 → FLP ZIP | 245.1ms（242.0–248.1） | 237.4ms | 58.2MB（57.7） | 7.05MB | 29.63MB | indexing 2.4ms，sorting 16.2ms，writing 13.8ms，compressing 212.0ms |

- FLP 原始导出中排序占 58%、写出占 22%、索引占 9%；24 字节/音符输出在 1 亿音符时约 2.40GB，需把 FLdt 32 位长度/FL Studio 打开限制纳入验收。
- FLP ZIP 的压缩占 86% wall；临时峰值为 29.6MB ≈ 原始 FLP 24MB + zip 半成品，完整多一次读写。
- `peak_rss_mb` 是进程 lifetime 峰值，`synth_model` 准备期已有更高峰值时，导出瞬时增量可能被掩盖；后续需要单独追踪导出期分配。

### 5. 原生 `.yin` 保存

| 场景 | 样本 | Wall | CPU | Peak RSS（导出前） | 输出 | 临时峰值 | 分段 |
|---|---|---:|---:|---:|---:|---:|---|
| `project-save` | 100 万音符 / 1 轨 | 41.8ms（39.3–42.5） | 30.9ms | 67.6MB（57.5） | 2.30MB | 2.19MB | collect 0.3ms，sort 26.9ms，compress 12.0ms |
| `project-save` | 100 万音符 / 16 轨 | 42.3ms（42.3–42.4） | 33.7ms | 65.3MB（54.3） | 2.31MB | 2.20MB | collect 0.3ms，sort 29.1ms，compress 12.4ms |

- 排序（256 路归并）占 64%–69%，压缩约占 29%；输出先在内存完整生成再写临时文件，临时峰值约等于输出大小；回读音符数匹配。
- 源码中单轨大缓冲仍可能一次撑大 16MB 分帧，本轮 1M 样本未覆盖该退化边界。

### 6. WAV 离线音频渲染

| 场景 | 样本 | Wall | CPU | Peak RSS（导出前） | 输出 | 实时倍速 | 最大声部 | 分段 |
|---|---|---:|---:|---:|---:|---:|---:|---|
| `audio-render` | 50,000 音符 / 30s / 48k / 16-bit / Starry SFZ | 979.3ms（967.0–989.7） | 3162.1ms | 544.3MB（544.1） | 5.95MB | 30.6×（30.3–31.0） | 102 | render 954.7ms，limiter 6.3ms，write 10.8ms |

- 渲染引擎占 97.5% wall，限幅与 WAV 写出合计不足 2%；CPU/wall 约 3.2×（包含引擎/回调相关线程，需后续按线程归因）。
- `peak_rss` 与导出前几乎相同：进程峰值来自音色库/引擎准备，导出本身在该样本下没有明显新增峰值；临时字节为 0（WAV 直接写最终路径，仍是数据安全待办）。
- 首次试听/首次播放探针（非此基准进程）：`YIN_PERF=1 YIN_PERF_PREVIEW=1` 与 `YIN_PERF_AUTOPLAY=1` 分别打开 `352_BPM81.mid` 与 `start.mid`，8s 内累计 `underruns=0`，`auto preview` 正常触发；详见 `audio-loading-attribution.md`。

### 6.1 音色库加载峰值内存（`audio-load`，3 轮中位数）

| 音色库（1000 音符模型） | Wall | CPU | Peak RSS（导出/加载前 RSS） |
|---|---:|---:|---:|
| `GeneralUser-GS.sf2` | 78.3ms | 22.3ms | 33.5MB（7.3） |
| `Nexus Trap Piano V2.sf2` | 179.0ms | 750.1ms | 838.8MB（7.4） |
| `Project CF-162.sf2` | 173.5ms | 799.2ms | 939.0MB（7.2） |

- 两个大 SF2 峰值 RSS 都超过 800MB，说明并行加载/重采样的临时 PCM 仍是主要内存来源；当前保留速度实现，后续若支持多音色库同时驻留需重新评估预算。
- `audio-load` 的值包含 cpal spawn/线程创建与 SF2 解码，壁钟高于单独 SF2 构建微基准；对比时需保持同一链路口径。

## 第一轮结论与优化优先级

1. **P0：MIDI 导出索引与排序/单轨缓冲**
   - 写出占 85%–92%；1M 单轨 54ms、16 轨 37ms、5.55M 真实 184ms；全曲 `NoteRef`（12B/音符）、NoteOff 顺序表（4B/音符）与单轨 `EventBuf` 是主要重复数据和排序成本。
   - 下一步应比较基数排序、多路归并（利用 key 桶/时间有序）与最小堆 NoteOff，并评估真正逐轨/分块编码；1.64 亿音符下仅索引理论约 2GB。
2. **P0：多工程合并直接生成导出计划**
   - 600k 合并样本中 merge 26ms + export 28ms，临时合并模型与二次索引同时常驻；应避免先构造可编辑 `YinModel`，直接流式输出 MIDI 事件并保留时间基准/轨道映射/指挥事件语义。
3. **P1：压缩包导出消除临时文件与 7z 并行核实**
   - 7z 压缩占 93% 且 CPU≈wall，峰值 RSS 增加约 98MB；先验证 `sevenz-rust2` 流式写入是否能利用多线程/字典预算，再决定有界管道；ZIP 可直接串流到临时压缩包。
   - 任何流式改造必须保留已有「临时归档 + sync_all + rename」目标保护。
4. **P1：FLP 索引/排序复用与 FLP ZIP 去中间文件**
   - FLP 排序 16.3ms/1M 占 58%，且 MIDI/FLP 各维护一份 `NoteRef` 与按轨收集；先共享底层按轨分发/排序，再验证 FLP ZIP 直接串流压缩；保留 FLzt 体积限制检查和 FL Studio 打开验收。
5. **P2：`.yin` 保存压缩/排序及大轨分帧**
   - 1M 样本 sort 27ms、compress 12ms；优先排查单轨巨大帧与内存复制链（列缓冲 → compress → pack → write），补 5M/单轨专门基准。
6. **P2：音频导出合成吞吐**
   - 当前 render 占 97%+；先按 Note dispatch/voice allocation/stealing/插值/ADSR/filter/mixing 既有微基准归因，WAV 批写/限幅暂不是首轮主要瓶颈；补插件路径与首次试听/播放专项。
7. **基准体系后续补齐**
   - 本轮工具：`cargo xtask bench <midi-load|midi-export|midi-merge|archive-export|flp-export|project-save|audio-load|audio-render>`；已在 `yinhe-bench` 输出统一 JSON 指标。
   - 待补：导出期专用分配追踪（当前 lifetime peak 会被样本准备期掩盖）、Tracy 导出阶段 spans、真实大工程 `.yin` 保存/重开、插件导出、`start.mid` 1.64 亿音符完整导出（预计超 120 秒，不纳入常规基准）、WAV 取消/已有目标保护。

## 本轮已修复的相关缺陷（基线前置）

- MIDI 7z/ZIP 改为临时归档成功关闭后原子替换，取消/失败保留旧目标；修复 ZIP 取消因 `Interrupted` 被 `std::io::copy` 重试导致卡死。
- MIDI writer 文本事件非 UTF-8 编码不再 `Box::leak`。
- 导出/冻结离线模式不再发布播放状态，避免 cpal 回调把离线空 ring 误计为实时欠载，并在 `ExportProgress` 暴露 render/limiter/write 与峰值声部数。
- FLP 排序前上报 `Sorting`，使阶段耗时与索引区分。

## 第二轮优化评估与应用

同机 release A/B（交替 5 轮中位；此轮系统负载高于首轮，因此使用同轮前/后对比，不把绝对耗时和首轮直接混比）：

| 路径 | 场景 | 优化前 | 优化后 | 收益 | 临时/内存 |
|---|---|---:|---:|---:|---|
| MIDI 导出 | 100 万音符 / 1 轨 | 66.0ms | **30.3ms** | **2.2×** | 输出字节数一致，峰值 RSS 66→68MB |
| MIDI 导出 | 100 万音符 / 16 轨 | 44.9ms | **12.5ms** | **3.6×** | 输出字节数一致，峰值 RSS 58→64MB（并行缓冲受 32MiB 预算约束） |
| MIDI 导出 | `5K ... 5,555,555 notes` 真实 MIDI | 262.9ms | **61.7ms** | **4.3×** | 输出 33.59MB 一致，峰值 RSS 222→221MB |
| 多工程合并 | 3×20 万 `.yin` | 83.7ms | **56.1ms** | **1.5×** | 导出段 42.2→**11.1ms**（3.8×）；合并读取段仍约 41ms |
| FLP 导出 | 100 万音符 | 37.7ms | **21.5ms** | **1.75×** | sorting 25.6→6.8ms，输出一致 |
| FLP ZIP | 100 万音符 | 418.9ms | **347.9ms** | **-17%** | 临时峰值 29.6→**6.73MB**；压缩仍占主导 |
| MIDI ZIP | 30 万音符 | 89.3ms | **61.1ms** | **-32%** | 临时峰值 2.92→**1.20MB** |
| MIDI ZIP | 100 万音符 | 250.0ms | **212.8ms** | **-15%** | 临时峰值 9.72→**4.00MB** |

### 已应用改动

- MIDI writer：每轨 start/end 排序改用 Rayon 并行排序；多轨按 32MiB 估算编码结果预算分批并行编码并按原轨序写出（单轨超预算走串行并保留逐音符进度）；NoteOn/NoteOff 走直接从 EventBuf 快速写字节路径，并给 varlen 加单字节快速返回。多轨并行编码在批次开始前先发出 Writing 进度，保证阶段计时准确。
- FLP writer：每轨 NoteRef 排序改为 Rayon 并行排序；FLP ZIP 直接把 FLP 流写入 ZipWriter Deflate 入口，不再落完整 raw FLP 临时文件后重读。
- MIDI ZIP：直接把 MIDI writer 输出接到 ZipWriter，不再生成/回收临时 MIDI；7z 因 ArchiveWriter 仍需要 Read 输入暂保留临时 MIDI。
- 多工程合并导出直接受益于 MIDI writer 改动，导出段从 42ms 降到 11ms；合并读取/临时模型构建仍是当前大头（约 41ms），下一轮适合评估直接导出计划。

### 未应用 / 需继续评估

- **7z 压缩策略调参**：临时对比了 1/2/4/8MiB chunk 与 level 5/6；在本轮机器高负载波动下未得到稳定的 wall 收益，且不同策略影响压缩率与峰值内存，未修改默认 `8MiB chunk / level 6 / 最多 8 线程`。后续应在低负载下按相同样本做 5 轮交替再决定，优先研究 `sevenz-rust2` 能否直接接流式输入消除临时 MIDI。
- **`sevenz-rust2` 流式输入**：`push_archive_entry` 只接 `Read`，需要进一步确认 `prepare_block`/管道方案能否保持取消、有界内存与当前压缩格式兼容；本轮未引入有风险管道。
- **多工程合并直接计划**：仍会先构造临时 `YinModel` 再建 MIDI 索引，导出段虽已缩短，架构层重复模型尚未消除。
- **`.yin` 保存 / 音频渲染**：本轮未改动；`.yin` 保存的 256 路归并排序与音频引擎合成吞吐仍是后续独立专项。
- 覆盖边界：多轨并行编码的单核设备收益、移动端 32MiB 预算下的内存/线程表现、FL Studio 实际打开新流式 FLP ZIP、外部工具解压新流式 MIDI ZIP 均未实测；FLP ZIP 与 MIDI ZIP 的 `zip` crate 回归测试通过。

## P0 数据安全与正确性收尾（Build 4203 后续）

### 统一安全替换
- 新增 `yinhe_core::io_util::replace_file`：同目录临时文件写完并关闭后直接 `rename` 替换；失败返回错误并保留原目标。删除 MIDI / MIDI 压缩包 / FLP / FLP ZIP 四处 Windows `remove_file + rename` 兜底（std Windows 实现为 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`）。
- 故障注入测试验证：替换失败时旧目标内容不变、临时文件由调用方清理；成功路径替换已有文件。Windows 实机失败场景尚未验证（本机 macOS）。

### ZIP 取消延迟
- MIDI writer 新增 `MidiExportControl { cancel, pause }`；索引、去重、排序前后、逐音符编码与 256KiB 分块写入均可中断；多轨并行编码共享取消/暂停信号。ZIP 流式导出取消时不再只退出回调。
- release 基准取消实测（`--cancel-ms 50`，取消后到返回 + 清理完成，目标预先存在旧内容）：

| 样本 | 取消延迟 | 结果 | 清理 |
|---|---:|---|---|
| 1M 合成音符 ZIP（取消于 50ms） | **3.1ms**（优化前 45.3ms） | 返回已取消，旧目标保留 | 无临时残留 |
| 5M 合成音符 ZIP（取消于 50ms） | **2.5ms** | 返回已取消，旧目标保留 | 无临时残留 |
| 10M 合成音符 ZIP（取消于 50ms） | **25.0ms**（处于不可分割排序阶段） | 返回已取消，旧目标保留 | 无临时残留 |
| `start.mid`（1.64 亿音符）ZIP（取消于 300ms） | **22.7ms** | 返回已取消，旧目标保留 | 无临时残留 |

- 7z 生成 MIDI 阶段已接入控制信号；但 `sevenz-rust2` 读完输入后的压缩阶段取消仍可能等待第三方压缩完成，未做管道验证。

### MIDI 并行归并语义
- 同 start 的同键音符按 `end_tick` 降序写出，保证 LIFO 再导入能恢复原结束与力度；共同键/零长度/不同力度 gate/嵌套音符/Program Change/端口/通道前缀/CC 加入 roundtrip 回归测试。
- 与旧写出器（`6c0c7a2f`）在探针模型上的实际事件差分一致（EVENT/NOTE/TRACK/LANE 全部一致）。
- 桌面 MIDI 导出与合并导出的暂停改为控制信号，并行编码期间也可暂停。

### 并行预算实测边界
- 预算不是硬内存上限；估算已纳入 NoteOff/EventBuf（10B/音符）、自动化与 Program Change（保守 64B/源事件）、歌词文本与基础缓冲。
- 实测 release 峰值：10M 单轨：peak RSS 604.6MB（输出 60.0MB）；100k 音符 + 200 万 CC 单轨：156.1MB（导出前 71.9MB）；2M 音符 4 轨 × 50 万 CC：估算修正前 260.3MB、修正后 244.0MB（导出前约 162MB），修正后因分批更保守（并发降低）壁钟 34ms→69ms；1M 音符 16 轨 + 每轨 5 万 CC + 1 万歌词：峰值 133.2MB。

## P1 音频渲染专项（2026-12-27）

详见 `docs/2026-12/audio-render-performance.md`。要点：
- `audio-render` 扩展 piano/rate/short/burst/pedal/layers/sf2 场景与 `--breakdown`/`--prof-mode`；补充块级 Tracy span。
- 实施整块派发、纯 CPU span 归并派发、常数包络立体声快路径。交替 A/B 中位：
  piano 50k/30s 1128.6ms（26.6×）→ **324.2ms（92.5×）**（安静单次 298.6ms / 100.5×）；
  pedal 593.5→249.3ms、short 660.3→273.1ms、layers 210.0→94.8ms（约 2.2–2.4×）；
  rate10k 228.1→116.4ms；SF2 404.2→332.1ms（剩余为每轨 TrackFx/reduce 28%）。
- 真实片段：Broken World 1s 7.5×（p95 2.72ms/512 块）；start.mid 0.25s 峰值窗口 1.41×（p95 8.67ms）。
- 未实施：SF2 每轨效果器并行/优化、1M/s 与百万同 tick burst 的 NoteOn/临时 voice 内存（峰值 RSS 约 1.05GB）、SIMD SoA。
