# 音符块内列式压缩与流式暂存技术复盘

日期：2026-12-19
状态：已实测并回滚；实现提交保留在 Git 历史中，可按本文复取。

## 0. 一句话结论

我们把模型层的 `Note` 从每音符 16B AoS（Array of Structures）改成 65536 音符块内的无损列式编码，并让 `NoteLoader` 用同样的块格式做加载期压缩暂存。`start.mid`（164,203,965 音符）上：

- 模型常驻堆从 **2514.9 MiB 降到 1264.3 MiB**（8.07 B/音符，-49.7%）；
- 加载峰值额外堆从 **2800.7 MiB 降到 1284.9 MiB**（-54.1%）；
- 进程最大 RSS 从 5.09 GiB 降到 3.68 GiB，macOS peak footprint 从 3.95 GiB 降到 1.95 GiB；
- 代价是全音符遍历约慢 19 倍（0.049s -> 0.94s）、单音符移动/左拉伸约慢 7~10 倍、解析加载 +2s、离线音频渲染 CPU +4~6%。

这是典型的“CPU 换内存”结构改造：功能正确、内存收益非常确定，但速度代价在速度优先的产品取舍下不划算，因此本轮最终**回滚了三个压缩提交**，保留此前四项低风险加载优化。本文保留完整设计、实测数据和复取注意事项，供未来内存优先场景直接取用。

## 1. 实现提交与回滚范围

成功落地并实测过的三个提交：

| 提交 | 内容 |
|---|---|
| `a58b6bdf` | `perf(PR): 音符块改用列式压缩存储` |
| `9f1cb3f9` | `perf(PR): 力度与长度列按块内分布自适应压缩` |
| `cc4de27c` | `perf(MIDI): NoteLoader 流式压缩暂存降低加载峰值` |

回滚时保留的低风险提交（不属于内存压缩，速度不损甚至更好）：

| 提交 | 内容 |
|---|---|
| `7b400996` | 音符配对栈改按全局通道懒分配 |
| `0621436d` | 解析暂存音符改用 12B ParsedNote |
| `f1cd56af` | 解析期预置 Master 轨使用最终轨号 |
| `27f3c2d2` | 加载完成模型跳过重复全量重建 |

回滚提交的标题为 `revert(PR): 回滚内存列式压缩与流式暂存`。

## 2. 背景

- `start.mid`：1.31 GB，826 原始轨 / 798 含 MIDI 消息轨，328,628,517 事件，164,203,965 音符。
- 模型按音高 256 个桶存储，桶内按 `start_tick` 有序，每 65536 音符切一块（`BUCKET_CHUNK_CAP`）。
- 原存储：每块 `Arc<Vec<Note>>`，`Note` 16B：
  - `id: u32`
  - `start_tick: u32`
  - `end_tick: u32`
  - `velocity: u8`
  - `track: u16`
  - 1B padding。
- 原加载：`NoteLoader` 按 key 用 `Vec<Note>` 原始暂存所有音符，到 `finish` 逐 key 排序再切块，因此峰值约为 16B × N 的原始暂存 + 最终模型。

只靠字段裁剪无法省内存：去掉 `velocity` 后有效字段 14B，按 4B 对齐仍然占 16B；必须改块内布局才能拿到收益。且 99.876% 力度为 1 / 99.870% gate≤255 只针对 `start.mid`，所以实现里不能写死“力度=1/短音符”，必须按块实际分布自适应。

## 3. 最终结构

### 3.1 `NoteChunk`（`crates/yinhe-types/src/note_chunk.rs`）

每个 65536 块从 `Arc<Vec<Note>>` 改成 `Arc<NoteChunk>`，内部按列保存：

- `ids: Vec<u32>`：完整保留 ID，不删不压；
- `starts: PackedU32`：块内最小 start 作 base，其余存差值；位宽 = `bits_needed(max_start - min_start)`，`base + raw` 还原；位流存 `Vec<u64>`（小端 bit 流）；
- `gates: GateColumn`：不存 end，存 `end.wrapping_sub(start)`（**必须 wrapping**，见第 7 节）；模式见下；
- `tracks: TrackColumn`：块内轨道字典 `Vec<u16>` + 定宽位打包索引；
- `velocities: VelocityColumn`：按块实际力度分布选模式。

`NoteChunk::get(i)` 按 index 解码一次得到 owned `Note`，**不分配内存、不展开整块**；只有 `from_notes`（重建/切块）和结构修改才整块操作。

