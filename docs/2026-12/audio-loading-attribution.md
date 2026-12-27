# 音频加载性能专项：首轮 Tracy 归因与音色库优化

## 环境与样本

- 机器：Apple M5（10 核）/ 32GB / macOS，release + `--features tracy` 构建
- MIDI：`/Users/jieneng/Music/MIDIs/start.mid`（1.31GB，164,203,965 音符，826 个 MTrk）
- 音色库：`Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz`（92 个 WAV，48k，大量 24-bit 立体声）
- 设置：临时 `HOME`，48k / Linear 插值，全局音色库仅上述 SFZ
- 采集：Tracy trace（应用启动后立即连接，捕获首次打开工程）；OS 页缓存已暖
- 说明：采样期间机器有其他应用负载（load average 约 10~20），单次 trace 仅作阶段归因，不是最终验收数字

## 首次打开 `start.mid` 的阶段耗时（单次 Tracy trace）

以 `Load::ParseMidi` 开始为 0：

| 阶段 | 区间 / 耗时 | 说明 |
|---|---:|---|
| `Load::ParseMidi` | 0 → 876.7ms | 自研 SMF 解析 |
| 等待 UI 帧 | +41.5ms | 主窗口隐藏期间 eframe 将重绘节流到 100ms |
| `Load::CreateDocument` | 0.62ms | 文档构建 |
| `Audio::AdoptEngine` | 拒绝（无现有引擎） | 首次打开无引擎可复用 |
| `Audio::Spawn` | 19.55ms | cpal 设备/流/引擎/线程创建 |
| 等待 UI 帧 | +97.2ms | 同上，隐藏窗口 10Hz 轮询 |
| `Audio::PrepareModel` | 6.13ms（其中 `Audio::FlattenCC` 6.10ms） | 播放模型准备 |
| `SF::Parse` | 11.16ms | SFZ 文件解析 |
| `SF::ReadSamples` | 114.19ms wall | 92 路中 88 个引用采样，10 线程并行；累计 CPU 约 1023ms |
| `SF::BuildKeyMap` | 1.18ms | 区域展开 |
| `SF::ExpandPresets` | ~0ms | SFZ 无惰性 preset |
| `Audio::ApplySoundFonts` + `Audio::Ready` | 0.22ms | CPU key map 登记 + 就绪 |
| 等待 UI 帧 | +97.7ms | 隐藏窗口轮询等待激活 |
| `Load::Activate` | 0.09ms | 文档激活 |

`Load::ParseMidi` 开始到 `Load::Activate` 结束：**约 1269ms**。  
解析完成后的文档 + 音频准备约 **350ms**（目标 ≤500ms，暖缓存样本下达标）。

主要观察：

- 解析后的真实工作约 153ms（其中并行 SFZ 采样读取占 114ms、Spawn 20ms、PrepareModel 6ms）。
- **约 236ms 消耗在隐藏窗口的 UI 轮询帧间隔**（Parse 结束→CreateDocument、Spawn 结束→PrepareModel、Ready→Activate）；这是下一步完整可用速度的低风险优化点。
- CPU 侧 `PrepareModel` / `FlattenCC` 很轻（约 6ms），不是当前瓶颈。

## 已落地的音色库优化

| 改动 | 样本 / 场景 | 基线 | 结果 |
|---|---|---:|---:|
| SFZ 唯一采样并行读取/解码/重采样 | Starry SFZ，5 轮交替中位（load≈23） | 686.5ms | 131.3ms（约 5.2×） |
| 同上峰值内存 | 同上 | 497MB RSS | 550MB RSS（并行临时 PCM +53MB） |
| SF2 峰值缓存 + 去重采样并行解码 | Project CF-162.sf2 `(0,0,0)` | 353ms | 96.6ms（约 3.7×） |
| 同上 | Nexus Trap Piano V2.sf2 `(0,0,0)` | 2754ms（峰值扫描 2485ms） | 99ms（约 28×） |
| 同上 | GeneralUser-GS.sf2 `(0,0,0)` | 11.3ms | 6.1ms |
| SF2 并行临时 PCM | 同上两个大 SF2 | 峰值 RSS 837 / 722MB | 1000 / 865MB（+140~160MB） |
| 音色库缓存单飞 | 同 key 并发未命中 | 重复构建 | 只构建一次并共享 Arc（含失败重试/panic 清理） |

## 已否决实验：MIDI 解析与音色库预热完全重叠

在 SFZ 已并行化后，对同一进程内“解析 + SFZ 预热”做了顺序与并发对照（3 轮，暖 OS 缓存）：

| 方式 | 解析耗时 | 总耗时 |
|---|---:|---:|
| 顺序：先解析后预热 | 836–850ms | 962–979ms |
| 并发：预热线程 + 解析同时跑 | 1005–1038ms | 1005–1038ms |

