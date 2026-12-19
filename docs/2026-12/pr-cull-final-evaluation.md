# PR 全曲驻留、局部工作区 D 与增量维护最终评估

2026-12-19。基线 `a4aeb668`，本机 macOS Release（headless Metal / M5），单进程运行。承接[实施方案](pr-cull-residency-implementation.md)、[架构原型基准](pr-cull-architecture-bench.md)与[摘要档位取舍](pr-cull-retirement-evaluation.md)。本轮不删除任何旧后端，不引入用户设置或第三方源码。

## 一、交付提交

| 阶段 | 提交 | 内容 |
|---|---|---|
| 1 摘要正确性 | `268c97c8 fix(PR): 统一摘要整块语义并保证切轨首帧正确` | 摘要统一为按完整 `(key, start_tick/block)` 块统计；原始 GPU 缓冲保留全部轨道、由 mask 即时过滤；切轨同步重算全部保留档摘要，第一帧即正确 |
| 2 LOD 档位 | `d080e470 perf(PR): 保留五档摘要并移除无效粗档` | 保留 `[4096, 1024, 256, 64, 16]`；移除 262144/65536/16384；补充档位配置基准 |
| 3 局部工作区 D | `59bedae1 perf(PR): 实现局部候选工作区 D 架构与 GPU 同几何重音压紧` | 全曲原始/摘要常驻，visible/args 改为按候选 chunk 扩容的局部工作区（3 槽在途回收）；GPU prepass+主 pass 跳过完全同几何重音 |
| 4 流式加载 | `6247cc08 perf(PR): 按音高桶流式构建上传全曲音符与摘要` | 工作线程池按 key 构建原始/摘要，有界通道交付，主线程逐 key 上传释放；队列积压达到 64 MiB 时提交等待，支持取消并清理半成品 |
| 4 编辑增量 | `36a024c2 feat(PR): 音符编辑增量维护原始层与全部保留档摘要` | Document 记录实际应用的音符净变化；原生层按排序下标直写 12B 或 GPU buffer 拷贝；摘要层按脏块合并区间段级替换，全部保留档独立重算旧/新块 |
| 5 桌面接入 | `20683b10 feat(PR): 桌面钢琴卷帘默认启用 D 局部候选工作区` | 仅主 PR 渲染器启用 D + 重音压紧；其他渲染器与全驻留路径保留作对照 |
| 5 验收基准 | `d9c41be6 test(PR): 补充流式加载、真实编辑与布局矩阵验收基准` | 流式加载、真实 MIDI 编辑、88/128/256 键/纵向/调式/选区矩阵基准 |

## 二、D 局部工作区与同几何重音压紧实测

命令（每行单独进程，均 <120 秒）：

```bash
YIN_ARCH_N=<N> YIN_ARCH_OVERLAP=<low|high|exact> \
  cargo test -p yinhe-egui --release -- --ignored \
  --exact piano_view::gpu_upload::architecture_bench::architecture_d_bench --nocapture
```

合成模型为 3 屏 ×N 可见候选（总音符数约 3N），LOD 关闭；视口 1536×1024。所有矩阵行 CPU/GPU-full/GPU-D 最大像素差均为 **0px**。

### 代表行（单次样本，ms 为 total / GPU 主线程阻塞）

