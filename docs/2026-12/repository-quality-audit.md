# Yinhe 全仓库代码质量审计

审计基点为 7275e33b，日期为 2026-12-29。只读调查，未实施下列建议。数字与路径固定在这个版本。先看决策清单，再查文末的全库底表、结构指标、函数和重复片段索引。

## 结论与顺序

仓库已经有清晰的 crate 边界。26 个工作区包的普通内部依赖共 92 条，无环。最需要处理的是包内的多头决策，尤其是同一条业务规则被两个入口分别实现、界面底层反向依赖应用，以及多个子系统借同一个可变对象传递信息。先减少需要同时改动的位置。

|顺序|独立交付|收益与验收|
|---|---|---|
|0|补 guard 公共 GPU 自测选测|改公共层时计划能点名自身测试和下游入口|
|1|统一导出通道分配、版本读取|每个规则只剩一个实现，保留独立预期数据|
|2|合并 AM 双击和 PR/AR 区域菜单共同行为|两种工具、两个视图都验证，保留差异|
|3|切断设置 UI 反向依赖，缩小 PR 接口|新加类别不用改通用控件，新增编辑状态不用穿过整条绘制链|
|4|桌面主循环、异步任务、历史收尾逐项收敛|一个结果只有一个归属判断，旁观文档不受影响|
|5|移动端、音频、插件按实际改动机会推进|保留实时线程和跨语言边界，不为对称改写|
|暂缓|删除 CPU 渲染、格式兼容、整套 GPU 回归|目前没有足够的替代性证据|

没有证据支持直接承诺净删一万行。最确定的几项重复只涉及几十至数百行量级。跨模块职责收敛有时会增加少量声明。按删除的决策点、调用方和维护位置验收，另报生产、测试、工具行数。不要把本报告、图册、翻译和测试删除计作产品瘦身。

## 先验收 guard

对照 d714db64 至 7275e33b 的七笔提交。实际执行 cargo test -p xtask guard，主测试目标 19 项通过，另一目标 0 项命中、5 项被过滤，后者不贡献证据。cargo xtask guard --plan --base d714db64 识别 30 个变更路径，正确提示当前工作树另有三份文档。另用 f197385c 作历史基点复核 GPU 改动计划。未复跑历史整个执行矩阵、远端 CI 或安装钩子。

**确认有一处覆盖缺口，建议在下一次改公共层前补。** [规则](../../xtask/src/guard/rules.rs) 的 add_gpu_shared 选择 PR、AR、AM 等组，但 [测试目录](../../xtask/src/guard/checks.rs) 中 egui-progressive 只过滤 piano_view::progressive 和 piano_view::gpu_upload。实际历史计划中的 egui 各组也没有 gpu_view::tests、render_context::tests、paint_budget::tests。这意味着接入测试通过仍不能证明公共层本身的恒等放置、通知、纹理代次、预算采样断言执行过。这不妨碍只读审计。

- 为三组建立明确的命中证据，接入现有 add_gpu_shared。分别模拟改动三个文件并检查计划，实际运行时每组各自核对非零。构造其中一组过滤器拼错的反例，不能让其他组代替。核查 immediate_overlay.rs 的通用分支是否包含所需 wgpu 下游。
- xtask 的 guard 模块已有约 5185 行非测试代码，exec.rs 中 execute 跨 434 行。下一次只在现有注册表补规则，不再做第二套路由。将生成命令、执行和判读分开复用时保留超时杀子进程、日志路径、污染快照状态和跳过证据。用临时仓库验证，勿动当前索引。
- 以往记录的 release 下 settings_row_assertion_still_catches_oversized_child 失败本轮未复测。单独确认断言的配置条件，保留 debug 负例和 release 布局正例。guard 自测成功不能证明这项已恢复。

## 第一批值得动手的重复实现

### 1. 导出通道分配有两个权威来源，优先级最高

[CLI midi.rs](../../crates/yinhe-cli/src/midi.rs) 572 行和 [writer.rs](../../crates/yinhe-midi/src/writer.rs) 754 行各有 export_channel_map。两边都遍历 MIDI 轨、为 AP 轨保留原通道、标记 Port A 占用，再为独立轨查找空通道，处理 16 通道耗尽。CLI 在 collect_semantic 中按开关选择映射，写出器在 479 行使用自己的版本。规则漂移会让语义核对与实际文件不一致。

建议由已被 CLI 依赖的 yinhe-midi 持有纯分配逻辑。CLI 保留是否按导出语义核对的选择。**不能让验证只剩同一个函数验证自己**，固定混合轨、非 MIDI 轨、端口 B、通道耗尽、相同通道复用的手算预期，解析实际 SMF 对照。此项涉及公开入口，检查下游。

