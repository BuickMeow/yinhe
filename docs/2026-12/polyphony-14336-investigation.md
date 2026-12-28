# 复音上限 14336 与自适应预算调查

日期：2026-12-28  
环境：Apple M5（4P+6E），macOS 27.3，release，48 kHz；工具：`realtime_synth_bench`、`live_midi_e2e`，音色：Starry Studio Grand（No Hammer SFZ）、GeneralUser-GS.sf2、Nexus Trap Piano V2 SF2。  
结论：**证据不足以修改默认值，保留 `DEFAULT_MAX_VOICES = 14336`**；本文记录依据、当前语义、实测与设计建议。

## 1. 14336 的来源

- 当前常量位于 `crates/yinhe-types/src/polyphony.rs`：`DEFAULT_MAX_VOICES: usize = 14336`（14×1024），`DEFAULT_KEY_VOICE_LIMIT = 4`。
- 提交 `11cc1d0e` 把它收敛为统一配置解析的桌面“默认/自动”值。
- 数值本身来自更早的 `4afa34c4`（`perf(synth): 容量/复音数档位收敛（槽位 24576，默认 max_voices 14336）`）：当时是在 GPU partial/槽位架构下，把 `MAX_VOICE_SLOTS` 定为 24576，默认 `max_voices` 由 12288 调到 14336；提交说明的依据是 GPU 时间约每千 voice 2.8 ms、96 MB partial 下约 71 ms/块（4096 帧/44.1k 预算 92.88 ms），以及 24576 slots 与 14336 上限的组合实测（32768+24576 133 ms 超时、32768+16384 93 ms、24576+14336 71–104 ms）。它并不是按当前 `CpuSynth` 的 48 kHz/256 帧实时路径推导出的数。
- 当前 CPU 路径已经没有固定 24576 槽位：`CpuSynth.voices` 是动态 `Vec<CpuVoice>`，`CpuVoice` 约 400 B（采样为共享 `Arc<[f32]>`），按实际活跃 voice 增长；14336 活跃 voice 的 voice 表约 5.5–6 MB，远小于音色库采样（Starry 峰值 RSS 约 533 MB，Nexus 约 859 MB，GeneralUser-GS 约 30 MB）。因此旧提交里的“GPU 槽位/partial”理由不能直接支撑今天的默认值，但也不构成立刻改数字的证据。

## 2. 当前语义（源码核对）

### 2.1 配置与解析

- `PolyphonyConfig::from_raw(key_voice_limit, max_voices)`：
  - `max_voices == 0` → `GlobalVoiceLimit::Default`；桌面 `resolve(DEFAULT_MAX_VOICES)` 解析为 **14336**；移动端 `yinhe-mobile-core/src/audio.rs::auto_max_voices()` 解析为 **512**（注释：Android/鸿蒙 1024 也可能超出 512 帧实时预算）。
  - `max_voices > 0` → 固定全局上限；编辑器步进器范围 0..=65536，步长 64。`PolyphonyLimits::new` 对非法 0 全局值兜底为 1。
  - `key_voice_limit == 0` → 每键无限制（`per_key = None`）；默认 4，表示每个 `(channel, key)` 的活跃 voice 上限（含 release 层）。
  - 工程 `AudioSettings::polyphony_limits()`、软音源 `SoftSynthSettings::polyphony_limits()` 使用同一解析；预设/试听/导出的上限也来自同一 `PolyphonyLimits`。
- 界面上 `0` 的提示目前只写“0 为默认值”，没有直接展示桌面 14336 / 移动端 512 的解析结果；“自动”并不等于无限制，也不等于按设备动态调整。

### 2.2 CpuSynth 执行语义

- **`max_voices` 是块末软约束**：`render_range` 先渲染本块，块末统计 `active_before`，`excess = active_before - max_voices`，`evict_excess` 按完整音色组淘汰（先 release、再弱力度/旧组；1 ms 淡出），再更新 `active/fading/peak_active`。因此块内峰值可短暂超过上限（本轮实测 `max_voices=14336` 时 `voices peak=14550`），块末活跃数回到上限。
- **`key_voice_limit`** 在 NoteOn 热路径按 `(channel, key)` 的组执行：同键超限时优先淘汰 release 中组、再低力度/最早；单次 NoteOn 展开的多层音色共享组号，若单个多层组本身超过上限仍整组保留。0 表示不限制。
- **合批**：单层同参数重复 NoteOn 可合并为 `dup`；多层组不参与合批。`fading`（已淘汰 1 ms 淡出中的 voice）仍渲染、仍占内存/CPU，但不再计入 `active`、不参与再次淘汰。
- **统计口径**：`active` 为未淘汰活跃 voice；`fading` 为淘汰淡出尾音；`alive = active + fading`；`peak_active` 为历史峰值活跃；`evicted_per_key` 为每键上限淘汰；`evicted_global` 为全局上限（含实时预算）淘汰；`rejected_onsets` 为过载时在任何 voice 创建前被同批起音筛选丢掉的**音符数**（不是 voice 数）。
- `max_voices` 与 `key_voice_limit` 是两层独立闸门：默认每键 4 × 16 通道 × 128 键的理论上限为 8192 voice（只算 61 键钢琴音域约 3904）；所以 **在默认每键 4 下，全局 14336 通常根本触不到**，只有用户调高/取消每键上限，或单个多层组扩展时，14336 才会成为真实全局约束。