| 场景 | CPU 窗口 first/静止/滚屏/跳转 | GPU-full first/静止/滚屏/跳转 | GPU-D first/静止/滚屏/跳转 | GPU-full 常驻 | GPU-D 常驻（含工作区峰值） | D 工作区峰值 / 分配次数 |
|---|---|---|---|---|---|---|
| 100k low | 6.6 / 8.4 / 3.3 / 3.0 | 4.7 / 8.1 / 7.0 / 3.5 | 4.3 / 5.2 / 3.3 / 3.1 | 4.8 MiB | 4.1 MiB | 0.53 MiB / 1 |
| 1M low | 51.8 / 18.3 / 18.5 / 19.6 | 14.4 / 9.7 / 11.8 / 11.2 | 14.0 / 13.5 / 11.6 / 15.3 | 46.4 MiB | 38.7 MiB | 4.25 MiB / 1 |
| 5M low | 157.4 / 80.8 / 112.7 / 109.5 | 70.4 / 86.1 / 71.7 / 77.0 | 94.5 / 89.8 / 107.2 / 253.0（跳转 max 1392.8） | 231.2 MiB | 205.8 MiB | 34.0 MiB / 1 |
| 30M low | 2795 / 735 / 1636 / 1107 | 685 / 527 / 526 / 563 | 751 / 596 / 836 / 751（滚屏 max 1094） | 1386.8 MiB | 1166.1 MiB | 136.0 MiB / 1 |
| 100k high | 22.3 / 16.5 / 21.2 / 30.4 | 40.1 / 34.0 / 44.7 / 23.6 | 32.5 / 21.7 / 31.3 / 17.3 | 4.8 MiB | 4.1 MiB | 0.53 MiB / 1 |
| 1M high | 78.5 / 37.1 / 50.4 / 39.4 | 46.7 / 44.5 / 46.8 / 65.2 | 62.8 / 54.6 / 52.0 / 53.1 | 46.4 MiB | 38.7 MiB | 4.25 MiB / 1 |
| 5M high | 723.8 / 293.4 / 235.0 / 227.8 | 228.6 / 332.1 / 246.9 / 157.0 | 106.8 / 109.9 / 198.4 / 200.1 | 231.2 MiB | 205.8 MiB | 34.0 MiB / 1 |
| 30M high | 4612 / 904 / 2367 / 1449 | 1057 / 776 / 607 / 666 | 1580 / 1189 / 656 / 778 | 1386.8 MiB | 1166.1 MiB | 136.0 MiB / 1 |
| 100k exact | 10.8 / 1.2 / 3.0 / 1.3 | 15.7 / 10.9 / 11.3 / 7.9 | 10.7 / 0.54 / 8.3 / 8.7 | 4.8 MiB | 4.1 MiB | 0.53 MiB / 1 |
| 1M exact | 28.9 / 1.5 / 31.9 / 47.1 | 363.7 / 59.9 / 58.7 / 55.6 | **9.5 / 5.5 / 9.5 / 8.5** | 46.4 MiB | 38.7 MiB | 4.25 MiB / 1 |
| 5M exact | 54.6 / 0.63 / 73.0 / 98.8 | 1225 / 114.7 / 125.2 / 144.4 | **24.2 / 6.2 / 17.2 / 15.3** | 231.2 MiB | 205.8 MiB | 34.0 MiB / 1 |
| 30M exact | 764 / 11.9 / 866 / 566 | 6504 / 624.6 / 698.3 / 660.8 | **1373.9 / 46.1 / 118.2 / 61.6** | 1386.8 MiB | 1166.1 MiB | 136.0 MiB / 1 |

说明与边界：
- D 的主要收益是显存与同几何重音压紧；low/high 下帧时间与全曲 GPU 接近、部分场景 first/滚屏更慢（例如 30M low D first 751 vs 685，5M low D 跳转单次 253/1392 max）。这是单进程样本，不声称可靠 P99；5M low jump max 应视为离群/系统噪声，主线程仅 19.4ms。
- exact 下 D+压紧跳过同几何重复实例，1M/5M/30M 的首次/静止/滚屏/跳转显著优于未压紧 GPU-full，仍保留原始数据与命中身份。
- 工作区按当前候选 chunk 的 2 的幂扩容；单次观察到峰值 136 MiB（30M low/high），相对全曲全驻留工作区省约 221 MiB（30M 合成）、Ouranos 约 99 MiB、start 约 746 MiB（与各自实测工作区估算对照）。
- 超单键/工作区设备上限的分片/批处理仍未实现（单元测试覆盖 3 槽在途回收与 D 全场景 0px，未覆盖超过 `max_storage_buffer_binding_size` 的单键设备）。8B 无损压缩未实现，以上数据不含其估算收益。

