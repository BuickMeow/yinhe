有。而且我这次专门扫描了整个项目中**重复代码、重复状态、重复转换、兜底路径以及职责过多的模块**，发现有几个地方比 GPU 更适合作为第一批瘦身对象。

GPU 的复杂性至少有一部分来自真实的性能需求，而下面有些地方纯粹是同一件事写了好几遍。

# 一、我建议的瘦身优先级

以下行数来自当前源码，部分包含注释和测试。精简潜力是静态审计后的估计，尚未通过实际重构验证。

| 优先级 | 模块 | 当前相关代码规模 | 精简潜力 | 风险 |
|---|---|---:|---|---|
| S | macOS 菜单与操作分发 | 分散在多个文件 | 极高 | 低 |
| S | 快捷键、操作定义、图钉配置 | 2,378 行 | 极高 | 中低 |
| S | PR 渐进渲染调度 | 4,929 行 | 极高 | 高 |
| S | AM 自动化工具交互 | 1,811 行，不含独立测试 | 高 | 中 |
| A | 弹窗调度与生命周期 | 1,325 行以上 | 高 | 中 |
| A | 音频引擎与音色库加载管理 | 1,553 行以上 | 高 | 高 |
| A | PR、AR、AM 右键菜单 | 1,684 行，含测试 | 高 | 中低 |
| A | 浮动窗口管理 | 约 500 行 | 高 | 低 |
| A | WGPU Renderer | 2,558 行以上 | 待深入审计 | 高 |
| B | 桌面主循环 | 1,356 行以上 | 中高 | 中 |
| B | 自动化 GPU Prepare | 1,234 行以上 | 中高 | 高 |
| B | UI Kit 控件 | 1,548 行以上 | 待深入审计 | 中 |

我尤其建议先看前四项。

---

# 二、第一名：macOS 菜单分发

**这里几乎是你最讨厌的那种代码的完美例子。**

你在 AGENTS.md 里写过：

> 有的算法，比如 A 转换到 B 转换到 C，为什么不直接 A 转换到 C？

这里甚至是：

**A → B → A。**

涉及：

- [platform/macos/menu.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/platform/macos/menu.rs:90>)
- [platform/mod.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/platform/mod.rs:11>)
- [app/main_loop.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/app/main_loop.rs:14>)

例如撤销操作，当前结构可以简化表示为：

```rust
EditAction::Undo
    ↓
MenuAction::Undo
    ↓
EditAction::Undo
    ↓
handle_edit_action()
```

而且中间还有一份枚举，专门判断这个动作是不是编辑动作。

现在有：

- 27 个编辑动作逐一转换。
- 17 个文件动作逐一转换。
- 27 个编辑动作再逐一转换回来。
- 另外一份编辑动作列表判断输入框焦点。

光编辑操作转换回去的代码，就写了约 108 行。

实际上完全可以：

```rust
enum MenuAction {
    Edit(EditAction),
    File(FileAction),
    Insert(InsertAction),
}
```

然后：

```rust
match action {
    MenuAction::Edit(action) => {
        self.handle_edit_action(action);
    }
    MenuAction::File(action) => {
        self.handle_file_action(action);
    }
    MenuAction::Insert(action) => {
        self.handle_insert_action(action);
    }
}
```

判断是否为编辑动作：

```rust
matches!(action, MenuAction::Edit(_))
```

更有意思的是，你的 `InsertAction` 已经这么做了。

项目里已经存在正确的设计。

### 我的评价

仅编辑动作映射部分，约 **190 行可以缩减到十几行**。

保留退出、设置、关于、文本框焦点、模态拦截等特殊行为即可。

这是我最推荐第一个动手的地方。

---

# 三、第二名：快捷键、操作定义和图钉

这个地方我感觉已经出现了非常严重的 DRY 问题。

| 文件 | 行数 |
|---|---:|
| [egui/shortcuts.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/shortcuts.rs>) | 520 |
| [editor-core/shortcuts.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-editor-core/src/shortcuts.rs>) | 527 |
| [chrome/menu_actions.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/chrome/menu_actions.rs>) | 965 |
| [audio_settings/top_bar.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-editor-core/src/audio_settings/top_bar.rs>) | 366 |
| 合计 | **2,378** |

还没有算 macOS 菜单和实际执行的分发代码。

## 1. 一个按键定义了三遍

现在 `shortcuts.rs` 里面有：