#### `PackedU32` 位流

```text
base: u32, width: u8, len: usize, words: Vec<u64>
```

- 读/写单个值 O(1)（最多跨两个 u64 word）；
- `ensure_width` 扩宽保留已有值；
- `insert_raw` / `remove` 在 word 级按最多 32 bit 块搬移，避免逐 bit 处理；
- 位流尾部始终清零，通过 `zero_tail` 保证 Debug/比较稳定；
- 32 位值全宽、`width=0` 常量块都支持，随机 oracle 覆盖 0..=32 全部位宽。

#### `TrackColumn`

块内构建时用直接 LUT（按最大 track 号）收集去重字典，再按字典索引位宽打包；轨道号本身保留完整 `u16`。编辑新增轨道时追加字典并扩宽索引。

#### `VelocityColumn` 四种模式

```rust
enum VelocityColumn {
    Uniform(u8),                       // 整块同值
    Sparse { base, exceptions, pages },// 主值 + 例外
    Palette { dict, data },            // 块内力度字典 + 打包索引
    Dense(Vec<u8>),                    // 逐音符 u8
}
```

- `Sparse`：例外存 `(index << 8) | value` 打包为 `u32`，按 index 排序；`pages` 是每 256 音符页的例外下标目录，使 `get(index)` O(1) 而不是逐音符二分；
- `Palette`：去重力度 `Vec<u8>` + 定宽位打包索引；
- 从音符建块时按**实际编码字节数**选最小模式，无业务阈值：
  - Uniform = 1
  - Sparse = `1 + exceptions*4 + (page_count(len)+1)*4`
  - Palette = `dict_len + bits_needed(dict_len-1)*len/8`
  - Dense = `len`
- 这样 `start.mid` 的“绝大多数 1 + 少量例外”走 Sparse（力度列仅约 1MiB），而“2~3 种低力度”/style 型分布走 Palette（1~2 bit/音符）；256 种全散力度回退 Dense。

#### `GateColumn` 三种模式

```rust
enum GateColumn {
    Fixed(PackedU32),
    Except {
        base_width: u8,      // 8 或 16
        data: PackedU32,     // 低 base_width 位基础值
        exceptions: Vec<u64>,// (index << 32) | gate，按 index 升序
        pages: Vec<u32>,     // 每 256 音符页的例外下标目录
    },
}
```

- 超短音为主（≤255）时 `Except8`；中短音为主（256~65535）且超长极少时 `Except16`；大量中长音时自动落回 `Fixed`；
- 建块时同样按实际字节数比较 `Fixed` / `Except8` / `Except16`，没有固定阈值；
- 例外表使用完整 `u32` gate，不截断、不丢精度；
- 编辑时维护例外表排序、索引平移、页目录重建；当例外编码大于 `Fixed` 时自动 `materialize_fixed` 转固定列；转回短值时减少例外，清空后回 `Fixed`。

#### 编辑路径

`NoteBucket` 继续使用 `Arc<NoteChunk>` COW，编辑只复制触达块：

- `insert_sorted` / `remove_at` / `update_at`：按列插入/删除/改值；`update_at` 修改 end/velocity 只改对应列；修改 start 时移除后重插到目标位置；
- `update_matching`、`update_at` 的块级元数据 `starts/max_ends` 语义保持；
- `retain` / `retain_mut` / `drain_range` / `drain_range_filtered` / `insert_batch_sorted` / `sort` 兼容原语义；
- 全量可变改值从原 `iter_mut() -> &mut Note` 改为 `for_each_mut(|&mut Note|)`（逐块解码为临时 Vec 后重编码并重建列元数据）。

### 3.2 读取 API 迁移

列式存储无法稳定返回 `&Note`，因此读取 API 改为按值 `Note`：

- `NoteBucket::first/last/get/peek/iter/range/range_including_long` 返回 owned `Note`；
- `NoteRangeIter<'a>` 的 `Item = Note`；
- 删除 `Index<usize> for NoteBucket`（测试/示例中的 `bucket[i]` -> `.get(i).unwrap()`）；
- `NoteSource::key_notes_in_range` 返回值改为 owned `Note` 迭代器；
- `chunks_in_range` 返回内部块引用不再可用，改为 `range_including_long_inclusive`（CPU cull 边界语义保持）；
- `Note` 新增 `PartialEq, Eq`（测试/对拍用）；
- 调用点适配涉及：`yinhe-core`、`yinhe-midi`、`yinhe-yin`、`yinhe-audio`、`yinhe-wgpu`、`yinhe-editor-core`、`yinhe-cli`、`yinhe-egui`、`yinhe-mobile-core`、`yinhe-flutter`、`yinhe-tests`。

