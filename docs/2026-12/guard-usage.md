# cargo xtask guard 使用与验收

`guard` 把 Yinhe 的自动回归选择统一到 xtask：路径 → 受影响行为 → 去重后的检查计划，并输出每项入选原因。本地、Git hooks 与 GitHub Actions 都调用同一套规则；测试名称只维护在 `xtask/src/guard/checks.rs` 一份。

## 常用命令

```bash
cargo xtask guard --plan                 # 只看比较端点、命中行为、检查项、入选原因与命令
cargo xtask guard                        # 默认检查已暂存 + 未暂存 + 未跟踪，运行当前工作树
cargo xtask guard --staged               # 只按暂存区差异选测；工作树与索引不一致时阻止冒充索引快照
cargo xtask guard --base <commit>        # 检查 merge-base(<commit>, HEAD)..HEAD 的提交区间
cargo xtask guard --profile editor       # CI 分工：测试/静态/文档检查（不跑基准和 Flutter）
cargo xtask guard --profile perf         # CI 分工：只跑被选中的 bench quick / bench edit
cargo xtask guard --profile flutter      # CI 分工：只跑被选中的 Flutter analyze/test
cargo xtask guard --hook pre-commit      # 安装的 pre-commit 调用：--staged 快检
cargo xtask guard --hook pre-push        # 安装的 pre-push 调用：读取 stdin 实际推送区间
cargo xtask guard hooks status|install|uninstall [pre-commit|pre-push|all]
```

`--profile` 只按检查类型延后另一工作流的项目，不改变选测规则；本地默认 `full` 全跑。

## 范围、端点与快照

- 默认工作树：合并 `git diff --cached`（HEAD→index）、`git diff`（index→worktree）与未跟踪文件；实际运行快照就是工作树。
- `--staged`：比较端点为 `HEAD（或首提交空树） → index`。若工作树还有未暂存/未跟踪改动，报告标记 `snapshot.polluted=true` 与「快照污染」，执行直接以「受阻」退出，不拿工作树结果冒充索引快照；不会自动 stash、清理或修改其他会话暂存区。
- `--base <commit>`：先解析基点提交并计算 `merge-base(base, HEAD)`，报告记录请求基点、实际合并基点和 HEAD。首次提交/全零基点按空树处理；找不到基点、错误基点、浅克隆缺少历史都会明确报错，不当作空差异。
- 重命名同时按旧路径与新路径选测；删除按原路径选测；非 ASCII 路径用 Git `-z` 原始字节解析。
- 空差异输出「选测检查 (0)」并以「不适用」成功退出。
- 未知生产路径（如 `scripts/新脚本.rs`）打印警告并扩大到默认回归（layer、fmt/clippy、核心编辑/界面回归、bench quick），不会静默跳过。
- `--base` 或 pre-push 执行时若工作树有未提交改动，或当前 checkout 不是待推送提交，执行以「受阻」退出并说明原因；CI 在干净 checkout 上复验提交快照。

## 选测规则概览

| 改动 | 入选行为与主要检查 |
|---|---|
| `docs/**`、`*.md`、`AGENTS.md` | 只跑 `docs-diff`（git diff --check）与 `docs-links`（Markdown 相对链接/引用目标） |
| 公共 GPU / 呈现（`render_context`、`gpu_view`、`paint_budget`、`immediate_overlay`、`progressive`、`gpu_upload`、`wgpu/renderer`、`render_thread`、shader 等） | 同时覆盖 PR/AR/AM：自身三组 `egui-gpu-view`、`egui-render-context`、`egui-paint-budget`，以及 `egui-progressive`、`egui-arrange`、`egui-automation`、`wgpu-pr`、`wgpu-pianoroll`、`wgpu-arr`、`wgpu-am`、`wgpu-shader`、`wgpu-common` 与 `bench-quick` |
| AR / AM 模块 | `egui-arrange`、`egui-automation`、`wgpu-arr`、`wgpu-pianoroll`、`wgpu-am`、`wgpu-common` |
| 编辑历史 / 选区 / NoteBucket | 历史或选区覆盖 `editor-history`、`editor-lib`、`core-selection`/`core-lib`、`types-note-bucket`、`egui-actions`、`egui-progressive`（Ghost/局部刷新）、`audio-correctness`（Undo/Redo 播放同步）、`document-edit` 与 `bench-edit`；生产改动默认加 `bench-quick` |
| 音频 / 合成器 / 加载 | `audio-correctness`、`audio-lib`、`synth-lib`、`synth-tests`、条件项 `synth-sfz-samples`、`egui-audio` 与 `bench-quick` |
| 保存 / 导入导出 | `yin-lib`、`yin-tests`、`midi-lib`、`midi-tests`、`save-reopen`、条件项 `real-midi-save`、`egui-actions`、`egui-save`、`mobile-tests`、`document-edit`、`cli-tests` |
| 菜单 / 快捷键 / 工具 | `egui-menu`、`egui-actions`（目标一致、焦点、禁用、取消） |
| 公共接口模块变化 | 根据 workspace 反向依赖传播到下游 crate 测试与编译检查（公共模块由各 crate `src/lib.rs` 的 `pub mod` / `pub use` 判定） |
| xtask / `.github/workflows/**` | `guard-self-test` 加 xtask fmt/clippy；修改 guard 规则自身必须重跑 `cargo test -p xtask` |
| `Cargo.toml` / `Cargo.lock` / `.cargo/**` | `layers --check`、核心/编辑/界面回归、`document-edit`、`save-reopen`、移动端核心与 `bench-quick` |
| `flutter/**` | `flutter analyze`、`flutter test` 与移动端核心回归；`crates/yinhe-flutter/**` 覆盖 `flutter-bridge` |

