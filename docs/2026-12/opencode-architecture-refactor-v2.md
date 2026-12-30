# 第二版架构审计与限范围重构

## 可直接复制的 OpenCode Goal

在 Yinhe 仓库读 AGENTS.md 和 docs/2026-12/opencode-architecture-refactor-v2.md。执行本文任务，替代旧的只验证 Goal。默认 4 小时上限，最多 3 个独立重构，允许提前完成。先验证 bd7a204e 的 xtask，再按 A、B、C 顺序逐项审查。只在能消除实际反向依赖、保留行为且有测试时实施。每项开工前固定基点和目标边，提交后跑 quality --audit --base 基点 --remove-edge 目标边、quality --base 基点及对应 guard。无收益跳过，失败停止扩大范围。禁止按长度拆函数，禁止新增转发层、换名骗过检查、削弱测试、改变渲染或编辑语义、修改验收工具、推送和修改主工作树。独立本地克隆交付可逐笔采纳的提交，保留分支与报告，最后返回克隆路径、提交号、删除的依赖、证据和未测项。每半小时及每阶段更新克隆外的报告，续接时先读取本文、报告和 git log。不要为耗满时间增加任务。

## 执行与验收

1. 用 mktemp 建任务目录，git clone --local --no-hardlinks 从本地主仓克隆到子目录，在含本文的提交上创建工作分支。记录起点 START，确认包含 bd7a204e。不要复用主仓 target。每条测试最长 120 秒，不得修改超时。检查磁盘与 GPU 环境，缺环境如实报告。
2. 工具验收控制在一小时以内。对 9215dc2e 到包含本文的起点跑 cargo xtask guard --plan --base 9215dc2e 和实际 guard。检查 architecture、architecture-audit 及 guard-self-test 真正运行。对照下面历史正例与负例。若工具本身失败，停止施工，返回最短失败证据给 Codex。已知移动端选区测试偶发超时，保留失败，不修改移动端或反复重试换绿。
3. 每项开始前记录 BASE、目标边、现有调用者、将消失的业务决策位置和可验证行为。基点输出中确认边确实存在。先执行相关行为测试。只移动真正有共同职责的逻辑，入口复用同一实现。若只能搬目录、添加代理、引入另一份状态或将逻辑复制到两个调用方，跳过并说明。不要以减少行数为唯一理由修改代码。
4. 每项独立提交，提交后立即用下文命令验证。要求目标边消失、无新增双向对、无等价绕行、两端模块职责仍存在。查看所有新增边和对象变化，逐条解释。检查 diff 与调用路径，确认没有靠宏、重导出、换模块名、改 cfg 或隐藏文件避检。失败保留证据与最后通过的提交号，停止后续施工，不把失败提交推荐合入。
5. 交付前对 START 至最终提交再跑一次完整范围 guard 和每条已完成的目标边检查，防止后续重构重新引入。按 AGENTS.md 做 fmt、定向 clippy、bench quick 和最终 app，等价检查不重复跑。若没有生产改动则无需打包。报告每项生产、测试净行数、移除规则和残留风险。不要改主仓或自动 cherry-pick。

## 仅允许以下候选

### A　yinhe-egui::ui_kit::chrome

ui_kit/components.rs 为对话框标题使用 chrome/titlebar_layout 的 ControlSide 和 TitleBarInsets。检查全部调用者，判断布局计算能否由已有通用布局模块单一持有，让标题栏和弹窗共同消费。保留左右侧、关闭按钮有无、缩放和极窄窗口几何。不能复制公式或新增一层兼容转发。核对原测试和桌面 UI 验收要求，无前台验收时明确标注。

### B　yinhe-egui::widgets::right_panel

检查 widgets/anchor_popup.rs、event_rows_edit.rs、segment_popup.rs 对 right_panel 的自动化撤销与锚点编辑调用。核实是否可把不依赖页面的编辑规则交给已有编辑模块，让侧栏与弹窗成为同级调用者。预览、取消、一次提交一次撤销、空目标不写历史、切文档、旁观事件和重做均要验证。若需要重写历史系统或缺乏可靠的行为对照，跳过。

### C　yinhe-egui::widgets::piano_view

审查 anchor_popup.rs 的值域计算和 note_popup.rs 的菜单组装。只在可以让视图负责菜单语义、控件只接收已确定的展示内容且复用既有值域规则时做。确认快捷键、菜单目标、重叠音符、取消与焦点一致。不要为清除一条边引入大参数包或新的菜单框架。涉及无法验证的交互则停在方案。

时间预算为工具验收最多一小时，每项约一小时，最后预留半小时。若指定八小时，仍限这三项，额外时间用于行为对照、真实交互及回归。三项均不适合就交审计报告，不另找任务。

## 命令与解释

以下命令在仓库根目录执行，报告输出放在版本库外。历史正例应成功，负例应因基点和当前仍存在同一条边失败，在重构 A 前执行。不能把编译失败当作负例命中。

```sh
cargo xtask quality --audit > ../before.tsv
cargo xtask quality --audit --base 05fd6ff5 --remove-edge yinhe-egui::ui_kit::dialogs > ../history.tsv
cargo xtask quality --audit --base HEAD --remove-edge yinhe-egui::ui_kit::chrome > ../negative.tsv
```

每项开工前用 BASE=$(git rev-parse HEAD)，EDGE 取对应标题中的完整三段名称。提交后执行以下命令，输出名按任务区分。

```sh
cargo xtask quality --audit --base "$BASE" --remove-edge "$EDGE" > "../$BASE.tsv"
cargo xtask quality --base "$BASE"
cargo xtask guard --plan --base "$BASE"
cargo xtask guard --base "$BASE"
```

审计只读已提交的 crates 和 xtask 下 src Rust 文件，排除常规测试路径、部分基准和简单 cfg(test)。用 syn 按包与类型末段名称聚合，包括 trait 实现。接收者方法中直接访问同一 self 字段计为共享一对，分母只含直接访问字段的方法。0/0 表示无证据。共享 docs 等大容器也会提高比例，不代表职责集中。实现文件计数与旧 quality 的简单固有 impl 口径不同。

依赖边按文件路径推断顶层模块，识别显式 crate 和返回根的 super 路径。根文件、动态调用、宏展开、间接重导出、复杂条件编译、同名类型和跨语言调用存在盲区。双向对不含更长环路。--remove-edge 只验证显式边、端点与新增双向对。通过后仍必须复核真实行为和调用路径。