```rust
const RECORDABLE_KEYS: &[Key] = &[
    Key::A,
    Key::B,
    Key::C,
    ...
];
```

然后：

```rust
match s {
    "A" => Key::A,
    "B" => Key::B,
    "C" => Key::C,
    ...
}
```

然后：

```rust
match key {
    Key::A => "A",
    Key::B => "B",
    Key::C => "C",
    ...
}
```

同一套按键写了三遍。

这部分就占了约 250 行。

完全可以只维护一份表，通过简单的声明生成两个方向的映射和可录制列表。

注意保留原来的持久化键名，不能导致已有用户快捷键配置失效。

## 2. 一个操作也定义了很多遍

以 `FileAction` 为例：

```rust
pub enum FileAction
```

然后分别维护：

```rust
pinned_index()
action_id()
icon()
label_key()
is_enabled()
```

再加上其他地方的：

- 默认快捷键。
- 顶部栏 ID。
- 菜单显示顺序。
- macOS 菜单映射。
- 最终执行分发。

现在每增加一个新动作，就要去多个地方补登记。

这非常容易漏。

### 我建议

为静态操作元数据建立一份权威定义，例如：

```rust
ActionSpec {
    action: EditAction::Undo,
    id: "edit.undo",
    label: "menu.undo",
    icon: ICON_UNDO,
    shortcut: Some(...),
}
```

动态可用性和执行行为仍然放在业务代码里。

不要搞成一个巨大的万能动作系统，也不要为了减少行数引入非常复杂的宏。

原则就是：

**一份事实只需要定义一次。**

我认为这部分整体有机会减少约 30%～50% 的维护代码。

---

# 四、第三名：AM 自动化面板交互

这部分我觉得非常值得重构，尤其你接下来还打算做全 CC 支持。

[automation_panel/interaction](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/piano_view/automation_panel/interaction>)

| 文件 | 行数 |
|---|---:|
| drag.rs | 300 |
| eraser.rs | 74 |
| ghost.rs | 287 |
| hit_test.rs | 320 |
| hover.rs | 117 |
| pencil.rs | 187 |
| select.rs | 386 |
| selection.rs | 140 |
| **合计** | **1,811** |

这里还没有算交互入口和独立测试。

### 我发现了非常具体的重复

对比：

- [pencil.rs:14](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/piano_view/automation_panel/interaction/pencil.rs:14>)
- [select.rs:19](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/piano_view/automation_panel/interaction/select.rs:19>)

这两个文件开头有 **连续 51 行完全相同的逻辑**。

后面还有多段分别为 16、14、16、16 行的相同代码。

包括：

- 双击结束拖拽。
- 双击插入控制点。
- 控制柄命中。
- 曲线路径命中。
- 查找左右事件。
- 拖拽任务初始化。

### 为什么会这样？

因为现在以工具为中心组织交互。

```text
选择工具
 ├── 双击处理
 ├── 命中处理
 ├── 控制柄拖动
 ├── 曲线拖动
 └── 选择逻辑

铅笔工具
 ├── 双击处理
 ├── 命中处理
 ├── 控制柄拖动
 ├── 曲线拖动
 └── 新建逻辑
```

更清爽的方式是以操作行为为中心。

```text
统一命中检测
      ↓
工具决定允许的行为
      ↓
统一手势执行
      ├── 插入
      ├── 选择
      ├── 移动
      ├── 修改控制柄
      └── 删除
```

不同工具只负责决定这个场景下应该触发哪个行为。

这样以后增加新的 CC 类型或者曲线工具，就不会出现修了铅笔工具，却忘了选择工具的情况。

这部分我建议在全 CC 支持之前做。

---

# 五、第四名：PR 和 AR 的右键菜单

- [piano_view/context_menu.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/piano_view/context_menu.rs>)：926 行。
- [arrange/context_menu.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/arrange/context_menu.rs>)：758 行。

其中包含测试，不能把全部行数视为冗余。

但这里我也找到了非常明确的重复。

PR 和 AR 的区域生成子菜单有 **连续 54 行完全相同的代码**。

分别位于：

- [PR 第 100 行](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/piano_view/context_menu.rs:100>)
- [AR 第 420 行](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/arrange/context_menu.rs:420>)

除此之外，还有插入菜单、选区菜单等重复构造逻辑。

你最近在做 MIRINAE 区域模式，这部分以后只会越来越多。