### 2.3 AdaptiveVoiceBudget（当前实现）

`crates/yinhe-audio/src/voice_budget.rs`（注：`49166918` 最初的滞回/滞后期实现后来在 `8de02113` 简化为当前直接公式）：

- 常量：`MIN_VOICES = 64`；`TARGET_LOAD = 0.8`。
- 每个实时渲染块调用 `update(block_elapsed, block_duration, buffer_headroom, active_voices)`：
  - `load = block_elapsed / block_duration`；
  - `target = 0.8 * (1 + headroom) * 0.5 = 0.4 * (1 + headroom)`，即满缓冲目标占用 80%，空缓冲目标 40%；
  - `load > target` 且 `usable = min(budget, active_voices) > floor`（`floor = min(64, user_max)`）时，`budget = max(floor, floor(usable * target / load))`，直接按本块成本压低；
  - 否则 `step = ceil((user_max - budget) * block_seconds * headroom * (1 - load / target))`，`budget` 向用户上限平滑恢复（头寸越足恢复越快；`headroom = 0` 时本块不恢复，待缓冲回填后再恢复）；
  - `budget <= user_max`；`onset_limit()` 仅在 `budget < user_max` 时返回 `Some(budget)`。
- 工程实时播放路径：`AudioRenderer::render_if_needed` 每块用包含混音/限幅的块耗时、ring 余量与引擎 `voice_stats().active` 调用 `AudioEngine::adapt_voice_budget`，把返回的预算写入 `CpuSynth::max_voices`；起音派发层用 `onset_limit()` 对同批起音按“力度高→持续长→原序”筛选，再按输入顺序派发；插件乐器、含 SFZ 切换键、离线导出/冻结绕过起音筛选；导出/冻结开始时 `reset_voice_budget()` 恢复用户上限，seek/stop 保留预算；用户改 `SetPolyphony` 时 `reset()` 回到新上限。
- 软音源/LiveSynth：`SoftSynthConfig.adaptive_budget` 默认 true；`LiveSynth` 在自身 `render_block` 内用 elapsed 与 ring headroom 更新同一 `AdaptiveVoiceBudget` 并写入 `CpuSynth::max_voices`，但它目前只通过块末 `max_voices` 淘汰生效，**没有工程派发层的起音预筛选/`rejected_onsets`**；关闭自适应时始终使用用户上限。
- 关系总结：**配置全局上限**（用户/平台解析，如14336）是 `AdaptiveVoiceBudget.user_max` 的硬上界；**有效预算**是实时控制器的 `budget`（≤配置全局上限，≥64，除非配置更小）；`CpuSynth.max_voices` 在实时路径接收有效预算，所以 **活跃数在块末通常 ≤ 有效预算 ≤ 配置全局上限**（块内可短暂超出）；每键上限是并行的更细粒度约束，可能先于全局上限生效；`active` 是当前未淘汰声部，`fading` 是淘汰淡出尾音，`alive` 还包含它们并继续消耗渲染。

## 3. 实测

### 3.1 复音上限扫描（Starry，40k 音符/s、1 s gate、每键不限，256 帧，duration=1 s）

命令模板：

```sh
target/release/examples/realtime_synth_bench \
  --scenario short --sf starry --rate 40000 --gate-ms 1000 \
  --per-key 0 --max-voices <N> --block 256 --duration 1 --rounds 1
```