并发时 SFZ CPU 解码与 MIDI 解析争抢同一 Rayon 线程池/内存带宽，解析被拖慢，总耗时反而增加约 40–60ms；因此没有把预取重叠保留进生产路径。后续如要重叠，应只重叠 I/O 等待（磁盘读取），并控制并发预算；音色库准备本身已降到百毫秒级。

## 尚未完成

- 未做同进程再次打开同音色库的 `Audio::AdoptEngine` 成功路径 trace（同音色库再次打开目标 ≤100ms 待测）。
- 未做冷磁盘、三种工程规模、5 轮完整场景矩阵；RSS/CPU 受系统其他负载影响。
- 未覆盖首次试听/首次播放欠载与 GPU 上传阶段（当前主路径为 CPU 音源）。
- `Load::Activate` 前的隐藏窗口轮询间隔可通过加载期唤醒/窗口策略优化，尚未改动。

## P0 收尾验证（2026-12-27，提交 `87b0917b` 附近）

### 隐藏窗口主动唤醒

实现：`yinhe_core::WakeNotifier` 在 MIDI/.yin/归档加载完成、音频 spawn 完成与
`audio_ready` 置位后通知 UI；UI 首次 `ui()` 捕获 root 原生窗口，经独立通知线程
调用 `Window::request_redraw()` 直达 eframe `RedrawRequested` Full pass，绕开
不可见窗口 100ms repaint 节流；其他平台退化为 `ctx.request_repaint()`。

| 场景（单次 Tracy trace） | Parse→CreateDocument | Spawn→PrepareModel | Ready→Activate | Parse 起点→Activate 结束 |
|---|---:|---:|---:|---:|
| 隐藏启动窗口：`start.mid` + Starry SFZ | **0.107ms**（原 41.5ms） | **0.952ms**（原 97.2ms） | **0.060ms**（原 97.7ms） | 913.3 + 176.3 = 1089.6ms（Parse 913.3ms） |
| 前台窗口：先开 `352_BPM81.mid`，再打开 `start.mid` | **0.224ms** | **1.038ms** | **0.168ms** | 852.5 + 37.6 = 890.2ms（Parse 852.5ms） |

解析后工作从约 392ms 降至约 176ms（隐藏窗口，含 SFZ 读盘）；三段等待合计从约
236ms 降至约 1.1ms。前台窗口同样无等待放大。数字为单次归因，机器仍有其他负载。

### 同音色库引擎复用

同一进程先后通过 macOS 文件打开事件打开两份 `352_BPM81.mid`（主窗口可见）：

- 第二次 `Load::ParseMidi` 1.417ms；
- `Audio::AdoptEngine` **0.089ms**，Tracy message：
  `Audio::AdoptEngine ok: reused engine and soundfonts covered`；
- 清除旧 `audio_ready` 后等待 renderer：`Audio::PrepareModel` 0.028ms，
  `Audio::Ready` 后约 **0.44ms** 执行 `Load::Activate`；
- Parse 起点到 Activate 结束约 **22.8ms**（含首次文档创建/UI 帧间隔）；无 `Audio::Spawn`。
- 修复了过户时旧 `audio_ready` 提前放行、以及在线替换音色库时 `sf_loaded_base`
  未重置的问题（`7f8f932e`）。

### 首次试听 / 首次播放欠载

- `underrun_samples` 现在按渲染器 `render_active`（播放/试听/空闲乐器/尾音）计数；
  新增 `YIN_PERF_PREVIEW=1` 探针在音频就绪后通过正常 `PreviewNotes` 通道触发一次试听。
- `352_BPM81.mid`：`YIN_PERF_PREVIEW=1` 触发 `auto preview track=1 channel=0 key=60`，
  `underruns=0`；`YIN_PERF_AUTOPLAY=1` 首次播放 8s 内 `underruns=0`。
- `start.mid`（1.64 亿音符）+ Starry SFZ：首次试听与自动播放分别运行 8s，
  两者均 `underruns=0`（`auto preview track=1 channel=15 key=60`）。
- `xsynth-soundfonts` 依赖已在 `1cada93a` 移除（`Cargo.lock` 中已无该包）。

## 相关提交

- `5a8d1fee` 加载链路 Tracy 阶段埋点
- `940aa100` SFZ 采样并行加载重采样
- `fb63f83b` SF2 预设展开并行解码采样并复用峰值
- `303bc803` 音色库缓存未命中单飞构建
- `1cada93a` 移除 xsynth-soundfonts 并直接使用 rubato
- `87b0917b` 后台加载/音频就绪后主动唤醒 UI
- `5d79421d` 纯试听欠载计数与自动试听探针
- `7f8f932e` 引擎过户等待新模型就绪后再激活