### D 正确性回归

- `local_workspace_d_matches_full_and_handles_inflight`：原始层/摘要层、多 chunk、选中轨道 `{0,3}`/`{1,2}`、隐藏成员、显隐、零候选跳转与全驻留逐像素 0px；无 poll 连续提交 3 个在途槽位后第 4 帧等待回收并保持像素 0px。
- `local_workspace_compaction_cross_chunk_and_selection_counts`：跨 256-note 分组、跨轨、多重同音、选中分区计数，560 个重音压紧为每组 1 个，选中轨道置顶分组正确。

## 三、五档 LOD、七曲 LOD 与切轨

选定档位 `SUMMARY_BLOCK_TICKS = [4096, 1024, 256, 64, 16]`。阶段 2 实测：start.mid 八档摘要构建 2267ms → 五档 1342ms；四档（删 4096）使多首全曲适配退化到 1024，start fit 差 1,267,713px、过绘 3.74×、draw 1426 entries，故保留 4096。全部保留档在首次可交互前构建完成，切档不现场构建。

命令：

```bash
YIN_ARCH_D=1 YIN_ARCH_MIDI=<midi> YIN_ARCH_LABEL=<name> \
  cargo test -p yinhe-egui --release -- --ignored \
  --exact piano_view::gpu_upload::architecture_bench::architecture_lod_bench --nocapture
```

七曲全部：五档全部命中，跨全档+进入原始层 `levels_seen=0b00011111`，最大像素差 **0px**。

| 曲目 | 音符数 | 轨数 | tick_len | 解析 | 冷启动（基准旧全量路径） | GPU 跨档总 P50/max | 其中主线程 P50/max | D 常驻（含工作区） | D 工作区峰值 | 切轨首帧/最终 diff | 切轨 max_frame |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| start.mid | 164,203,965 | 799 | 3,093,150 | 9303ms | 2971.6ms | 4.2 / 21.2ms | 1.4 / 7.1ms | 2244.2 MiB | 17.00 MiB | 0 / 0px | 2080.1ms |
| ReptilianDarkRitual | 40,000,000 | 132 | 510,720 | 3436ms | 483.8ms | 14.5 / 26.9ms | 1.9 / 11.1ms | 516.8 MiB | 17.00 MiB | 0 / 0px | 586.4ms |
| Ouranos | 24,337,991 | 136 | 1,360,080 | 1724ms | 309.0ms | 4.4 / 28.4ms | 1.3 / 4.5ms | 373.8 MiB | 17.00 MiB | 0 / 0px | 507.9ms |
| 5K 5,555,555 | 5,555,555 | 74 | 1,282,560 | 499ms | 135.2ms | 6.1 / 29.3ms | 1.1 / 1.9ms | 121.8 MiB | 4.25 MiB | 0 / 0px | 132.7ms |
| Night Voyager | 18,906,416 | 130 | 1,743,360 | 1995ms | 273.5ms | 4.9 / 14.4ms | 1.4 / 2.6ms | 294.8 MiB | 4.25 MiB | 0 / 0px | 291.8ms |
| 恭喜发财10c黑乐谱叠加 | 20,542,367 | 17 | 2,510,357 | 1826ms | 336.2ms | 6.1 / 14.9ms | 1.3 / 1.9ms | 406.8 MiB | 0.56 MiB | 0 / 0px | 486.9ms |
| tau2.5.9 | 6,283,185 | 61 | 952,260 | 545ms | 168.7ms | 5.9 / 15.2ms | 1.7 / 2.5ms | 110.9 MiB | 8.50 MiB | 0 / 0px | 114.0ms |

切轨/恢复第一帧即 0px，无旧摘要帧；但同步重算全部摘要仍有主线程阻塞：上传/重算累计 start ~2.02s、Ouranos ~0.48s、Reptilian ~0.57s（七曲区间 0.09~2.02s，受系统负载波动）。这是本轮已知未优化项，不能把首帧正确写成无阻塞。