### 2. AM 铅笔和选择工具各自维护双击事务

[铅笔](../../crates/yinhe-egui/src/piano_view/automation_panel/interaction/pencil.rs) 14 行与 [选择](../../crates/yinhe-egui/src/piano_view/automation_panel/interaction/select.rs) 19 行都是双击后清 AutoDrag 和位移、命中锚点则删除、否则判断曲线和插入位置。重复扫描中这一对最高。只抽双击处理，明确是否消费手势，保留工具特有的单击、拖动和释放逻辑。对照锚点、控制柄、空白、线段、无 lane、双击后移动，检查动作序列和历史条数。不要额外保存一份手势状态。

### 3. 区域菜单是 MIRINAE 扩展前的低风险切入点

[AR](../../crates/yinhe-egui/src/arrange/context_menu.rs) 420 行与 [PR](../../crates/yinhe-egui/src/piano_view/context_menu.rs) 100 行重复构造网格菜单、全局选项及 RegionSetGrid 命令。共用菜单段构造，调用方提供已确定的文档、目标和步长。不要共用命中测试。验证无网格、全局、局部步长、禁用、取消以及菜单打开后切页。未来增加网格项只改一个定义。

### 4. 版本规则在构建期与打包期各写一次

[build.rs](../../crates/yinhe-egui/build.rs) 59 行与 [version.rs](../../xtask/src/version.rs) 45 行都有 workspace_version 与 Git 读取逻辑。优先使用 Cargo 已注入的包版本，先确认继承 workspace 版本的约束；必须共用的纯解析才放到小型无依赖共享源文件。保留 build.rs 的重建跟踪和 xtask 的打包命名。验收版本、Build、短哈希、无 Git 环境与打包名。无需新建版本服务。

### 5. 三类相似代码先保持差异

- sfz/opcodes.rs 的 RegionFields 与 sfz/types.rs 的 SfzRegion 有大量同名字段。前者表达解析和继承，后者供运行期读取。先检查缺省、显式零值、覆盖顺序的转换，不能把 Option 直接带入逐声部热路径。
- audio/live_synth.rs 的 MidiInputMessage 与 midi-io/events.rs 有相同事件形状。先对齐时间戳、端口、溢出和实时队列要求。仅当语义一致才共用载荷，不让音频线程依赖平台设备。
- chrome/menu_actions.rs 与 platform/mod.rs 的动作名相似。检查原生菜单与内部动作的转换，保留平台专有项。两种枚举同名不等于可以整体互换。

## 最需要解耦的桌面代码

### 6. App 接收了过多不同原因的修改

[main_loop.rs](../../crates/yinhe-egui/src/app/main_loop.rs) 的 ui 从 135 行附近延伸 1196 行。App 有 42 个字段，直接访问自身字段的 295 个方法分布在 43 个文件。单纯继续拆 impl 文件难以减少耦合。主循环同时处理启动、欢迎页、播放、MIDI 输入、退出拦截和原生菜单。328 行后进入原生菜单，403 行后有连续 EditAction 转发。已经存在 handle_edit_action，应继续保留这个统一执行点。

先把无条件的一对一命令映射集中在平台边界，保留焦点、弹窗和文本输入拦截。对必须依赖顺序的阶段写明谁消费输入、何时允许换文档。验证同帧打开弹窗与快捷键、退出取消、原生菜单与快捷键一致、启动阶段不执行编辑。避免引入全局事件总线。

### 7. 异步收尾混在每帧轮询里，涉及数据安全

[poll.rs](../../crates/yinhe-egui/src/app/poll.rs) 的 poll_async_operations 跨 537 行。156 行附近处理载入结果与恢复，232 行开始取 save_rx，253 行查目标文档，455 行后处理导出和错误。不同任务拥有不同完成语义，却都可以操作整个 App。建议先收敛保存完成这一支，把发起时文档、历史标记、混音版本和目标路径与该次任务绑定。分离结果归属判定和通知展示，复用现有标记，不新增全局任务中心。验证 A 保存期间切 B、A 再编辑、关闭 A、写失败、撤销后分支，文件内容和脏状态都要核对。这是结构风险，未发现可据此断言的实际丢档。

### 8. PR 参数链让布局、交互、渲染互相知道太多

[piano_view.rs](../../crates/yinhe-egui/src/piano_view.rs) 的 show 有 60 个形参，draw_overlays 与 upload_and_prepare 各 47 个。上游 app/layout/content/views.rs 的 show_pianoroll_split 跨 702 行。show 同时接触绘制器、缓存、预算、渲染线程、视图、自动化和 app::layout::SelHintInfo。修改选区提示都可能穿过 GPU 入口。