实现位置：`xtask/src/guard/rules.rs`（路径规则）、`xtask/src/guard/checks.rs`（唯一测试目录与过滤参数）、`xtask/src/workspace.rs`（依赖图/公共模块）。

## 防止假通过

- 状态区分：通过 / 失败 / 受阻 / 未测 / 不适用。必需项失败、超时、零命中、执行错误、缺样本或设备跳过都不会返回成功；条件项（GPU 设备、真实 MIDI、SFZ）缺环境时报告「未测」，不计为通过。
- 每个测试组解析 libtest 的所有 `test result:` 行，累计套件数、通过、失败、忽略与过滤数量；过滤后 `passed=0`、输出没有测试结果、退出码非零或超时（>120 秒）均判失败。
- 构建（`cargo test --no-run` / release bench build）与测试运行分开计时；报告包含构建耗时与检查/测试耗时。guard 为测试进程设置 `RUST_MIN_STACK=8388608`，与 Linux CI 测试线程默认栈对齐（macOS 调试构建的部分移动端场景测试栈帧会超过测试线程默认栈；生产线程栈限制不变）。
- 测试输出中的 `GUARD_SKIP:` 与 `MISSING MIDI SAMPLE` 是可识别跳过证据；GPU 无适配器、缺少 MIDI/SFZ 样本的提前 return 已补标记。
- 基准执行 `yinhe-bench quick --no-history --rounds 3` / `edit --rounds 3`，校验 `ok`、`workload_ok`、每个 case 的 `correctness`/`workload_ok`、必需用例存在及所有 Undo/Redo case 的 `stats_rescan_notes=0`；不传 `baseline` 参数，不会覆盖 `perf/baseline.json`。

## 报告与真实失败样例

每次执行在 `target/guard/run-<unix>-<pid>/` 生成独立目录：`report.md`、`report.json` 与 `logs/`。记录实际版本/分支/仓库脏状态、比较端点、快照状态、变更文件、命中行为、入选原因、命令、退出码、用例数、耗时、跳过证据与未测原因。

下面是一次真实失败（临时 worktree 在 `docs/README.md` 末尾追加空行）的报告节选：

```text
- 总体状态：失败
- 实际版本：2f69961ee44f（branch: (detached)，仓库状态: dirty(...)）
- 比较端点：2f69961ee44f... → 工作树（已暂存 + 未暂存 + 未跟踪）
- 实际运行快照：期望 worktree，实际 worktree

| 状态 | 检查 | 类型 | 要求 | 用例数 | 耗时(ms) | 退出码 | 原因 |
|---|---|---|---|---|---:|---|---|
| 失败 | 差异空白检查 `docs-diff` | 文档 | 必需 | - | 216 | 2 | 退出码 Some(2)：docs/README.md:37: new blank line at EOF. |
| 通过 | Markdown 链接与引用检查 `docs-links` | 文档（2 链接） | 必需 | - | 0 | 0 |  |
```

命令与日志同样记录：`命令（216 ms，退出码 2）：git diff HEAD --check（日志 logs/docs-diff.log）`。混合暂存执行 `--staged` 的失败样例则输出「总体状态：受阻」并列出 `snapshot.polluted=true` 与污染原因，所有计划项标记受阻，不会把工作树通过冒充为暂存通过。

## Git Hooks（可选，仓库级）

```bash
cargo xtask guard hooks status
cargo xtask guard hooks install all          # 写入 .git/hooks/pre-commit 与 pre-push（仅 guard 自有标记文件）
cargo xtask guard hooks uninstall pre-push   # 只删除 guard 管理的 hook
```