我建议封装公共菜单片段：

```rust
append_selection_actions(...)
append_insert_actions(...)
append_region_actions(...)
append_transform_actions(...)
```

PR 和 AR 负责决定展示哪些片段，保留各自的目标身份、命中判断和可用性。

这应该是一个非常安全的瘦身项目。

---

# 六、第五名：浮动窗口管理

[app/floating.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/app/floating.rs>)

当前分别实现了：

```rust
show_float_arrange()
show_float_pianoroll()
show_float_dock()
show_float_mixer()
show_float_meter()
```

每个函数大约 50～80 行。

而它们都有类似流程：

```text
获取浮动窗口状态
恢复窗口位置与大小
创建 viewport
绘制标题栏
处理关闭按钮
计算内容区域
绘制实际内容
处理所属弹窗
保存窗口位置
关闭窗口
```

真正不同的主要是中间的内容，以及少数窗口专属生命周期。

可以考虑统一为：

```rust
show_floating_window(
    window_kind,
    |app, ui, rect| {
        app.show_mixer(ui, rect);
    },
);
```

这个地方我甚至觉得比 GPU 更适合检验 DeepSeek 的重构能力。

能不能在不引入复杂泛型、不增加新的状态管理器的情况下，把几个重复窗口收敛成一个非常干净的公共框架。

---

# 七、第六名：音频加载与引擎状态管理

这个地方需要慎重，但非常值得处理。

[app/audio.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-egui/src/app/audio.rs>) 已经有 1,553 行以上。

目前发现两个问题。

## 1. 两种音符编辑通知重复

开头第 34～87 行附近，两种通知流程共同进行：

- 检查活动文档。
- 检查布局。
- 检查冻结状态。
- 判断当前引擎。

最后才分别调用完整重载或增量更新。

这些前置判断可以共用。

## 2. 音色库加载存在多套进度管理

现在有三种场景：

- 创建新引擎。
- 跨文档复用引擎。
- 在线更换音色库。

这些地方分别维护音色库加载进度和就绪状态。

而且排查时发现了一处值得关注的潜在竞态。

部分路径目前类似：

```rust
send(SetSoundFonts);

let base = sf_loaded_count();
```

假如音色库加载非常快，在读取 `base` 之前已经完成，那么这次完成数有可能被算进基线。

随后再通过累计值减去基线计算进度，就有可能出现进度无法正常结束的问题。

这是静态分析发现的风险，尚未实际复现。

现有音频引擎已经具有 `generation` 机制，可以考虑让每次音色库加载拥有明确的任务身份，统一统计本轮任务的完成情况。

**这种地方的瘦身还能顺便提高可靠性。**

但我不建议现在直接重写整个音频引擎，尤其你还在推进音频可靠性和 SIMD。

---

# 八、GPU 除了上一轮，还有两个可疑对象

## 1. renderer.rs

[yinhe-wgpu/src/renderer.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-wgpu/src/renderer.rs>)

已有 2,558 行以上。

它目前承担大量职责：

- Uniform 上传。
- 轨道颜色上传。
- 轨道偏移上传。
- 轨道高度上传。
- 选区上传。
- 排除表上传。
- 原始音符上传。
- 曲线上传。
- GPU Cull。
- 渐进绘制。
- 力度摘要。
- 图层管理。
- 绘制统计。

这里存在明显的上帝对象风险。

不过我暂时不会直接给出压缩到多少行的目标，因为 Renderer 本身可能有必要统一管理 GPU 资源。

值得排查的是内部是否存在多套相似的资源更新、有效性检查、上传和提交协议。

## 2. automation/prepare.rs

[yinhe-wgpu/src/automation/prepare.rs](</Users/jieneng/Documents/GitHub/yinhe/crates/yinhe-wgpu/src/automation/prepare.rs>)

已有 1,234 行以上。

你刚刚遇到的力度条消失就和这里的数据身份管理有关。

这个模块同时处理：

- 力度。
- CC。
- Tempo。
- Pitch Bend。
- RPN。
- 幽灵预览。
- 数据指纹。
- 图层失效。
- 摘要选择。
- 旧数据保留。

这里很值得继续深入审计。

我建议在 PR 调度器收敛后，再检查 AM 能否共享部分已经验证过的通用机制。

---

# 九、有些地方看起来很长，但我暂时不建议动