按消费方画出实参去向，首先移走只在最终 overlay 使用的应用层提示，传入最小只读显示数据。复用已有视口和帧结果，让 GPU 上传只拿真实输入。不要把 60 个参数装进一个持有所有可变引用的 Context。验收普通和分离窗口、非零原点、AM 开关、键盘与滚动条、Raw 隐藏和 Ghost。目标是减少跨层透传，不能靠克隆模型缩短借用。

### 9. 通用 UI 组件反向依赖业务页面

38 个 dialogs 文件显式引用 ui_kit，反向引用集中在 [settings_page.rs](../../crates/yinhe-egui/src/ui_kit/settings_page.rs)。300 行附近依赖 CATEGORY_KEYS，373 行直接调用 settings::show_search_results。把类别与搜索内容组装交还 settings，ui_kit 保留布局、滚动、尺寸和选中表现。若只有设置页使用，直接把业务部分归还设置目录。widgets/object_popup.rs:46 调用 app::escape::mark_overlay_visible 同样值得检查，但要保留 Esc 优先级。验收窄窗口、搜索切类、焦点和遮罩。避免将循环依赖换成大量回调参数。

## 编辑、模型与持久化

### 10. Document 的字段共享会掩盖实际职责

Document 样本有 201 个方法、31 个文件，只涉及 7 个顶层字段。很多逻辑都写 self.data 或 self.edit，实际操作的是不同子对象。低无交集比例不能证明它们应该集中。重点核对 [arrange_move.rs](../../crates/yinhe-editor-core/src/document/arrange_move.rs) 的 move_selected_arrange，381 行内涉及目标资格、轨道约束和模型变更。把可复用的目标解析与应用拆开，预览和提交复用轨道判定，保留部分阻塞、文件夹跳过、跨轨替换和快速路径。不要物化全选。

[undo.rs](../../crates/yinhe-editor-core/src/document/undo.rs) 已有 finish_history_change 和 undo_with_sync，后者处理区域草稿、快照、不可逆导入、反转再应用。history/apply.rs 在实际执行处产出增量。下一步先列出普通提交、取消、草稿、Undo、Redo 的修订、GPU 增量与音频通知次数。只合并已证明等价的收尾。不能把内部修订提升和外部可见失效一律删成一次，也不能再从动作名称猜增量。用同轨同起点同音高重音、显式空集、旁观轨、净零编辑和连续撤销后拖动验证。

### 11. 共享模型层的修改影响面大

yinhe-types 直接被 16 包使用，传递下游 19。NoteBucket 样本 44 个方法、4 个直接字段、无交集比例约 10%，职责集中。应保护桶查询与写入不变量，避免将 UI 手势和 GPU 资源放进桶。yinhe-core 的 [model.rs](../../crates/yinhe-core/src/model.rs) 既有轨道资格、音频片段双时间坐标、淡入淡出和轨道解析，又有模型主体。先将 226 至 332 行附近的片段时间与淡变计算作为单独的纯计算边界，核对已有调用者是否各自换算，保持原公开入口。检查变速、反向、重叠、零长度。只搬文件而没有减少转换时不做。

### 12. 文件格式与 CLI 服务不同的外部契约

yinhe-yin/src/io.rs 中 save_yin_bytes_inner、save_yin_bytes_with_files_inner 和多个保存入口有不同载荷。先核对哪些入口只是默认参数，哪些承担外部资源打包与写入验证。保留写失败保护、版本检查和副本重开。yinhe-midi 的解析、写出、yinhe-flp 的模式构建与 archive 的解包不宜用统一格式抽象。CLI 的 render_impl 648 行、run_query 526 行、edit.rs 2151 行。先让 CLI 只做参数校验和响应组装，规则逐项归还所属库。必须保留 JSON 字段、错误索引、同 tick 顺序和 CLI 退出码。未做旧格式兼容性实验，不建议移除读写分支。

## 音频、插件与渲染

### 13. 桌面音频入口混合了引擎生命周期与界面显示

[app/audio.rs](../../crates/yinhe-egui/src/app/audio.rs) 的 rebuild_audio_if_needed、poll_audio_spawn、try_adopt_engine、sync_soundfonts_online 与 title_bar_live_status、handle_playback、interpolate_playback_cursor、send_note_previews 共享 App。先把标题栏从生命周期中抽出，仅消费已取得的状态，避免展示时改变后台进度。再比较新建、跨文档接管、在线换音色三条路径对旧结果、准备完成和首次播放的判断。保留 notify_notes_changed 与完整模型变更的工作量差异。验证 A→B→A 晚到、空音色、设备切换、首次发声、停止试听。