注：上表冷启动来自 `architecture_lod_bench` 的基准 `GpuPath::init_timed_source`（仍使用整曲临时数组构建，仅用于跨轮历史对照）。生产桌面路径的流式加载实测见下节，两者不是同一加载实现。

## 四、流式加载（生产路径）

命令：

```bash
YIN_LOAD_MIDI=<midi> cargo test -p yinhe-egui --release -- --ignored \
  --exact piano_view::gpu_upload::architecture_bench::streaming_load_bench --nocapture
```

| 曲目 | 音符数 | 加载墙钟 | 构建临时总量 | 在途已构建临时峰值 | GPU 写入 | flush 次数 | GPU 常驻增量 | 五档就绪 |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| start.mid | 164,203,965 | **1195.3ms** | 2203.2 MiB | 206.9 MiB | 2203.2 MiB（note 1879.2/128 + summary 324.0/640） | 31 | +2203.2 MiB | 5/5 |
| Ouranos | 24,337,991 | **189.3ms** | 332.6 MiB | 35.6 MiB | 332.6 MiB（note 278.5/128 + summary 54.0/640） | 6 | +332.8 MiB | 5/5 |

进程级 `/usr/bin/time -l` 最大 RSS：Ouranos 787.5 MB；start 4.17 GB（含 8 秒 MIDI 解析后的完整工程模型、测试框架与基准；不是纯上传临时峰值）。对比同机基准旧整曲构建：start 冷启动约 2.47~2.97s、Ouranos 约 0.31s；生产流式路径不再先构造整曲 1.88 GiB `Vec<NoteInstance>`。

取消/切文档/关闭：`streaming_upload_cancel_and_partial_release` 验证取消上传后不更新修订、`cull_ready=false`，上传部分 key+摘要后半途清理并切新文档只显示新内容（像素与全新参考 0px）。

## 五、编辑增量维护

实现要点：
- Document 的 `push_undo` 与 `undo/redo` 收集实际应用的 `NoteDelta` 到 `ProjectData.pending_gpu_note_deltas`；GPU 上传按音符 id 合并连续修改/插入后删除，按旧/新 key 归并净变化。
- 原始层：按 GPU 排序全序计算旧/新下标；下标不变（如等长力度/不改排序的 gate）直接 `queue.write_buffer` 写变化实例（单音符 12B），排序重排或数量变化时分配新 buffer，用 `copy_buffer_to_buffer` 保留未变段并写新段，不 CPU 重传整键。
- 摘要层：新旧所属块生成脏块并合并相邻区间；分别从当前模型（跳过新 id + 补旧音符）重算旧状态与当前状态完整块摘要；段数不变直接写受影响段，段数变化重建该 key 摘要 buffer。每档独立重算，不用下级赢家推导上级票数；每 key/档维护非空块位图定位段下标。
- 增量失败、显隐变化、切轨或缺失日志回退按 key / 全量流式上传；CPU 路径清空未消费日志。无变化编辑不产生日志、不推进 revision、不写 GPU。
- 预览沿用独立 ghost 层 + hidden_notes：移动隐藏原音符，复制保留原音符。

回归：
- wgpu `randomized_incremental_edits_match_full_buffers_both_modes`：50 步随机插入/删除/移动/改力度/改终点/改轨/跨 key+批量混合，全驻留与 D 局部两种模式下原始 buffer 与五档摘要 GPU 字节均与全新全量上传逐字节一致。
- egui `incremental_edits_match_full_upload_and_touch_only_changed_data`：多档视图 0px；单音符力度仅 12B、0 次 GPU 搬移；移动/插入/删除/跨 key 长音/多段 patch/同帧合并日志均逐像素一致。
- egui `document_edit_and_undo_redo_flow_matches_full_upload`：Document 添加/删除/改 gate/撤销/重做/无变化编辑；日志被消费、无变化 0 写入、旁观 key 保留；像素 0px。
- egui `piano_view::drag::tests` 38 passed（含 Alt 复制保留原件、移动隐藏原件、旁观音符、单步撤销/预览）。

