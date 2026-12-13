# VST3 / CLAP 插件健壮性

2026-12-13 · 现状审计 + 落地顺序。配套 [编辑语义](./yinhe-edit-contracts.md)。

## 一、当前的约定

1. **工程是权威**：`InsertRef` / `InstrumentRef` 保留 `plugin_path`、`plugin_id`、
   `state`、`bypassed`。加载失败时不写默认值，避免把“缺插件”静默变成“换个音色”。
2. **加载失败要能看见**：`restore_mixer_rack` / `restore_instrument_rack` 返回失败
   插件名，工程打开后弹一次 warning，列出最多 3 个名称与总数。
3. **只加载不激活**：工程加载阶段只建实例，等音频引擎 spawn 完成后由
   `push_mixer_state_to_engine → ensure_all_sent` 统一激活，避免两条路径抢槽位。
4. **处理器所有权**：插件实例不是 `Send`，只存在于渲染线程退回的机架；编辑器
   关闭/切换工作区时先 `deactivate_all`，不 drop 渲染线程仍在用的实例。

## 二、已知缺口

| 缺口 | 影响 | 建议 |
|---|---|---|
| ~~扫描结果没有缓存~~ | 已实现：缓存到配置目录，bundle 目录 mtime（毫秒）+ 目录大小 + 缓存格式版本共同决定命中；同秒更新、插件替换、条目结构变化都会重扫 | 后续可补：只对新增 bundle 做增量扫描的子进程调度优化 |
| ~~缺插件只在打开时提示一次~~ | 已实现：缺失卡片显示原始路径，提供「重新加载」（按原路径重试）与「重新定位」（从扫描列表选新插件写回该槽位）。重定位先装载后改引用：失败时 InsertRef 一字不改 | 已补：按插件 id 在扫描结果中自动找回（跳过扫描失败条目、优先同格式）；找不到或加载失败时引用不变 |
| 插件崩溃/挂起没有隔离（渲染侧仍同进程；扫描侧已子进程隔离） | 一个插件卡住会拖死整个音频线程 | 已实现运行期超时熔断（CLAP + VST3 insert）：单块 >100 ms 标记 → 宿主旁通 + 提示，不杀引擎、不动 InsertRef。真正的进程隔离仍单独立项 |
| state 版本不兼容 | 插件升级后 `load_state` 失败 | 保留旧 state 字节并提示“插件已更新，状态未恢复”，不覆盖 |
| CLAP/VST3 宿主差异 | 部分插件只在某一格式下正常 | 加载失败时尝试另一格式（同一 `plugin_id`），记录实际使用的格式 |

## 三、这一轮已经做的

- 扫描缓存：`ScanCache { version, bundles }`，bundle 指纹从秒级 mtime 改成毫秒并保留目录大小；
  版本不符（含没有 version 字段的旧文件）整体失效。单测覆盖命中、版本失效、目录元数据变化。
- 失败名单收集与一次 warning（`report_missing_plugins`）。
- 运行期超时熔断：`InsertWatchdog`（每块计时，超预算置位）+ `MixerRack::poll_plugin_timeouts`
  自动旁通并上报一次；音频继续，工程引用保留。CLAP 与 VST3 insert 均已接入。
- 子进程监督器：`plugin_supervisor::supervise`（超时 kill、崩溃退出码、stdout 回传）
  已用于插件扫描；后续的隔离渲染进程复用同一实现。
- 隔离插入控制面骨架：`isolated_insert::IsolatedInsertHost`（spawn + 握手预算 +
  Running/Exited 状态 + 超时/崩溃回收），已用 sh 子进程覆盖正常/超时/崩溃三类测试。
  块级 IPC（管道帧）与机架降级状态已就绪；就绪握手走 stderr、音频走 stdin/stdout，
  应用二进制新增隔离宿主入口 `--isolate-identity`（假插件 identity 回环，就绪标记
  写 stderr）；渲染侧用 `try_recv()` 非阻塞读取：`verdict_for_block` 把正常/超时/崩溃
  映射为「健康 / 隔离不可用」，`MixerRack::mark_isolated_unavailable` 首次标记时
  旁通并上报一次，槽位与 InsertRef 保留。真实插件子进程与共享内存版仍未接。
- 设备链缺失状态：`DockInsert.missing/path`，卡片显示「插件缺失」+ 路径 + 重新加载；
  `MixerRack::retry_slot` 只补回原下标，不覆盖工程 InsertRef。
- 重新定位到新文件：选择器新增 `PickerKind::Relocate`，`relocate_with` 先装载
  再写引用（path/id/name/format 更新，state 清空，bypassed/uid 保留）。
- 按 id 自动找回：`find_relocation_target` + `auto_relocate_with`，缺失卡片提供
  「自动找回」按钮；找不到/装载失败都不改 InsertRef。
- 插件参数拖动提交改为按 `doc_id` 找回文档，切页后不再写进别的工程。
- MIDI 导出前提示混音自动化不会写盘（MIX 层参数不属于 MIDI 事件）。

## 四、下一步（按风险）

1. 机架槽位的“缺失”状态与重新定位入口（只读展示，不改工程数据）。
2. state 恢复失败的提示与保留策略，补一条“插件升级后重开”的回归用例。
3. 扫描缓存与启动耗时记录（配合 `model_1e8_bench` 之外的启动基线）。
4. 插件超时：先在渲染线程记录“单次 process 超时”，再评估进程隔离。

## 五、验证

- 缺插件工程：打开 → 提示名称 → 保存后 `plugin_path` 与 `state` 不变。
- 插件升级：旧 state 加载失败 → 提示 → 不覆盖原 state 字节。
- 切页/关闭页期间改插件参数：不写入其他文档（已有 `doc_id` 校验）。
