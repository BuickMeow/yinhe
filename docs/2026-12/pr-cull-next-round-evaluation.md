# PR 下一轮优化评估：压紧按需、多档摘要单遍与剩余候选

2026-12-20。承接[最终评估](pr-cull-final-evaluation.md)。本轮目标是对上一轮列出的后续优化做原型/基准评估，只接入有正确性回归与实测收益的改动。

> 复测环境说明：本轮复测期间机器上有其他会话的 Python extract 进程持续占用大量 CPU，load average 约 50~85（同一机器此前低负载时 Ouranos 解析 1.7s、start 9.3s；复测时 3.3s、23.6s）。因此本轮跨进程绝对墙钟不能和上一轮低负载数字直接相减；采用的证据是**同一进程内旧/新构建器对照**、**同一轮运行中 D 与 GPU-full 对照**，以及主机负载同比例上升下的趋势。D/LOD 基准的正确性（像素/字节/状态）不受影响。

## 一、已实施的优化

### 1. 压紧扫描按 key 按需开启，摘要层恒定不压紧

问题：D 的同几何重音压紧此前对所有 key、所有摘要层都跑 prepass + `main_compact`。但：
- 摘要段起点随块严格递增，同 key 摘要实例不可能存在相同起点与终点的完全同几何重音；摘要层压紧是纯开销。
- 低/高重叠合成与大部分真实 key 没有完全同几何重音，prepass 扫描同样无用；exact 才需要。

改动：
- 原始 key 上传时检查排序后相邻实例是否存在相同 `(start_tick, end_tick)`，按 key 记录 `compact_key`；仅该标记为真的 key 走 prepass + `main_compact`，其余走标准 cull 管线。增量编辑后对该 key 保守置真（结果仍正确，只影响该 key 的后续帧）。
- 摘要层恒定走标准 cull 管线，不跑 prepass；工作区 args 每 chunk 40B，而原始压缩 key 仍 60B/chunk。
- 工作区布局按 key 记录 `args_per_chunk`，bind group 按实际区间绑定。

同轮 5M 合成实测（LOD 关，D 局部工作区 vs GPU-full，均 0px；本轮主机高负载）：

| 场景 | GPU-full first/still/scroll/jump（total，main） | GPU-D first/still/scroll/jump（total，main） | D 工作区峰值 |
|---|---|---|---:|
| 5M low | 91.2 / 68.6 / 91.3 / 100.0 ms（main 12.1 / 5.8 / 5.9 / 3.8） | 107.5 / 79.7 / 90.8 / 96.2 ms（main 5.7 / 4.5 / 5.9 / 5.5） | 33.0 MiB（旧 34.0） |
| 5M high | 133.9 / 73.1 / 90.1 / 106.3 ms（main 13.1 / 4.6 / 6.0 / 5.8） | 127.2 / 92.3 / 102.2 / 104.0 ms（main 7.2 / 4.8 / 6.0 / 5.5） | 33.0 MiB（旧 34.0） |
| 5M exact | 749.3 / 127.1 / 123.3 / 101.6 ms（main 25.3 / 4.9 / 6.0 / 5.5） | **30.3 / 7.7 / 13.6 / 11.4 ms**（main 4.5 / 5.9 / 5.7 / 5.2） | 34.0 MiB |

评估：
- low/high 下 D 的滚屏/跳转 total 与主线程已基本对齐 GPU-full；exact 下 D 仍以压紧保持数量级优势（首次 30.3 vs 749.3ms，静止 7.7 vs 127.1ms），证明按需开关没有误关需要压紧的 key。
- D 低/高重叠不再支付两倍 compute pass；摘要层省掉 prepass 与 1/3 args 工作区。
- 剩余小的 D vs full 差异主要来自局部工作区绑定/每帧创建 BindGroup（见第三节）。

### 2. 单遍构建全部保留档摘要 + 显隐变化流式重建

问题：`build_summaries_from_source` 对每个保留档分别扫描全曲音符 5 次；切轨显隐重算在 CPU 全量构建五档后再整批上传，主线程阻塞 0.5~2 秒。

改动：
- 新增 `build_key_summaries_from_source`：单 key 单次遍历音符，一次完成可见轨/隐藏过滤并同时聚合全部 5 档；输出与逐档 `build_key_summary_from_source` 逐项一致（新增单元测试对照）。
- 流式全量上传每 key 只调用一次该函数，不再 5 次扫描。
- 显隐变化重建改为按 key 流式构建五档 → 有界通道 → 主线程逐 key 逐档上传替换（同样 64MiB 提交等待限制 staging）；不再先构造整曲五档数组再上传。

同进程构建器对照（`summary_build_bench`，排除上传/GPU）：

| 曲目 | 旧逐档构建 | 新单遍 | 加速 | 摘要段数 |
|---|---:|---:|---:|---:|
| Ouranos | 93.6ms | 60.9ms | **1.54×** | 4,721,961（一致） |
| start.mid | 1481.2ms | 1036.5ms | **1.43×** | 28,313,918（一致） |