### 14. 音频热路径应按实时约束区分

yinhe-audio/src/soft_synth.rs:757 的 run_service_inner 跨 376 行。AudioEngine 的 125 个字段方法分散于 12 个文件。AudioHandle 多个方法各操作独立通道，无共同字段比例 96%，作为消息入口是合理的。优先检查控制消息、准备完成与渲染块边界，别把锁、分配、日志或配置解析放入回调。yinhe-synth 的 CpuVoice 80 字段、render_sub 367 行，包含循环、插值、滤波和包络。不要为降低字段数给每个声部加指针。仅在帧耗时和内存布局有证据时改变结构，测首音、最大复音、释放尾音、underrun 和离线输出差异。

yinhe-mixer 的图处理、yinhe-dsp 的限制器、yinhe-meter 的分析器边界较明确。CLAP 与 VST3 分别保留宿主协议和资源释放顺序。只在两个实现都存在相同的非实时参数转换时复用。插件回调、掉线与状态恢复本轮没有运行验证。

### 15. GPU 不建议再做整体重写

[默认设置](../../crates/yinhe-editor-core/src/audio_settings.rs) 341 行为 use_gpu_cull=false。CPU 路径仍通过 GPU 出图，不能视为废弃。yinhe-wgpu/src/render_thread.rs 负责 RenderJob、指纹和待提交数据继承，GPU cull 则有独立的上传、覆盖和渐进逻辑。当前已共用呈现契约。删除前必须证明不同设备、最高负载和移动端都能替代。默认值不代表用户当前配置。

[renderer.rs](../../crates/yinhe-wgpu/src/renderer.rs) 2562 行，InstanceRenderer 的 90 个字段方法都在此处，约 73% 方法对不共享直接字段。建议先围绕轨道颜色、偏移、行高等上传资源检查谁拥有容量、版本和写入失效。只有形状和生命周期一致才收敛，保留即时层与底图不同的缓冲。pipeline.rs 的 new 跨 712 行，多为声明式配置，优先级低于每帧执行的分支。保留已有 Raw、LOD、文档交接和像素测试。不要用重写算法换行数。

## 移动端和工具

### 16. 跨语言接口需要缩小变化传播

[studio_shell.dart](../../flutter/lib/app/studio_shell.dart) 有 50 个不同相对 import、export 或 part 目标。它汇集 FFI、手势、对话框与系统服务。part 是同库分文件，并不自动建立隔离。先追踪一次手势从 Flutter 到 Rust 的实际写入点，避免 shell 和 Rust 再各自算一遍选区或音符位置。[automation_panel.dart](../../flutter/lib/widgets/automation_panel.dart) 2625 行，523 行附近有选框计时，557 行后有力度笔画、选区同步与多个菜单。优先集中取消时清理和同一手势只提交一次的约束。

[移动预览](../../crates/yinhe-mobile-core/src/edit/preview.rs) 的 refresh_preview 507 行却只有两个参数，依赖被 DragState 与 41 字段 RenderScene 隐藏。先按工具分辨读写集合，将时间与轨道约束交给共用纯函数。yinhe-flutter 负责平台表面、FFI 和帧提交，保留 Android、iOS、OHOS 各自生命周期。检查旋转、失焦、双指取消、切文档和旧 requestId。Flutter 语言目录本身有 11516 行 Dart 文件，需和本地化源比对，不能按业务冗余删除。

### 17. 工程资产与测试

Git 跟踪了 crates/yinhe-egui/target/ui-gallery-wp3 和 crates/yinhe-egui/crates/yinhe-egui/target/ui-gallery-wp4，各 89 文件。先查文档引用和可再生性，有基准意义的迁入明确基准目录，其余在单独提交取消跟踪并修正输出根。删除二进制不会缩小已有 Git 历史。不要动其他会话的本地输出。

yinhe-test-helpers、yinhe-tests、yinhe-bench 先按断言目的归类。只有输入、生产路径和失败信号都相同才合并测试。公共层核心断言保留一份，普通/浮动 AR、多 AM、CPU/GPU 各自保留接线证据。外部设备未测、零用例和合法跳过分别记录。yinhe-theme 的预设表、yinhe-memtrace 的采样统计、平台绑定和文档生成工具需查消费者后处理。未见足够理由仅按长度删除。

## 统计方法与复查限制

