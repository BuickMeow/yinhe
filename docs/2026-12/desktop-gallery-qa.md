# yinhe 桌面全自动截图与分析流程

适用范围为桌面端 egui 界面。入口在 [app/gallery.rs](../../crates/yinhe-egui/src/app/gallery.rs)，设计验收参考 [桌面界面设计规范](desktop-design-language.md)。

## 一次运行

在仓库根目录执行。需要可用的 wgpu 图形设备、系统中文字体和项目 Rust 工具链。macOS 使用 Metal。使用调试构建以保留 egui 的 ID 冲突诊断。先完成编译，再限制单项测试时间。

```sh
cargo test -p yinhe-egui --bin yinhe-egui --no-run &&
timeout 119 cargo test -p yinhe-egui --bin yinhe-egui app::gallery::desktop_gallery -- --ignored --exact --nocapture
```

`timeout` 来自 GNU coreutils。没有该工具的 CI 可给测试步骤设置等效时限。只有命令成功且显示一个用例通过，才采用本轮产物。macOS 可执行 `open target/ui-gallery/index.html`，其他系统用浏览器打开同一文件。点击缩略图查看 PNG 原图。分享时将 HTML 和同目录的 PNG 一起打包。

该用例显式忽略，普通测试不启动 GPU 图册。单独运行可以避免多测试并发修改本地化和主题。输出在构建目录，下一轮同名图片会覆盖。需要对比时先复制整份目录，记录提交号、系统、字体、缩放和显卡。测试失败可能留下旧索引或部分新图，移除场景也可能留下旧文件，按当轮成功生成的索引读取。

## 验收矩阵开关

以上命令默认生成中文、100% 缩放、单栏右栏、深浅两套的基准图册。验收矩阵通过环境变量切换，产物用 `YINHE_GALLERY_OUT` 指向独立目录（相对路径以 `crates/yinhe-egui` 为当前目录），避免覆盖基准：

- `YINHE_GALLERY_LOCALE=en-US`：英文界面（任意 `locales/` 中的语言代码）。
- `YINHE_GALLERY_UI_SCALE=1.25` / `1.5`：逻辑尺寸除以缩放再还原像素密度，模拟同物理窗口下的 UI 缩放。
- `YINHE_GALLERY_NARROW=1`：右栏面板 300×560、弹窗约 85% 收口。
- `YINHE_GALLERY_PANELS=three`：`PanelKind::ALL` 每个面板用例按右栏三分栏渲染（三块同类型面板纵向堆叠，窗口仍为 340×620），用于检查多栏密度与滚动隔离。

## 自动覆盖清单

| 来源 | 每套主题 | 当前场景 |
| --- | ---: | --- |
| `DemoDialog::ALL` | 31 | 所有已登记演示弹窗，含阻塞错误、设备、归档、插件、会话、音频模式确认、MIDI 预检与轨道分析窗口 |
| `PanelKind::ALL` | 8 | 音轨、通道、事件、图层、历史、音轨统计、歌曲统计、选框统计 |
| `CATEGORY_KEYS` | 11 | 所有设置分类的首屏 |
| `Gallery`、`GalleryEnd` | 2 | 搜索 dialogs 后的首屏和滚动到底、悬停工程设置 |

默认中文，深浅主题各 52 张，共 104 张。文件名由主题、场景类型和枚举名或分类编号组成，例如 `Light-Dialog-TrackAnalysisResult.png`。只有已登记的演示窗口会自动加入，原生文件选择器、系统菜单、插件自带编辑器和独立工作区浮窗不在此清单。

## 渲染与分析是怎样完成的

1. 用 egui_kittest 创建独立的 eframe 测试上下文和 wgpu 渲染器。以默认设置启动，注入演示设备与采样率，跳过用户配置加载、启动参数和原生菜单初始化。
2. 创建临时工程，写入四个音符和编辑历史，选择音轨。选框统计和批处理额外执行全选。真实面板从模型读取数据，避免只有空状态。
3. 弹窗走已有演示请求和显示回调。测试渲染器按 viewport 声明的逻辑尺寸绘制窗口内容，右栏使用 340 × 620 的单栏布局。推进四帧，让字体和布局稳定。
4. 对列表末尾用例发送滚轮事件，等待滚动，检查“批处理”可见。由文字绘制坐标计算“导出压缩 MIDI → 工程设置 → 音色库”两段间距，默认各为 28。将鼠标移到工程设置上再截图。
5. 检查最终帧顶层文本中 egui 的 widget 和 ScrollArea 重复 ID 诊断，检查渲染结果是否为纯色，写入 PNG 和带中文标题、实际尺寸的 HTML 索引。冲突汇总后使测试失败。
6. 对视觉问题另写几何或交互断言，普通测试就能复现。单次像素差异可能来自时间、光标、扫描动画、内存统计和字体栅格化，禁止据此自动批准或拒绝设计。

## 如何从一次失败追到根因

| 现象 | 先检查 | 回归位置 |
| --- | --- | --- |
| 有一行突然变矮，后面整体偏移 | 单行是否读取了剩余高度。对比行矩形高度、相邻行起点和裁剪矩形 | `clipped_menu_items_keep_their_height_and_pitch` 与 GalleryEnd |
| 多行出现同一红色 ID | 连续 Strip 是否复用列作用域，键帽是否用同名文字做 ID | `adjacent_rows_have_distinct_cell_ids`、快捷键截图 |
| 切换到统计面板就 panic | 指挥轨没有常规 MIDI 通道，检查模型通道与显示编号转换 | `conductor_summary_has_no_program` |
| 设备变化后打开音频设置失败 | 当前采样率可能不在枚举结果中，不能通过改写用户配置消除断言 | `unavailable_sample_rate_keeps_saved_value` |
| 纯色、找不到窗口或图像异常 | 查最后一条“绘制”日志、窗口打开条件、Profile、所需工程数据、字体与 GPU | 对目标场景增加可见标题或关键控件断言 |

## 新增页面与合入检查

- 新弹窗补演示枚举、ALL、标题映射、打开动作与必要的数据准备。走独立 overlay 的窗口也要在 Preview 中调用对应渲染入口。
- 新右栏加入 PanelKind 的有效枚举清单。面板依赖选择、历史或特定视图时，给它设置真实前置状态。
- 新设置页同步分类键、导航分组和渲染分发。新增主题或缩放场景要让文件名唯一。
- 运行 `cargo fmt -p yinhe-egui`、`cargo clippy -p yinhe-egui --bin yinhe-egui --tests`、`timeout 119 cargo test -p yinhe-egui --bin yinhe-egui`，再单独跑图册，最后 `cargo xtask app`。
- 人工或视觉模型对照两套图册核查文字截断、对比度、留白和控件中心线。当前自动检查无法保证美观，也不能识别所有非空但画错内容的界面。需要实机另验多屏定位、原生焦点、不同 DPI、滚动过程和系统辅助功能。