`.yin` 磁盘格式、版本（VERSION=11，MIN_READABLE=10）与五列 zstd 编码**完全未改**；改动只在内存表示。保存/加载通过 `bucket.iter()` / `NoteLoader` 边界转换。

### 3.3 `NoteStaging` 流式压缩暂存（`cc4de27c`）

原 `NoteLoader` 的 `key_notes: [Vec<Note>; 256]` 是加载峰值的主因。改成：

```rust
pub struct NoteStaging {
    chunks: Vec<NoteChunk>, // 每 8192 输入音符压一块
    pending: Vec<Note>,     // 尾部未满 8192 的原始音符
    len: usize,
}
```

- 常量 `STAGING_CHUNK = 8192`；
- `NoteLoader::feed` push 到 staging，满 8192 就 `NoteChunk::from_notes` 压缩，清空 pending（保留容量，每 key 最多 8192×16B，全 key 最坏约 32 MiB）；
- `into_vec` 按压缩块顺序解码再拼 pending，恢复原始输入顺序；
- `NoteLoader::finish_with_progress` 逐 key 取 staging -> `into_vec` -> `sort_unstable_by_key(start_tick)` -> `NoteBucket::from_sorted`，进度回调与 `next_note_id`/统计/Clip ID 语义不变；
- `per_key_count` 只用于预留 `chunks` Vec 容量，不再精确预分配原始 `Vec<Note>`；
- 8192 / 32768 / 65536 都实测过：8192 峰值最低（本稿数据），增大暂存块对解析耗时改善不明显。

## 4. 实测数据

环境：Apple M5（10 核）、32 GB、release 构建；样本 `start.mid`（164,203,965 音符，799 轨）。所有数据是同一台机器本次会话的实测或明确标注估值的离线 encoding 统计。

### 4.1 内存与加载演进

| 版本 | 模型常驻堆 | 平均 | 加载峰值额外堆 | 预热解析 |
|---|---:|---:|---:|---:|
| 未压缩基线 `27f3c2d2` | 2514.9 MiB | 16.06 B/音符 | 2800.7 MiB | 8.01–8.67 s |
| 首版列式 `a58b6bdf` | 1462.5 MiB | 9.34 B/音符 | 2800.7 MiB | 8.50 s |
| 力度/gate 自适应 `9f1cb3f9` | 1264.3 MiB | 8.07 B/音符 | 2800.7 MiB | 8.67 s |
| +流式暂存 `cc4de27c` | 1264.3 MiB | 8.07 B/音符 | 1284.9 MiB | 10.20 s |

说明：

- 第一版列式只降常驻，峰值仍被 `NoteLoader` 原始 `Vec<Note>` 卡住；
- `9f1cb3f9` 的力度 Sparse/Palette 与 gate Except 在这台样本上正好吃掉黑乐谱的分布：99.87% gate≤255、99.876% velocity=1，但没有任何固定阈值/硬编码；
- 加载暂存按 8192 压一次后，堆峰值几乎只比最终常驻多 20 MiB。

### 4.2 进程级 A/B（`ab_load` 同探针，base=27f3c2d2，new=cc4de27c）

| 指标 | A 未压缩 | B 压缩 | 变化 |
|---|---:|---:|---:|
| 模型常驻堆 | 2514.9 MiB | 1264.3 MiB | -1250.6 MiB / -49.7% |
| 加载峰值额外堆 | 2800.7 MiB | 1284.9 MiB | -1515.8 MiB / -54.1% |
| `ab_load` 最大 RSS | 5,463,539,712 B（5.09 GiB） | 3,950,133,248 B（3.68 GiB） | -1.41 GiB |
| macOS peak memory footprint | 4,236,415,464 B（3.95 GiB） | 2,092,436,504 B（1.95 GiB） | -2.0 GiB |
| 预热解析耗时 | 8.01–8.99 s | 10.27–10.34 s | +约 2.1 s / +26% |
| 全量逐音符迭代 164M 次 | 0.049 s | 0.94 s | 约 19 倍慢 |