| max_voices | realtime_x | missed blocks | p50 / p99 / max (ms) | 峰值 voice / 结束 active | evicted_global | peak RSS |
|---:|---:|---:|---|---:|---:|---:|
| 1024 | 10.46 | 0/188 | 0.527 / 0.644 / 0.687 | 1238 / 1024 | 38,976 | 531.3 MB |
| 4096 | 3.42 | 0/188 | 1.617 / 2.282 / 2.931 | 4310 / 4096 | 35,904 | 531.2 MB |
| 8192 | 1.95 | 1/188 | 2.976 / 4.281 / 7.061 | 8406 / 8192 | 31,808 | 523.3 MB |
| 14336 | 1.22–1.28 | 37/188–84/188（19.7–44.7%） | 5.20–5.28 / 6.25–6.98 / 6.45–7.01 | 14,550 / 14,336 | 25,664 | 531.8–533.7 MB |
| 24576 | 0.83 | 114/188（60.6%） | 7.528 / 11.221 / 11.383 | 24,790 / 24,576 | 15,424 | 537.5 MB |

块末软约束可见于峰值比上限高约 100–220 voice。14336 在满载 40k/s 长音压力下已接近/超过 256 帧 5.33 ms 截止（两轮受主机负载影响 missed 19.7%–44.7%，p99 6.25–6.98 ms）；24576 明显更差；1024–4096 在本负载下内核零超时。注意这是合成压力上界（每键不限），不是日常音乐负载。

### 3.2 块长对照（Starry，40k/s、每键不限、max_voices=14336）

| block 帧 | 截止 ms | realtime_x | missed | p50 / p99 / max (ms) | 峰值 voice |
|---:|---:|---:|---:|---|---:|
| 128 | 2.667 | 1.14 | 239/375（63.7%） | 2.928 / 3.862 / 4.213 | 14,443 |
| 256 | 5.333 | 1.22–1.28 | 37–84/188（19.7–44.7%） | 5.20–5.28 / 6.25–6.98 / 6.45–7.01 | 14,550 |
| 512 | 10.667 | 1.13 | 60/94（63.8%） | 11.361 / 13.294 / 14.022 | 14,763 |
| 1024 | 21.333 | 1.02 | 31/47（66.0%） | 24.559 / 44.063 / 44.063 | 15,190 |

同一高复音负载下，块越小单块固定开销与并发调度占比越高，块越大缓存/并行工作量与长尾越差；256 帧仍是当前默认（5.33 ms）的最平衡档，128/512/1024 在本压力下都明显超时。块长不是 14336 的主要解法。

### 3.3 音色库对照（40k/s、1 s gate、每键不限、max_voices=14336、256 帧、duration=1 s）

| 音色库 | realtime_x | missed | p50 / p99 / max (ms) | 峰值 voice | 加载 ms | peak RSS |
|---|---:|---:|---|---:|---:|---:|
| Starry Studio Grand (No Hammer) | 1.22–1.28 | 37–84/188 | 5.20–5.28 / 6.25–6.98 / 6.45–7.01 | 14,550 | 124–193 | 532–534 MB |
| GeneralUser-GS.sf2 | 0.96 | 136/188（72.3%） | 6.466 / 7.584 / 8.771 | 14,565 | 3.3 | 29.5 MB |
| Nexus Trap Piano V2.sf2 | 1.02 | 64/188（34.0%） | 5.228 / 6.779 / 165.459 | 14,550 | 2.1（页缓存/懒驻留） | 859.3 MB |

Nexus 的 max 165 ms 是首次渲染触发大量采样页驻留/分配的长尾（其 RSS 约 859 MB，是 Starry 的约 1.6 倍、GM 的约 29 倍）；稳态 p50/p99 与 Starry 接近。音色库层数、样本长度、内存驻留会显著改变 CPU/内存，但没有显示 14336 这个数字本身与某个音色库有特殊匹配。

### 3.4 真实黑乐谱（cyber-night @177.65 s 1 s 窗口，Starry/GM，256 帧，每键 4）

| 音色 / max_voices | 峰值 voice | evicted_per_key | evicted_global | missed | p50 / p99 / max (ms) | 备注 |
|---:|---:|---:|---:|---:|---|---|
| Starry 1024 | 1235 | 10,982 | 5,601 | 0/188 | 0.581 / 0.946 / 1.000 | 触发全局淘汰 |
| Starry 4096 | 1650 | 15,899 | 0 | 0/188 | 0.631 / 0.965 / 0.970 | 全局上限未触发，实际受每键 4 约束 |
| Starry 14336 | 1650 | 15,899 | 0 | 0/188 | 0.590 / 1.067 / 1.131 | 与 4096 等价（全局上限未触到） |
| GM 14336 | 1688 | 16,219 | 0 | 0/188 | 0.843 / 1.594 / 2.195 | 全局上限未触到；RSS 约 35 MB |

典型真实片段峰值约 1.6k voice，小于 4096/14336；默认每键 4 已经先把同键叠层截住，因此降低默认全局上限到 4096 对这一类片段没有收益，反而可能在用户提高每键上限时改变声音完整性。