### 基准（LOD 开，单次 release 样本）

`architecture_edit_bench`（`YIN_EDIT_LOD=1`，`GpuPath` 为全驻留路径；桌面已切 D，D 的编辑路径在原层/摘要层一致性由上面的随机逐字节测试与真实编辑基准验证）：

| 场景 | 操作 | CPU 主线程 | GPU 主线程（含增量） | 实际 CPU 写（note） | 摘要写 | GPU copy | 像素差 |
|---|---|---:|---:|---:|---:|---:|---:|
| 1M low | 力度 | 0.56ms | 0.58ms | 12B（单步） | 0~少量 | 0 | 0 |
| 1M low | 移动/改 gate | 0.76~0.77ms | 0.58~0.74ms | 12B 级 | 小 | 0.268 MiB / 3 次（整 key） | 0 |
| 1M low | 插入/删除 | 0.70~0.74ms | 0.59~0.74ms | 0~12B | 小 | 0.268 MiB / 2~3 次 | 0 |
| 1M exact | 力度（同几何重排） | 0.63ms | 1.43ms | 0~小 | 小 | 0.268 MiB / 3 次 | 0 |
| 5M low | 力度 | 1.16ms | 0.56ms | 12B 级 | 小 | 0 | 0 |
| 5M low | 移动/插入/删除 | 1.16~1.62ms | 0.59~0.77ms | 12B 级 | 小 | 1.341 MiB / 2~3 次 | 0 |
| 5M exact | 力度/移动/插入/删除 | 2.0~6.5ms | 4.75~10.15ms（等待另计） | 0~小 | 小 | 1.341 MiB / 2~3 次 | 0 |

真实 MIDI `real_midi_edit_bench`（D+LOD，与 CPU 路径逐像素对照）：

| 曲目 | 目标 key 音符数 | 视图 | GPU 主线程 | 摘要写 | GPU copy | CPU 路径 | 像素差/档就绪 |
|---|---:|---|---:|---:|---:|---:|---|
| Ouranos | key62 319,003 | raw（力度/改 gate/移动/插入/删除） | 3.1~10.4ms | 0~小 | 3.74 MiB / 2~3 次 | 21~174ms | 0px / 5 档 |
| Ouranos | 同上 | summary ppu=0.002 | 1.3~1.8ms | 0~0.1 KiB | 0~4.20 MiB（raw key 数量变化） | 4.7~35ms | 0px / 5 档 |
| start.mid | key65 3,703,939 | raw | 4.7~13.9ms | 0~小 | 43.4 MiB / 2~3 次 | 21~662ms | 0px / 5 档 |
| start.mid | 同上 | summary ppu=0.002 | 1.8~2.5ms | 0~小 | 0~43.4 MiB（raw key 数量变化） | 45~259ms | 0px / 5 档 |

边界：批量编辑很大时排序/扫描成本仍随受影响音符数增长；数量变化会分配新原始 buffer 并拷贝整 key（start 最大 key 约 43.4 MiB GPU copy），这是已验证的“GPU 搬移成本”上界；未实现同 key 仅尾部搬移的局部优化。跨屏滚动时的 GPU copy 分配会进入当帧主线程，基准中主线程约 1~14ms。

## 六、布局/模式矩阵

`layout_matrix_gpu_d_matches_cpu`（非 ignored，随 `cargo test -p yinhe-egui gpu_upload` 运行），同一小模型下对比 CPU 参考层与 D 局部工作区路径：

| 场景 | 像素差 | 说明 |
|---|---:|---|
| 88 键 Chromatic 横向 | 0px | 88 键起始偏移；非黑像素 7520 |
| 128 键分数缩放摘要 | 0px | ppu=0.073 命中 16 tick 摘要 |
| 256 键扩展音域 | 0px | key 150/200/255 可见且按键数布局绘制 |
| 128 键 C 大调 Scale | 0px | 调外键隐藏、调内键正常 |
| 128 键纵向瀑布流 | 0px | `main_size`/viewport 设置后的时间轴反向与音高轴 |
| 88 键纵向 + 选框高亮 | 0px | 选区 uniform 与隐藏键掩码 |