- 使用 git ls-files 的跟踪集合，源码与基点一致，TODOS.md 单独取 HEAD，排除未跟踪稿件。物理行含注释、空行，末行无换行也算一行。HTML/CSS、配置、工作流、锁文件与 Markdown 在文本总量内，单列或并入其余文本。生成代码、内嵌着色器和平台胶水没有按内容剥离，产品候选数是近似分类，不等于手写可执行行数。
- 临时离线分析用 syn 2 的 full、visit 和 span-locations，968 份 Rust 文件全部解析成功。按 tests、test、examples、benches、ohosTest、test_support、*_tests 等目录和常见测试、基准文件名，以及三个专用验证包整份计验证。其余文件按 Rust AST 中独立 cfg(test) 或 test 标注的模块、函数、impl、结构体、use 的行区间取并集。复杂 cfg、宏生成、非标准命名的辅助代码可能计入产品。xtask、build.rs 与文档工具剩余部分归工具。底表最长文件取剩余行数，非 Rust 文件亦参与。不要与旧双 crate 特定口径直接相减。
- cargo metadata --no-deps 的普通内部依赖按包去重，含可选和平台声明，不含 dev、build、外部包。出度为依赖数，入度为直接使用者数，传递下游含直接使用者。Flutter 和 docs 的零值表示未进入 Cargo 图。未建立动态 FFI、着色器、插件或全部平台运行时调用图。
- 桌面模块按 src 下首层合并同名目录与文件。对去除已识别测试和整行注释后的显式 crate:: 标记统计不同来源文件。31 对双向引用提示复核方向，非 Rust 编译环。遗漏 super、别名、间接调用，可能含字符串、宏与重导出。Dart 只统计显式相对指令。其他平台语言参与行数和边界审阅，不作同口径字段分析。
- 方法按包和 impl 类型首段分组，只取直接访问 self.field 的方法，计算所有无序方法对中直接字段集合交集为空的比例。忽略纯转发、间接调用和宏内访问，嵌套字段只计顶层，同名类型可能合并。此值是审查线索，不能作内聚性评分。函数跨度包含文档、属性和函数体，形参数含接收者。类型和函数表均列高值样本。
- 重复扫描在非验证 Rust、Dart 源中去行首尾空白，去整行 // 注释及长度不足 5 的行，滑动比较连续十个保留行。窗口重叠、相同模板多次命中都会放大配对数。只作为定位索引，不能解释为可删除行数。
- 全库做结构扫描，人工精读上文涉及的关键入口和部分重复片段。未逐行审阅所有函数，未运行产品、硬件基准或形式化证明。风险与建议不是已复现缺陷。后续每项先保留失败对照或行为等价基线，再独立提交。历史背景见 [工程路线](engineering-quality-roadmap.md) 和 [GPU 连续性](gpu-continuity.md)。

## 全库行数与依赖底表

Git 跟踪 2129 份文件，按 UTF-8 无 NUL 识别文本 1627 份，共 542471 行。其余按二进制或不可解码排除。两个被跟踪的 target 图册目录共 178 个文件，合计 6.4 MiB。

|类型|文件|物理行|
|---|---:|---:|
| rs | 968 | 412090 |
| 其余文本 | 224 | 44599 |
| Markdown | 141 | 37845 |
| dart | 107 | 34304 |
| 网页与样式 | 152 | 7372 |
| wgsl | 2 | 1878 |
| py | 7 | 1192 |
| kt | 1 | 1050 |
| swift | 6 | 1011 |
| ets | 7 | 640 |
| cpp | 1 | 202 |
| kts | 3 | 173 |
| ts | 4 | 69 |
| sh | 1 | 23 |
| h | 2 | 22 |
| rc | 1 | 1 |

源码口径合计 **452655** 行，其中产品候选 294216，测试、样例与基准 148896，工具非测试 9543。

