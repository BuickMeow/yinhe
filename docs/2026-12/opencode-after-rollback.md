# 回退后验证交接

以下代码块可直接粘贴到 OpenCode。仅完成这轮验证，结束后停止。

```text
你负责 Yinhe 回退后的验证和必要调试。先阅读 AGENTS.md。原 master 的 75abc821 保留在 backup/before-rollback-75abc821。当前工作基点为 819ab66d，保留原重构前七笔。不要重放后续 109 个提交，不推送，不清理 target，不动其他会话的 TODOS.md 和 MIRINAE 草稿。

本轮只验证 0d034a56（主循环把顶部量化快照交给 TopToolbarState::for_frame）和 887aa921（只读 cargo xtask quality --base）。先用 git log 与 diff 核实范围。若有其他会话改动，用本地干净临时克隆验证本次交接提交对应的快照，避免污染；不得自动 stash。若后续有其他提交，不要把它们算进本次。

1. 在干净快照先跑 cargo xtask guard --plan --base 819ab66d，再跑 cargo xtask guard --base 819ab66d。按 AGENTS 补齐未覆盖的 fmt、相关 clippy、bench quick、针对性测试和 cargo xtask app。已覆盖的同版检查不重复。单项测试最多 120 秒。若在临时克隆打包，报告应用的实际路径和 Build。旧版应用可能仍指向回退前版本。

2. 对照 819ab66d 的 app/main_loop.rs，检查顶部工具栏无文档普通模式不显示、自定义模式占位为 AR 1/4 和 PR 1/16、PPQ 480、两个 auto 都维持原 1/16。有工程时核对不同拍号、PPQ、两视图独立缩放、当前与上一次量化、切换工具和文档。AR 禁止 sub-tick，PR 允许。复用现有 top_toolbar 和 action_bar 测试，确认实际命中。缺关键断言才补最小行为用例，不为拆函数增加测试。

3. 对照 cargo xtask quality --base HEAD（变化量应为零）、--base 819ab66d、错误基点（非零退出）。核对质量命令只读已提交 Git 内容，不写工作区。范围为 crates/*/src、xtask/src 的 Rust 和 flutter/lib 的 Dart，含内联测试、翻译和注释。千行标记仅用于显示。简单 impl 统计按包名和类型名合并所在文件，不能测量完整语义耦合。不要把数字当成自动拆分任务，不向 guard 添加长度门槛。

4. 若失败先在相同环境复核基点，仅修复本轮引入且可复现的问题。既有问题单列，不放宽断言。区分通过、失败、受阻、未测。交付测试结果、构建位置、必要修复提交，然后停止。禁止继续拆分长函数、改 GPU、音频、移动端，或另造测试平台。
```