未在 headless 自动验证：音名标签图集（依赖 egui 字体栈，代码路径未改，需真实桌面 OCR/目视验收）、真实 egui 交互循环与音频欠载（未运行音频设备/无法采集误差，标未测）、Windows 独显/移动端未测。

## 七、验证汇总

- `cargo fmt --all --check`：通过。
- `cargo clippy -p yinhe-wgpu -p yinhe-egui -p yinhe-editor-core -p yinhe-types --tests`：通过，0 项目警告；**既有警告仍在**：`yinhe-egui` 的 `tracy-client = "0.19.1"` 报 `unused_dependencies`，未屏蔽、未改动无关文件。
- `cargo test -p yinhe-wgpu --lib`：118 passed / 10 ignored。
- `cargo test -p yinhe-egui gpu_upload`：13 passed / 10 ignored（含 ignored 基准不运行）。
- `cargo test -p yinhe-egui piano_view::drag::tests`：38 passed / 1 ignored。
- `cargo test -p yinhe-editor-core`：529 passed / 1 ignored。
- `cargo test -p yinhe-types`：173 passed。
- `cargo check -p yinhe-mobile-core -p yinhe-tests -p yinhe-flutter`：通过。
- 所有基准均单进程 <120s；5M/30M 等 release 基准在各自超时内完成。首轮 5M edit 因 release 重建耗时被 115s 超时中断，构建完成后重跑 1.5~3.8s 通过（非测试逻辑失败）。
- `cargo xtask app`：通过，生成 `target/release/bundle/osx/Yinhe.app`。

## 八、失败/未通过项、未测项与建议

### 已知代价与未优化项
1. **切轨/恢复同步重算摘要仍阻塞主线程**：七曲 0.09~2.02 秒（start 2.0s、Reptilian 0.57s、Ouranos 0.48s），虽第一帧即正确且无旧摘要，但属于同步阻塞；本轮按阶段 1 要求先保证正确性并实测，未做异步/增量显隐贡献结构。
2. D 在 low/high 高候选滚动帧时间并不全面优于全曲 GPU（30M low D 滚屏 836ms vs 526ms，单样本含噪声），收益主要是显存与 exact 压紧；不宣称帧时间全面胜出。
3. 增量编辑数量变化会拷贝整 key（start 最大 key 43.4MB GPU copy），尚未做局部尾部搬移/临时缓冲复用；超大 key 的跨屏分配仍可能引起主线程尖峰。
4. 单键超过 GPU storage binding 上限的分片、8B 压缩、异步流式加载（跨帧分批）均未实现；当前流式加载在单次上传调用内按 key 分批并限制 staging/临时峰值，取消需外部标志或切文档清理。

### 未测/受阻
- Windows 独显、Android/iOS、真实设备高温/低内存：未测（本机仅 macOS M5）。
- 真实桌面 egui 窗口循环、音名标签、调式实际交互、音频欠载/听感：未做自动化，标未测；需要人工打开 `Yinhe.app` 验证。
- 可靠 P99 延迟：样本量不足，只报告单样本 P50/max/墙钟。

### 结论与保留建议
- 五档 LOD `[4096, 1024, 256, 64, 16]` 保留；不再加入更粗档位；保留档全部预构建。
- D 局部工作区 + 同几何重音压紧已通过正确性与显存/exact 性能验收，作为桌面 PR 默认路径。
- **不删除** CPU 窗口/旧全驻留 GPU 路径：CPU 路径在 exact 低显存和编辑像素参考仍有价值，全驻留路径作为 D 对照后端保留；未经用户决定不淘汰任一后端。移动端未改，保持现状。
- 下一步最值得做：消除切轨摘要同步重算阻塞（贡献结构或增量重算）、变长编辑局部尾部 GPU 搬移、真实设备/音频与 Windows 独显验收。