两边解析后音符全字段 hash 完全一致：`0887073bd6d52af6`；保存/加载 `.yin` 后全字段指纹也一致（此前 `start.mid` 指纹 `eb26488391f0586a`）。

### 4.3 编辑热路径 A/B（`cargo bench -p yinhe-core --bench note_hotpath_bench -- --quick`，1M/key）

| 操作 | A 未压缩 | B 压缩 |
|---|---:|---:|
| 改 end（`*_at` 真实，含列位宽扩张） | 0.4 µs | 23.9 µs |
| 改 velocity（`*_at`） | 0.5 µs | 0.7 µs |
| 移动（`*_at`） | 16.1 µs | 116.9 µs |
| 左拉伸（`*_at`） | 7.9–11.4 µs | 88–104.5 µs |
| 删除（`*_at`） | 4.9 µs | 13.4 µs |

注意：改 end 在测试中首次命中会触发 gate 列宽扩张/模式转换，平均值包含该一次性成本；实际稳态会低一些，但仍高于 AoS 直接字段写入。

### 4.4 GPU 构建/摘要（`memory_probe summary start.mid`）

| 指标 | A | B |
|---|---:|---:|
| raw build | 720.6 ms | 686.5 ms |
| raw instances | 164,203,965 | 164,203,965 |
| 8 档摘要段数/显存 | 一致（324.4 MB） | 一致 |

GPU 构建按 key 并行、每 key 分桶遍历，编译优化后解码开销相对排序/写 buffer 占比很小，本次未观察到回退。

### 4.5 离线音频渲染 A/B（`bench_export_matrix`，checksum 完全一致）

| 场景 | A | B | 变化 |
|---|---:|---:|---:|
| `tau` 正常 render p50 | 4.544 ms | 4.768 ms | +4.9% |
| `tau` 正常 render p95 | 5.419 ms | 5.414 ms | 持平 |
| `tau` export p50 | 4.700 ms | 4.695 ms | 持平 |
| `tau` max_voices=1 render p50 | 1.992 ms | 2.073 ms | +4.1% |
| `tau` max_voices=1 render p95 | 2.454 ms | 2.611 ms | +6.4% |
| `start.mid` 30s 处 render p50 | 0.072 ms | 0.069 ms | 波动范围内 |

所有 checksum 与未压缩 A 完全一致，说明列式解码没有改变音乐内容/调度结果。实际播放（设备输出、长时循环、桌面 UI 首帧/拖拽）未做自动化 A/B，是未来若复用必须补测的部分。

### 4.6 失败实验：start_tick 256 音符分页（未保留）

把块内 `start_tick` 再按 256 音符分页，每页独立 base + 位宽，离线估算与实测：

- 实测常驻 `1264.3 -> 1109.1 MiB`（再省 155.2 MiB），加载峰值 `1284.9 -> 1129.7 MiB`；
- 但每次插入/删除要让整个分页序列重新排布，编辑退化：移动 `117 -> 292 µs`、左拉伸 `~95 -> ~260–310 µs`、删除 `13.4 -> 91.5 µs`，解析还多约 1 秒；
- 结论：收益不抵编辑热路径退化，已撤回，仅在探索记录中保留。

## 5. 为什么回滚

本轮产品决策是**速度优先**：

- 压缩版内存收益很大，但全量读取/迭代慢约 19 倍、单点移动/左拉伸慢 7~10 倍、解析加载 +2s；音频离线测试 +4~6%。
- 内存不是当前桌面 32GB 机器的硬瓶颈，且加载峰值提升来自额外的压缩暂存（cc4de27c），它进一步增加加载耗时。
- 低风险四项（配对栈、12B ParsedNote、Master 预置、Document 免重复 rebuild）不依赖列式存储，保留。
- 没有做“大小工程两套存储切换”：两套实现与回归成本高，且容易出现语义漂移。

若未来目标转向移动端/低内存设备、16GB 机器或必须常驻 1 亿+ 音符，可按下面方式重新取用。

## 6. 如何取用

### 6.1 Git 取回

```sh
git show a58b6bdf --stat   # 首版列式存储 + 全仓 API 迁移
git show 9f1cb3f9 --stat   # 力度/长度自适应编码
git show cc4de27c --stat   # NoteLoader 流式压缩暂存
```

回滚后重新应用（按顺序）：