### 3.5 自适应预算实测（LiveSynth/null，40k/s 短音、每键不限，max_voices=14336、256 帧、1 s）

```sh
target/release/examples/live_midi_e2e --output null --sf starry --scenario short \
  --rate 40000 --duration 1 --per-key 0 --max-voices 14336 --block 256 [--adaptive]
```

| 模式 | missed blocks | p50 / p99 / max (ms) | realtime_x | 峰值 voice / 结束 active | 结束有效预算 | evicted_global |
|---|---:|---|---:|---:|---:|---:|
| adaptive off | 138/188（73.4%） | 6.113 / 10.745 / 28.029 | 0.88 | 14,551 / 14,336 | 14,336 | 25,278 |
| adaptive on | 0/188 | 2.474 / 3.553 / 3.864 | 2.22 | 7,253 / 4,448 | 4,453 | 35,445 |

自适应控制器把有效预算从 14336 收到约 4453，活跃峰值降到约 7.3k，超时块清零；代价是全局淘汰增多（约 35k），且 `LiveSynth` 没有起音预筛选（`rejected_onsets=0`）。工程实时路径共享同一预算公式，另有起音筛选（见 `docs/2026-12/audio-render-reptilian.md`：Reptilian 209s/220s 实时欠载从 853/1387 ms 降到 0）。这说明 14336 作为上限 + 自适应预算的组合在工程上比单独调低/调高默认值更重要。

## 4. 结论与设计建议

**保留 `DEFAULT_MAX_VOICES=14336`，不改数字。** 依据：

1. 当前 14336 在默认每键 4 下基本不是实际约束（默认每键 4 先限制总活跃 ≤ 约 8192，61 键常见 ≤ ~3904）；典型真实片段峰值约 1.6k。调低默认值对大多数负载不改变行为，却会在高每键/厚音色场景削弱完整性。
2. 14336 满载在 M5 40k/s 合成压力下已不能持续实时（p50 5.2–5.3 ms、19.7–44.7% missed），但这是**上限**而非承诺；实时路径由 `AdaptiveVoiceBudget` 收缩到约 2–4k 后清零超时。提高到 24576 明显更差（p50 7.5 ms、60.6% missed）。
3. 原始 14336 依据是旧 GPU partial/槽位架构，不能当作当前 CPU 的精确最优值；要换数需要跨平台、跨音色、真实听感/导出质量与长期性能数据，目前证据不足。

建议后续：

1. **把“0=自动”的解析值显性化**：设置提示/诊断显示桌面 14336 / 移动 512，以及实时有效预算/当前限声原因（`configured_max_voices` vs `effective_voice_budget`、`evicted_per_key/global`、`rejected_onsets`）；避免用户把 0 理解成无限制。
2. **明确分层语义**：`max_voices` 是上限、`key_voice_limit` 是每 `(channel,key)` 闸门、`adaptive_budget` 是实时安全阀；如果用户调高/关闭每键上限，界面可提示全局上限会成为新瓶颈。
3. **改进实时高复音路径而不是凭感觉换数字**：当前已通过预算 + 起音筛选解决，但 `LiveSynth` 还没有工程路径的同批起音预筛选（`rejected_onsets=0`），且块内软约束允许约 1–2% 瞬时超限；后续可让独立软音源复用 `LiveSynth` 的预算/起音筛选一致性，评估上限内峰值平滑与淘汰质量。
4. **若未来要调整默认值**：先做跨设备（M 系列/Intel/Windows/Linux/移动端）与多音色（Starry/GM/Nexus 等）的受控矩阵，并把音频完整性（如层能量/听感，而非仅 p50）纳入验收；候选档位可测 4096/8192/14336/24576，但不应只依据单台 M5 的 40k/s 合成压力。
5. 更新过时说明：旧提交/文档的 GPU 槽位 24576、4096 帧 92.88 ms 推导仅作为历史背景保留，不要作为新默认值论据。

## 5. 未覆盖

- 未测 Windows/Linux/Android/iOS 与不同 CPU 代际；只测 Apple M5/macOS release。
- 未做真实听感/导出音频质量对照（只记录峰值、淘汰计数与耗时）；Nexus 的 165 ms 单块长尾受首次页驻留影响，需再次复测。
- 未对 `AudioEngine` 工程路径做独立设备欠载复测（本轮引用现有 Reptilian 文档，自适应数据来自 LiveSynth/null）；未检查 `onset_limit` 在软音源上的接入（当前没有）。
- 合成压力使用每键不限以触达全局上限，不能代表默认每键 4 的日常负载；真实黑乐谱只测了 cyber-night 1 s 窗口。