|单元|合计|产品候选|验证|工具|出度|入度|传递下游|最长非验证文件及行数|
|---|---:|---:|---:|---:|---:|---:|---:|---|
|yinhe-egui|184353|124982|59276|95|17|0|0|audio.rs 1553|
|yinhe-editor-core|43415|24588|18827|0|8|5|5|automation_edit.rs 1296|
|flutter|37471|35954|1517|0|0|0|0|automation_panel.dart 2625|
|yinhe-wgpu|34441|19598|14612|231|4|3|3|renderer.rs 2562|
|yinhe-audio|33485|16061|17424|0|9|4|4|soft_synth.rs 1185|
|yinhe-mobile-core|15941|14064|1877|0|10|1|1|edit.rs 1411|
|yinhe-synth|14179|9410|4769|0|2|2|6|cpu_synth.rs 1199|
|yinhe-types|13473|9335|4138|0|0|16|19|note_bucket.rs 1444|
|yinhe-cli|11995|9917|2078|0|7|0|0|edit.rs 2151|
|yinhe-core|11496|6254|5242|0|1|12|12|model.rs 1868|
|xtask|9032|0|1030|8002|0|0|0|exec.rs 1310|
|yinhe-midi|8098|3471|4627|0|3|7|8|writer.rs 1518|
|yinhe-yin|4739|2350|2389|0|4|6|7|io.rs 603|
|yinhe-theme|4452|3247|1205|0|1|5|7|presets.rs 1211|
|yinhe-flutter|4215|4162|53|0|10|0|0|render.rs 602|
|yinhe-vst3|3708|2921|787|0|1|1|1|instance.rs 670|
|yinhe-mixer|3561|2516|1045|0|1|10|13|graph.rs 886|
|yinhe-bench|2674|0|2674|0|7|0|0|—|
|yinhe-tests|2273|0|2273|0|0|0|0|—|
|yinhe-clap|1696|1366|330|0|1|2|5|instance.rs 468|
|yinhe-flp|1684|1148|536|0|2|3|3|events.rs 437|
|yinhe-midi-io|1509|367|1142|0|0|2|5|lib.rs 225|
|docs|1215|0|0|1215|0|0|0|build_redesign_pages.py 520|
|yinhe-memtrace|1060|978|82|0|0|6|11|perf_probe.rs 571|
|yinhe-meter|919|674|245|0|0|1|1|loudness.rs 122|
|yinhe-dsp|846|541|305|0|1|2|5|limiter.rs 144|
|yinhe-archive|474|312|162|0|0|4|6|lib.rs 312|
|yinhe-test-helpers|251|0|251|0|3|0|0|—|

## Rust 内聚性抽样指标

|类型|方法样本|涉及字段|方法对无共同字段|实现文件数|
|---|---:|---:|---:|---:|
|yinhe-egui / App|295|37|40%|43|
|yinhe-editor-core / Document|201|7|25%|31|
|yinhe-audio / AudioEngine|125|12|61%|12|
|yinhe-core / YinModel|92|30|78%|7|
|yinhe-wgpu / InstanceRenderer|90|30|73%|1|
|yinhe-synth / CpuSynth|52|38|77%|3|
|yinhe-core / Selection|51|9|51%|1|
|yinhe-types / PianoRollView|51|9|31%|1|
|yinhe-egui / ProgressiveState|49|25|57%|7|
|yinhe-types / NoteBucket|44|4|10%|1|
|yinhe-mixer / MixerParams|42|7|70%|2|
|yinhe-wgpu / CullState|40|12|53%|5|
|yinhe-synth / CpuVoice|37|72|69%|2|
|yinhe-mixer / MixerGraph|32|4|35%|1|
|yinhe-audio / AudioHandle|28|23|96%|1|
|yinhe-clap / ClapPluginInstance|26|6|28%|1|
|yinhe-egui / Notifications|25|7|50%|2|
|yinhe-audio / AudioRenderer|22|32|6%|5|

## 大函数复核索引

|源码位置|函数|跨度|形参数|
|---|---|---:|---:|
|crates/yinhe-egui/src/app/main_loop.rs:135|ui|1196|3|
|crates/yinhe-egui/src/piano_view/overlay.rs:34|draw_overlays|841|47|
|crates/yinhe-egui/src/piano_view.rs:55|show|820|60|
|crates/yinhe-egui/src/piano_view/region_tool/editing.rs:157|frame|713|19|
|crates/yinhe-wgpu/src/pipeline.rs:113|new|712|4|
|crates/yinhe-egui/src/app/layout/content/views.rs:328|show_pianoroll_split|702|7|
|crates/yinhe-egui/src/widgets/event_rows.rs:155|show|691|13|
|crates/yinhe-cli/src/render.rs:1030|render_impl|648|5|
|crates/yinhe-egui/src/piano_view/pencil.rs:80|pencil_frame|630|15|
|crates/yinhe-egui/src/arrange/view_ui/interaction.rs:13|sel_drag_frame_arrange|605|9|
|crates/yinhe-egui/src/dialogs/settings/theme.rs:320|show_theme_tab|598|3|
|crates/yinhe-egui/src/arrange/view_ui.rs:20|show|593|11|
|crates/yinhe-egui/src/app/dialog_dispatch.rs:12|show_dialogs|541|2|
|crates/yinhe-egui/src/app/poll.rs:9|poll_async_operations|537|2|
|crates/yinhe-cli/src/query.rs:298|run_query|526|2|
|crates/yinhe-mobile-core/src/edit/preview.rs:694|refresh_preview|507|2|
|crates/yinhe-egui/src/chrome/action_bar.rs:72|show_with_top|489|3|
|crates/yinhe-egui/src/piano_view/gpu.rs:118|upload_and_prepare|479|47|
|crates/yinhe-egui/src/chrome/playback_bar.rs:134|show|478|2|
|crates/yinhe-wgpu/src/automation/prepare.rs:314|prepare_with_stats_and_wake|468|24|