| 模块 | 原因 |
|---|---|
| MIDI writer | MIDI 事件保序、格式兼容和写盘安全有真实复杂度 |
| 工程文件反序列化 | 旧工程兼容逻辑不能随便删 |
| NoteBucket | 亿级音符的数据结构有真实性能约束 |
| SFZ 解析 | 大量 opcode 本身就需要定义 |
| Undo/Redo | 精确身份、可逆性、旁观对象保护优先 |
| 音频实时线程 | 存在严格的实时约束 |
| 字体 fallback | 字符覆盖范围和跨平台兼容有实际需求 |
| 测试代码 | 测试较多通常是好事 |

你不喜欢 fallback，我理解。

但我建议明确区分三种情况：

| 类型 | 举例 | 建议 |
|---|---|---|
| 历史遗留回退 | 新实现已经稳定，旧实现仍然存在 | 删除 |
| 掩盖问题的回退 | 数据不一致就偷偷走另一条绘制路径 | 根治后删除 |
| 必须的兼容处理 | 旧工程、缺失插件、不支持特定 GPU 能力 | 保留必要部分 |

---

# 十、如果我是你，我会这样安排 DeepSeek

我会发起一轮专门的架构瘦身，期间暂停在相关模块上增加新功能。

| 顺序 | 任务 | 目标 |
|---|---|---|
| 01 | macOS 菜单动作 | 消灭 A→B→A |
| 02 | 快捷键定义 | 消灭三份键名表 |
| 03 | 操作元数据 | 单一来源维护静态属性 |
| 04 | PR / AR 右键菜单 | 公共菜单片段只定义一次 |
| 05 | 浮动窗口 | 统一窗口生命周期 |
| 06 | AM 自动化交互 | 消灭铅笔与选择工具重复逻辑 |
| 07 | PR 渐进渲染 | 4,929 行向 1,500 行探索 |
| 08 | AR / AM 渲染 | 统一有效性和调度规则 |
| 09 | 音频加载 | 统一加载任务身份和进度 |
| 10 | 主循环与弹窗 | 拆除过度集中的职责 |

其中 01～05 非常适合先做，能够尽快得到反馈。

---

## 十一、我建议把这段原则写入 AGENTS.md

可以直接交给 DeepSeek：

```markdown
## 架构精简与代码经济性

1. 同一份事实只定义一次。禁止为同一个动作、按键、
   状态或数据身份维护多份人工同步的映射表。

2. 优先消除不必要的中间表示和 A→B→A 转换。

3. 同一种操作具有多种入口时，共用执行逻辑，
   入口只负责收集参数和确定目标。

4. 性能优化优先消除工作量，其次考虑数据结构，
   最后考虑缓存、并行、异步和复杂调度。

5. 引入新的性能路径前，明确现有路径为何不足。
   新路径确认有效后，删除失去存在意义的旧路径。

6. 禁止通过增加兜底路径掩盖数据不一致、
   状态管理错误和生命周期错误。

7. 对确实必要的兼容路径，明确适用条件、
   保留原因和验证方法。

8. 不以拆分文件、压缩格式、复杂宏、过度泛型、
   删除注释或削弱测试实现表面上的代码瘦身。

9. 重构优先减少独立状态、决策分支、重复算法、
   转换次数和需要同步维护的位置。

10. 同一功能出现多套相似状态机时，优先检查
    它们能否由同一个数据模型与执行流程表达。

11. 性能重构必须验证真实工作负载，禁止以降低
    精度、长期显示旧数据或减少必要功能换取提速。

12. 重构完成后报告生产代码净变化、删除的路径、
    减少的状态、保留的复杂性及其理由。
```

---

**我最想强调的是，你追求的清爽利落完全可以成为 Yinhe 的一项长期架构原则。**

对于你这样需要支持一亿音符的软件，简单的数据流、清晰的所有权、统一的执行路径，本身就具备非常大的性能价值。

有时候一个复杂优化带来的 5% 性能收益，可能还不如直接删除一次不必要的数据转换。

而目前我最确定值得动手的三个地方是：

1. **macOS 菜单的 A→B→A。**
2. **快捷键和操作元数据的重复定义。**
3. **PR 渐进渲染日益复杂的调度状态机。**

前两个是明显的代码冗余，第三个则是最值得投入精力重新设计的架构问题。

本轮只进行了静态扫描和源码审计，没有修改代码，也没有干扰正在进行的其他修复。