- 已存在非 guard 管理的 hook、或 `git config core.hooksPath` 指向自定义目录时，`install` 拒绝写入并提示冲突；卸载也不会删除用户文件。不会修改全局 Git 配置。
- pre-commit 安装脚本调用 `cargo xtask guard --staged --hook pre-commit`，只做文档/格式/分层快检；pre-push 调用 `cargo xtask guard --hook pre-push`，读取 Git 传入的 `<local_ref> <local_sha> <remote_ref> <remote_sha>` 行，按 `remote_sha..local_sha` 的实际推送区间检查；新引用用远端默认/跟踪分支 merge-base，找不到则按空树全历史检查；删除引用不运行守卫。
- 安装与绕过边界：`git commit --no-verify` / `git push --no-verify` 可以绕过 hook；混合暂存或当前 checkout 与待推送提交不一致时 guard 会阻断，需要重新暂存/提交后由 pre-push/CI 复验。本轮只在临时仓库验证安装/卸载/冲突，未向当前仓库安装 hook。

## GitHub Actions 与分支保护

- `editor-check.yml`：PR/push/master/手动触发，checkout `fetch-depth: 0`，PR 用 `pull_request.base.sha` 的 merge-base，push 用 `event.before`，手动触发可填 `base`（缺省比较默认分支，若与 HEAD 相同退回 `HEAD^` 或首提交空树），运行 `cargo xtask guard --base ... --profile editor`。
- `perf-check.yml`：同范围规则，保留性能相关路径过滤，运行 `--profile perf`，只执行被选中的 benchmark。
- `mobile-check.yml`：保留移动相关路径过滤，安装 Flutter 后运行 `--profile flutter`；移动 Rust 核心测试由 guard 在 editor profile 中覆盖。
- 工作流都保留并发取消并上传 `target/guard/run-*`；测试名称与断言不再在 YAML 重复维护。
- 仅提交 workflow 不会强制保护 master。需要阻止合并时，应在 GitHub 仓库分支保护里把 `editor-check` 的 `regression`、`perf-check` 的 `invariants`、`mobile-check` 的 `flutter` 设为必需检查（以仓库 Settings → Branches 实际显示为准）；本轮未修改远端设置，远端 CI 尚未实际运行，标记未验证。

## 历史真实修改选测验证

在临时 `git worktree` 中对历史提交运行 `cargo xtask guard --plan --base HEAD^`（不修改当前工作树，只验证选测计划）：

| 历史提交 | 类型 | 实际选中的关键检查 |
|---|---|---|
| `f68bca4c` 统一呈现交接/CPU render_thread | GPU/PR/AR/AM | `egui-progressive`、`egui-arrange`、`egui-automation`、`wgpu-pr`、`wgpu-am`、`wgpu-arr`、`wgpu-shader`、`wgpu-pianoroll`、`wgpu-common`、`bench-quick` 与下游公共接口回归 |
| `1af4fb7d` 统一历史变更收尾 | 编辑历史 | `editor-history`、`editor-lib`、`egui-actions`、`egui-progressive`、`audio-correctness`、`document-edit`、`bench-edit`、`bench-quick` 及公共下游 |
| `15947d7d` 实时输入延迟补偿/时钟 | 音频 | `audio-correctness`、`audio-lib`、`synth-lib`、`synth-tests`、`synth-sfz-samples`、`egui-audio`、`bench-quick`、下游公共接口与文档检查 |
| `d714db64` 记录 GPU 连续性验证 | 纯文档 | 仅 `docs-diff`、`docs-links` |

## 自测与限制

`cargo test -p xtask` 包含 28 个单测与 5 个临时仓库 CLI 集成测试，覆盖：跨模块选区演进、公共 GPU 覆盖 PR/AR/AM、公共接口下游传播、重命名/删除、首提交、非 ASCII、混合暂存与拒绝冒充、错误基点、浅克隆、空差异、未知生产路径、纯文档、过滤零命中、120 秒超时、缺样本证据、真实失败、benchmark 正确性与工作量/重扫失败、hooks 安装冲突与 pre-push 实际推送区间。

明确未自动覆盖 / 未验证：

- 真实 GPU 逐帧像素、前台呈现延迟、单轨/编辑后滚动等设备验收；通用 CI 无 GPU 时只报告条件项未测，不代表通过。
- 真实设备连续播放、underrun 听感、macOS 原生菜单、分离窗口、Android/iOS/OHOS 真机行为与 Flutter 真机运行；Flutter 只跑 analyze/test。
- 私有 MIDI 大样本与 SFZ 样本在 CI 缺失时标记未测；真实工程副本保存重开需本机样本。
- 远端 GitHub Actions 实际运行与分支保护设置未改；当前仓库 hooks 未安装；历史提交只验证了选测计划，未对历史提交全量执行测试。
- 未知生产路径会扩大默认回归，但不是全 workspace 所有测试；guard 依赖现有测试/基准/分层入口，不会重新实现测试或性能框架。