## 跨文件重复片段候选

|文件 A 与首次行号|文件 B 与首次行号|相同窗口配对数|
|---|---|---:|
|crates/yinhe-egui/src/piano_view/automation_panel/interaction/pencil.rs:14|crates/yinhe-egui/src/piano_view/automation_panel/interaction/select.rs:19|54|
|crates/yinhe-egui/src/arrange/context_menu.rs:420|crates/yinhe-egui/src/piano_view/context_menu.rs:100|28|
|crates/yinhe-synth/src/sfz/opcodes.rs:20|crates/yinhe-synth/src/sfz/types.rs:135|28|
|crates/yinhe-cli/src/midi.rs:573|crates/yinhe-midi/src/writer.rs:757|22|
|crates/yinhe-egui/src/dialogs/audio_device_switch.rs:81|crates/yinhe-egui/src/dialogs/autosave_recovery.rs:69|19|
|crates/yinhe-egui/build.rs:59|xtask/src/version.rs:45|17|
|crates/yinhe-egui/src/chrome/menu_actions.rs:186|crates/yinhe-egui/src/platform/mod.rs:24|17|
|crates/yinhe-audio/src/live_synth.rs:35|crates/yinhe-midi-io/src/events.rs:10|15|
|crates/yinhe-cli/src/main.rs:159|crates/yinhe-cli/src/snapshot.rs:201|14|
|crates/yinhe-egui/src/app/actions/timeline_menu.rs:506|crates/yinhe-egui/src/widgets/note_popup.rs:92|13|
|crates/yinhe-egui/src/right_panel/info_panel/layers.rs:122|crates/yinhe-egui/src/right_panel/info_panel/layers_mix.rs:112|10|
|crates/yinhe-midi/src/parser.rs:691|crates/yinhe-synth/src/channel_state.rs:69|10|

## 依赖影响地图

每行列出直接普通依赖的工作区包。省略无此类边的包，省去 yinhe- 前缀。

- yinhe-audio → clap, core, dsp, memtrace, midi, midi-io, mixer, synth, types
- yinhe-bench → audio, core, editor-core, flp, midi, types, yin
- yinhe-clap → mixer
- yinhe-cli → core, flp, midi, mixer, synth, types, yin
- yinhe-core → types
- yinhe-dsp → mixer
- yinhe-editor-core → archive, core, memtrace, midi, mixer, theme, types, yin
- yinhe-egui → archive, audio, clap, core, dsp, editor-core, flp, memtrace, meter, midi, midi-io, mixer, theme, types, vst3, wgpu, yin
- yinhe-flp → core, types
- yinhe-flutter → archive, audio, core, editor-core, midi, mobile-core, theme, types, wgpu, yin
- yinhe-midi → core, memtrace, types
- yinhe-mixer → types
- yinhe-mobile-core → archive, audio, core, editor-core, midi, mixer, theme, types, wgpu, yin
- yinhe-synth → mixer, types
- yinhe-test-helpers → core, editor-core, types
- yinhe-theme → types
- yinhe-vst3 → mixer
- yinhe-wgpu → core, memtrace, theme, types
- yinhe-yin → core, memtrace, mixer, types

### 桌面模块双向引用

|A|B|A 引用 B 的文件数|B 引用 A 的文件数|
|---|---|---:|---:|
|dialogs|ui_kit|38|1|
|piano_view|widgets|33|2|
|app|widgets|27|5|
|dialogs|chrome|26|1|
|app|chrome|17|4|
|right_panel|widgets|16|3|
|chrome|ui_kit|14|2|
|piano_view|app|14|8|
|widgets|ui_kit|14|3|
|app|dialogs|13|6|
|arrange|widgets|13|3|
|app|mix|9|4|
|arrange|app|9|5|
|arrange|right_panel|8|1|
|app|file_dialog|7|1|
|mix|chrome|6|1|
|platform|widgets|6|1|
|piano_view|right_panel|5|2|
|widgets|view_interaction|5|1|
|chrome|view_interaction|4|1|
|right_panel|mix|4|1|
|chrome|right_panel|3|2|
|dialogs|mix|3|3|
|gpu_view|render_context|3|1|
|isolated_insert|mix|3|1|
|arrange|piano_view|2|2|
|chrome|piano_view|2|2|
|chrome|welcome|2|1|
|mix|plugin_scan|2|1|
|ui_kit|theme|2|1|
|dialogs|right_panel|1|1|

