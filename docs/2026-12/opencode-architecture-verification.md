# DeepSeek 长程任务 · 只验证架构检查与选区竞态

## 直接粘贴到 OpenCode Goal

在 Yinhe 仓库阅读 AGENTS.md 和 docs/2026-12/opencode-architecture-verification.md，严格执行该文档 A 至 D，默认 4 小时上限，允许提前完成。你是独立验证者，Codex 负责 xtask、架构规则与正式修复。你的交付仅为一份有证据的报告。不得改主工作树、正式源码、测试、CI、xtask、依赖、配置、基线，不提交、不推送、不清理用户 target。仅在自己新建的临时克隆内做可还原的验证实验。先锁定 9dc7a442..0b4b5c31，后续 HEAD 不自动纳入。先验证 guard 选测与架构正反例，再定位移动端后台选区间歇超时，检查 --tests 是否重复运行 lib 并因失败漏掉真正的集成测试。每阶段写入报告，恢复上下文时重读本文和报告，禁止扩展目标、按长度拆函数、重跑到全绿或降低断言。缺环境就记录并转下一项。只在已明确指定 8 小时时执行 E。最终返回报告绝对路径、已证实的问题、未测范围与建议由 Codex 修改的位置。完成即停。

## 边界和现场

- 以开始时间计算墙钟上限。3 小时版做 A 至 D 的最小集合，4 小时版补齐对照，8 小时版加 E。留出最后 20 分钟整理证据。无需耗满时间。单项测试 120 秒超时即失败，记录退出码和最后日志，不扩大时限。
- 用 mktemp 建独立任务目录，报告放在该目录下的 report.md，源码放子目录 repo。用 git clone --shared 从本地仓库克隆并 detached 到指定提交，避免复制用户工程和 target。仅在克隆内操作，隔离构建目录。核实目录、提交、磁盘余量，空间不足时优先已有报告与定向验证。不得操作正在运行的 Yinhe、用户设置和真实工程。结束只清理自己创建的构建产物，保留报告、必要日志和临时探针补丁。
- 可读现场报告位于 /tmp/yinhe-arch.KrbU3d/target/guard/run-1798627875-24363。该目录可能已失效，不依赖它完成任务。首次沙箱运行拿不到 GPU，后一次使用本机 GPU 后，唯一失败组为 mobile-tests。mobile-lib 同轮 41 通过，而 mobile-tests 在同名单测失败。另三轮单测出现两次通过一次失败。不能由此断定根因、移动端产品故障或改动引入回归。
- 每阶段及每 30 分钟更新 report.md。固定写当前阶段、提交、已完成证据、下一项、累计耗时。每个实验记命令、参数、真实执行用例数、失败次数/总次数、耗时和日志相对路径。长日志存文件，只读失败附近和结果行。相同假设两次实验无新增信息即停，预先规定的重复采样作为一次实验。禁止另外开任务或为消耗时间继续扫描。

## A　校验范围和选测

1. 核实四笔提交，检查变更仅涉及架构测试、依赖声明、guard、quality、CI 与文档。读 architecture-checks.md。先执行 cargo xtask guard --plan --base 9dc7a442。确认目标、必需组 architecture、egui-save、guard-self-test、bench-quick，记录 mobile-lib 与 mobile-tests 的真实命令。
2. 在干净克隆执行一次 cargo xtask guard --base 9dc7a442。若上述同提交完整报告可读且快照一致，可直接复核它，避免重复大构建。逐项记录失败、受阻、条件未测。查 egui-save 日志，四个 app::pending_action_tests 都必须实际执行。核实 editor profile 会执行 architecture。不要把 --plan 当作测试。
3. 用 cargo xtask quality --base HEAD 验证零增量，用 --base 05fd6ff5 验证 App 实现位置 44 → 51。核实只读和错误基点失败。不要拿行数判断耦合程度。

## B　架构规则对照

每次只动临时克隆一个位置，保存原文并在 finally 恢复，检查 git diff 和未跟踪文件。单跑 cargo test --locked -p yinhe-test-helpers --test architecture。先确认 3 个测试通过。不要以 Rust 编译失败、Cargo 解析失败代替架构断言失败。

- 反例一，在 gpu_view.rs 加入 use crate::{app as wrong};，应指明 gpu_view.rs → crate::app。
- 反例二，在 ui_kit.rs 临时内联模块里经 super::super::dialogs 反向导入，确认被拒。正例用同路径注释、字符串和合法同层引用，不应报错。
- 4 小时版补做依赖方向反例。在临时克隆选一个不被测试二进制依赖的受保护包，用本地已锁定依赖构造正常、无环的反向引用，必要时仅在克隆离线刷新锁文件，实验后恢复。若无法做到无环且无新增下载，标为受阻。
- 所有实验恢复后重新跑正例。若发现漏报，给最短源片段、预期与实际。不要扩写扫描器。

## C　定位移动端选区单测超时

目标为 yinhe-mobile-core 的 selection_materializer::tests::pending_materialization_does_not_override_new_explicit_selection。先看 selection_materializer.rs 的 GENERATION、RESULT、schedule、invalidate、apply_pending，追到并发测试的真实调用者。全局状态竞争仅是待验证假设。

1. 在目标提交分三组，单独运行目标测试、整个 lib 单线程、整个 lib 默认并行。每组预定 5 轮，4 小时版 10 轮，任何单次超过 120 秒终止该组。复用同一测试二进制，固定工作目录和环境，记录线程数、每轮结果和失败行。单线程通过不构成修复。
2. 检查 --lib 和 --tests 的实际二进制清单、用例交集与执行顺序。用 cargo test -p yinhe-mobile-core --test <实际集成目标> 分别验证被提前截断的目标，独立列账。不要修改 guard，也不得把补跑冒充 guard 通过。
3. 在 9dc7a442 的独立快照上用相同命令复测能触发的组，至少 5 轮。检查两端相关源码与编译依赖差异。若基点无法复现，写明样本限制。
4. 若发生超时，优先用测试名过滤器缩小并发组合。必要时仅在临时克隆加入可回收的测试探针，记录测试名、线程、generation 和结果槽写入、取走、失效的时序。不要打印音符或循环轮询日志。区分任务未启动、被其他调用失效、被抢先消费和真正执行慢。探针改变时序须注明。不要改超时、串行化整个套件、改生产调度或用 sleep 掩盖竞态。

## D　交付和停止

按已证实、仅怀疑、未测分栏。分别给架构检查、选测、移动端竞态、集成测试覆盖结论。每个问题最多一条首选建议，写明责任位置、最小失败样例、应保留的断言和修后验证命令。核实主树未被本任务修改。最终消息不超过 500 字。报告写完即停止，禁止自行进入修复。

## E　仅 8 小时版追加

只在前述证据仍不足时做。用已定位的两个测试进行并发对照，在临时副本以同步屏障构造一次可重复交错，检验旧任务是否能覆盖新结果或被其他场景消费。另逐个模拟修改 app/poll_save.rs、app/document_switch.rs、render_context.rs 并运行 guard --plan，核对现有测试过滤器是否真的覆盖保存关闭、文档切换以及 PR/AR/AM。每个入口最多报告一个有源码证据的缺口。不要扩展到全仓扫描或架构重写。