切轨显隐端到端（D+LOD，本轮高负载，首帧/最终均 0px）：

| 曲目 | 切轨帧墙钟（上传+重建+绘制） | 恢复帧 | 五档/像素 |
|---|---:|---:|---|
| Ouranos | 337.7ms（upload_sum 320.6ms） | 265.6ms | 5 档就绪 / 0px |
| start.mid | 1357.9ms（upload_sum 1344.3ms） | 1636.4ms | 5 档就绪 / 0px |

对比上一轮低负载记录的 Ouranos 515ms/start 2082ms，方向下降，但主机负载明显更高，不能作为公平加速比；可确认的是首帧仍正确、没有旧摘要帧，且 CPU 单遍构建器本身稳定快 1.4~1.5×、显隐重建不再有整曲摘要数组的第二份峰值。

同轮流式全量加载基准（受负载影响绝对值偏高，数据仅记录）：

| 曲目 | 加载墙钟 | 在途临时峰值 | 写入 | flush | GPU 常驻/五档 |
|---|---:|---:|---:|---:|---|
| Ouranos | 430.4ms（此前低负载 189.3ms） | 38.7 MiB | 332.6 MiB | 6 | +332.8 MiB / 5 |
| start.mid | 4849.3ms（此前低负载 1195.3ms） | 248.8 MiB | 2203.2 MiB | 31 | +2203.2 MiB / 5 |

## 二、正确性回归

- `cargo test -p yinhe-wgpu --lib`：120 passed / 11 ignored；新增 `compact_key_flag_tracks_duplicate_geometry`（无重音 key 标记为 false、重复几何 true、原始/摘要 args_per_chunk 60/40）与 `summary_multilevel_matches_per_level_from_source`。
- `cargo test -p yinhe-egui gpu_upload`：13 passed / 11 ignored；D 与全驻留逐像素 0px、布局矩阵 0px、增量编辑全 0px、切轨首帧测试通过。
- 7 曲 LOD 基准（Ouranos/start 本轮复测）：五档全部命中、跨档与切轨首帧/最终均 0px。

## 三、剩余候选的评估结论

### 1. 每帧逐 key 创建局部工作区 BindGroup —— **值得做，下一轮首选**
- 当前 D dispatch 每帧为每个可见 key 调 `create_bind_group`（绑定该 key 的 all_instances、工作区 visible/args 切片、uniform、mask 等）。
- 微基准（`workspace_bind_group_bench`，本机）：6400 次 = 92.60ms，**14.47µs/group**；128 个可见 key 一帧约 **1.85ms**。这解释了 D 与 GPU-full 主线程在低/高重叠下剩余的 1~2ms 差距。
- 评估方案：把可见/args 改为 bind_group_layout 的动态偏移绑定（all_instances 仍 per-key，但 bind group 可按 key×工作区槽位缓存并在槽位 buffer 重建时失效），把每帧创建降为首次/失效后创建；预计可回收约 1~2ms/帧主线程。
- 本轮未实施原因：需改 compute pipeline 的 bind group layout 并兼容全驻留/摘要/测试绑定，属于跨路径布局改动；应先完成设计评审再改。

### 2. 变长编辑局部尾部 GPU 搬移 —— **低收益，暂不做**
- 现状：数量变化时分配新 raw buffer 并用 copy_buffer_to_buffer 复制整个 key 未变段；start 最大 key（3.70M 音符）一次约 43.4 MiB GPU copy，主线程仍为 4.7~13.9ms，像素 0px。
- 局部尾部搬移需要临时 buffer 或额外拷贝（同 buffer 不能自拷贝），插入靠前时临时尾部接近整 key，且增加峰值显存；CPU 写已经是 12B 级，主要耗时来自下标定位/摘要重算而非 copy。当前风险收益比不划算，保留整 key GPU copy 作为确定性上界。

### 3. 显隐重算进一步 GPU 化 —— **正确性难，继续观察**
- 单遍 CPU + 流式上传已把构建器降 1.5×、去掉整曲摘要双份峰值，但仍是同步阻塞（start ~1.3s）。
- GPU 重算需按块统计各轨票数做主导轨选择，任意轨数下直方图与段压缩（只输出非空块）复杂度高，且需保持整块票数/平票/隐藏语义；本轮未冒险实现。更现实的中期途径是 GPU 分块聚合 + 固定槽摘要再重排，需单独立项。

### 4. 8B 压缩 —— **继续延后**
- D 局部工作区已省 16%~25% 总显存；在单键自定义布局稳定前引入 8B 解码会同时影响 cull shader、编辑搬运、摘要语义和加载。按原计划在 D/增量维护稳定后再独立评估。

## 四、建议顺序

1. 先解决剩余显隐摘要同步阻塞（GPU/分块/贡献结构的可行性原型）；
2. 做局部工作区 BindGroup 缓存/动态偏移，回收 1~2ms/帧；
3. 变长编辑若真实编辑主线程尖峰不可接受，再做尾部局部搬移；否则保持整 key copy；
4. 最后评估 8B 压缩与超单键分片。