### 每个单元的静态复核起点

表内统计排除已识别验证区。引用列为源码里直接写出 yinhe_*:: 的文件数，取最常见的一项，含宏文字和注释的可能命中。

|单元|最多直接引用|最大结构体与字段数|最长函数与跨度|
|---|---|---|---|
|yinhe-archive|— 0|Archive 3|extract_all 38|
|yinhe-audio|types 26|AudioRenderer 32|run_service_inner 376|
|yinhe-clap|mixer 3|ClapProcessor 12|process_inner 98|
|yinhe-cli|midi 9|RawSmfStats 19|render_impl 648|
|yinhe-core|types 11|YinModel 32|rescale_ppq_with_progress 210|
|yinhe-dsp|mixer 5|VolumeLimiter 6|limit 50|
|yinhe-editor-core|types 53|AudioSettings 50|move_selected_arrange 381|
|yinhe-egui|editor_core 190|App 42|ui 1196|
|yinhe-flp|core 5|PatternMeta 8|build 139|
|yinhe-flutter|wgpu 4|Target 6|render_frame 247|
|yinhe-memtrace|— 0|Aggregator 23|flush 132|
|yinhe-meter|— 0|SpectrumAnalyzer 11|process 46|
|yinhe-midi-io|— 0|TimedMidiEvent 3|parse_event 55|
|yinhe-midi|core 4|TrackParserSink 15|parse_bytes_with_encoding 232|
|yinhe-mixer|types 3|ChannelChain 14|process_channels 70|
|yinhe-mobile-core|editor_core 20|RenderScene 41|refresh_preview 507|
|yinhe-synth|types 3|CpuVoice 80|render_sub 367|
|yinhe-theme|types 1|ResolvedTheme 68|from_config 230|
|yinhe-types|wgpu 1|AutomationPanelView 11|update_matching_ranges 156|
|yinhe-vst3|mixer 4|Vst3Processor 21|load 99|
|yinhe-wgpu|types 29|Uniforms 45|new 712|
|yinhe-yin|core 9|ProjectFile 20|load_yin_bytes_inner 191|
|docs|— 0|— 0|— 0|
|flutter|— 0|— 0|— 0|
|xtask|— 0|CheckResult 13|execute 434|

## 桌面与移动的模块分布

按 src 或 lib 下一层同名文件和目录合并，列出非验证行数至少 1000 的模块。引用数为不同目标名数量，Rust 取显式 crate:: 首段，Dart 取相对指令的原文，不能横向比较。

|单元|模块|行数|引用目标数|
|---|---|---:|---:|
|yinhe-egui|piano_view|24688|16|
|yinhe-egui|app|21832|25|
|yinhe-egui|dialogs|14278|17|
|yinhe-egui|widgets|13428|13|
|yinhe-egui|chrome|11138|16|
|yinhe-egui|arrange|10096|16|
|yinhe-egui|mix|8023|12|
|yinhe-egui|right_panel|6826|10|
|yinhe-egui|ui_kit|4442|8|
|yinhe-egui|platform|1576|4|
|yinhe-egui|isolated_insert|1501|1|
|yinhe-egui|gpu_view|1104|1|
|yinhe-editor-core|document|12547|16|
|yinhe-editor-core|history|1853|5|
|yinhe-editor-core|audio_settings|1376|6|
|yinhe-wgpu|cull|5285|9|
|yinhe-wgpu|automation|4569|7|
|yinhe-wgpu|renderer|2562|10|
|yinhe-wgpu|pianoroll|1534|1|
|yinhe-wgpu|shader|1302|0|
|yinhe-wgpu|arrangement|1172|2|
|yinhe-audio|spawn|1867|19|
|yinhe-audio|engine_render|1771|11|
|yinhe-audio|audio_renderer|1768|9|
|yinhe-audio|soft_synth|1185|7|
|yinhe-mobile-core|scene|7119|10|
|yinhe-mobile-core|edit|3726|4|
|yinhe-mobile-core|audio|1319|1|
|flutter|l10n|11582|14|
|flutter|app|6062|50|
|flutter|widgets|5439|21|
|flutter|dialogs|4937|12|
|flutter|core|3007|8|
|flutter|main|1884|7|
|flutter|painters|1391|13|
|xtask|guard|5185|1|