```sh
git cherry-pick a58b6bdf 9f1cb3f9 cc4de27c
```

只取部分：

- 只要常驻内存、能接受解析峰值不变：cherry-pick `a58b6bdf`（或 + `9f1cb3f9`）；
- 还要降加载峰值：再 + `cc4de27c`；
- 不要取 `start_tick` 分页实验（未提交）。

### 6.2 复用时必查的坑

1. **`end < start` 必须无损**：gate 用 `wrapping_sub` / `wrapping_add`，不能用 `saturating_sub`；测试里合法/非法 tick 都可能出现。
2. **Block 内所有操作要维护 `starts` / `max_ends` 元数据**，`insert_sorted`/`update_at` 的块首变更、块分裂、`update_matching` 后 `sort()` 语义与原实现一致。
3. **`NoteSource` 返回 owned `Note` 后所有读取点要适配**：原 `&Note` 闭包、`iter().copied()`、`notes[key][i]` 全部要改；`NoteBucket` 不再实现 `Index`。
4. **`NoteStaging::feed` 顺序必须保持输入顺序**，`finish` 只用原 `sort_unstable_by_key(start_tick)`，不能改变音符 ID 分配顺序（ID 在 feed 时已发）。
5. **模式切换**：Sparse/Palette/Except8/Except16 在 set/insert/remove 后都可能触发转换；必须继续保留 `note_chunk` 里完整的随机 oracle 测试（全 0..=32 位宽、随机插删改、`u64` 跨字边界、页目录）。
6. **COW**：`Arc<NoteChunk>` 不可在读取时 `Arc::make_mut`；编辑只应触达块，现有 `update_at_copies_only_touched_chunk` 等测试必须通过。
7. **性能重建成本**：`from_notes` 需尽量合并扫描遍数；本实现靠一次扫描统计 + 一次打包；`NoteLoader` 流式暂存会带来额外 encode/decode 一遍。若未来要保留，优先把 `NoteLoader::finish` 并行化、避免两次编码，或限制只对超大工程启用（但不建议双路径）。
8. **`.yin` 格式不要改**：磁盘已经是列式+zstd；本改动只影响内存，保存/加载边界靠 `NoteLoader`/`NoteBucket::iter()` 转换，回滚后老工程天然兼容。

### 6.3 复用时必跑的验证

```sh
cargo test -p yinhe-types      # 存储随机 oracle / 模式切换 / 全位宽 / COW / 编解码
cargo test -p yinhe-core
cargo test -p yinhe-midi
cargo test -p yinhe-yin        # .yin roundtrip / v10 兼容
cargo test -p yinhe-editor-core
cargo test -p yinhe-audio
cargo test -p yinhe-wgpu
cargo test -p yinhe-mobile-core
cargo test -p yinhe-cli
cargo test -p yinhe-egui --bin yinhe-egui
cargo test --workspace --exclude yinhe-theme
cargo clippy --workspace --all-targets
cargo xtask app
```

真实样本回归（历史实测命令/探针）：

- `start.mid` 解析后 `note_count=164,203,965`，全字段指纹 `eb26488391f0586a`，保存 `.yin` 再加载指纹一致；
- key=60 游标遍历数与迭代数一致（1,612,274）；
- `memory_probe summary start.mid`：raw 164,203,965、8 档摘要段数一致；
- 自定义 `ab_load` 对比同基线时检查 hash `0887073bd6d52af6` 与最大 RSS；
- 离线音频 `bench_export_matrix` 检查 checksum 完全一致。

## 7. 经验总结

- 如果目标是“极致省内存且随机访问 O(1)”，块内定宽位打包 + 字典/例外表是有效路线；本次在 `start.mid` 上把内存压到 8.07 B/音符，保留了完整 ID/u32 tick/u16 track/精确 velocity。
- 不要试图用 LZ/zstd 整块压内存热存储：随机编辑、二分、范围查询、音频游标都会迫使整块解压，CPU 代价和复杂度更高。
- 列式存储的真正成本在**热读取路径**：全量遍历 19 倍慢、单点移动 7~10 倍、解析多一遍编码；如果产品优先交互速度，16B AoS 仍然是更合适的选择。
- 低风险加载优化（配对栈、Master 预置、免重复 rebuild、12B 解析结构）与列式存储解耦，应该单独保留。
- 记录负结果（如 start_tick 分页）与正结果同样重要；它们避免未来重复试错。
