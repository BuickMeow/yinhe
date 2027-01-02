use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::right_panel_layout::{
    RightPanelLayout, SIDE_POOL_SCHEMA_VERSION, default_hud_layout, default_left_layout,
};

/// 单个底部面板的「浮动窗口」状态（跨会话持久化）。
///
/// 与 `show_*` 停靠开关互斥：`floating = true` 时面板以独立 OS 窗口显示，
/// 停靠形态关闭；`floating = false` 时由 `show_*` 决定停靠/隐藏。
/// 同一面板任意时刻只渲染一份（钢琴卷帘的 GPU 视图只允许单实例）。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FloatPanelState {
    /// 是否以独立窗口形态显示。
    pub floating: bool,
    /// 窗口内区矩形 `[x, y, w, h]`（逻辑像素）；`None` = 使用默认尺寸。
    pub rect: Option<[f32; 4]>,
}

/// 编辑 HUD 吸附的四个角落（相对钢琴卷帘有效绘图区，不含屏幕绝对坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditHudCorner {
    TopLeft,
    #[default]
    TopRight,
    BottomLeft,
    BottomRight,
}

/// 桌面编辑 HUD 的本地 UI 偏好（跨会话持久化，不写进工程）。
///
/// 只保存用户显式选择的位置/固定/折叠/显隐偏好；任务、临时目标、随机种子与
/// 未提交文本不在此结构内。
#[derive(Debug, Clone, PartialEq)]
pub struct EditHudPreferences {
    /// 吸附角落；面板无绝对屏幕坐标，窗口缩放/分离重并后按该角重新定位。
    pub corner: EditHudCorner,
    /// 固定位置：锁定当前角落，禁止通过标题拖动改变；不锁定选区/目标。
    pub fixed: bool,
    /// 收起为角落小图标按钮（不提交、不取消当前任务）；由按钮/菜单展开。
    pub collapsed: bool,
    /// 菜单主动整体隐藏；由视图菜单独立勾选项恢复（恢复时直接展开）。
    pub hidden: bool,
    /// 无目标时显示一行“工程音符”；可在视图菜单关闭（不吞掉主动收起的小按钮）。
    pub show_resting: bool,
    /// HUD 多组布局（持久化业务页；首页/变换/添加是临时导航，不写入）。
    pub groups: RightPanelLayout,
    /// 最近使用（稳定目录身份，最多 6 项；失效项加载时过滤）。
    pub recent_items: Vec<String>,
}

impl Default for EditHudPreferences {
    fn default() -> Self {
        Self {
            corner: EditHudCorner::TopRight,
            fixed: false,
            collapsed: false,
            hidden: false,
            show_resting: true,
            groups: default_hud_layout(),
            recent_items: Vec::new(),
        }
    }
}

impl EditHudPreferences {
    /// 视图菜单/原生菜单切换主动隐藏；恢复显示时直接展开（清除收起态）。
    pub fn set_menu_visible(&mut self, visible: bool) {
        self.hidden = !visible;
        if visible {
            self.collapsed = false;
        }
    }

    /// 显式启动任务：唤出完整控件，取消隐藏与收起。
    pub fn reveal_for_task(&mut self) {
        self.hidden = false;
        self.collapsed = false;
    }
}

/// 旧版眼睛隐藏与新版菜单隐藏使用同一 `hidden` 字段。新格式写入
/// `hud_v2: true` 作为一次迁移标记：旧配置缺此标记且 `hidden=true`
/// 时，一次性迁移为用户主动收起（`collapsed=true, hidden=false`），
/// 避免升级后小按钮消失；更新后的菜单隐藏因带标记会继续保留。
#[derive(Debug, Deserialize)]
struct EditHudPreferencesRaw {
    #[serde(default)]
    corner: EditHudCorner,
    #[serde(default)]
    fixed: bool,
    #[serde(default)]
    collapsed: bool,
    #[serde(default)]
    hidden: bool,
    #[serde(default = "hud_show_resting_default")]
    show_resting: bool,
    #[serde(default)]
    hud_v2: Option<bool>,
    #[serde(default)]
    groups: Option<RightPanelLayout>,
    #[serde(default)]
    recent_items: Option<Vec<String>>,
}

fn hud_show_resting_default() -> bool {
    true
}

impl Serialize for EditHudPreferences {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            corner: &'a EditHudCorner,
            fixed: bool,
            collapsed: bool,
            hidden: bool,
            show_resting: bool,
            hud_v2: bool,
            groups: &'a RightPanelLayout,
            recent_items: &'a Vec<String>,
        }
        Wire {
            corner: &self.corner,
            fixed: self.fixed,
            collapsed: self.collapsed,
            hidden: self.hidden,
            show_resting: self.show_resting,
            hud_v2: true,
            groups: &self.groups,
            recent_items: &self.recent_items,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for EditHudPreferences {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = EditHudPreferencesRaw::deserialize(deserializer)?;
        let _ = raw.hud_v2;
        let mut groups = raw.groups.unwrap_or_else(default_hud_layout);
        groups.sanitize();
        let mut recent_items = Vec::new();
        for id in raw.recent_items.unwrap_or_default() {
            if id.is_empty() || recent_items.iter().any(|x| x == &id) {
                continue;
            }
            recent_items.push(id);
            if recent_items.len() == 6 {
                break;
            }
        }
        let mut prefs = EditHudPreferences {
            corner: raw.corner,
            fixed: raw.fixed,
            collapsed: raw.collapsed,
            hidden: raw.hidden,
            show_resting: raw.show_resting,
            groups,
            recent_items,
        };
        if !raw.hud_v2.unwrap_or(false) && prefs.hidden {
            // 旧版只有眼睛/菜单共用的 hidden；升级后统一恢复为角落小按钮。
            prefs.hidden = false;
            prefs.collapsed = true;
        }
        Ok(prefs)
    }
}

/// 主输出表模块种类。顺序/宽度由用户拖拽调整并持久化。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeterModuleKind {
    Loudness,
    Oscilloscope,
    Spectrum,
    Spectrogram,
    Stereometer,
    Vu,
    Waveform,
}

impl MeterModuleKind {
    pub const ALL: [Self; 7] = [
        Self::Loudness,
        Self::Oscilloscope,
        Self::Spectrum,
        Self::Spectrogram,
        Self::Stereometer,
        Self::Vu,
        Self::Waveform,
    ];
}

/// 一个主输出表模块槽位：种类 + 相对宽度权重。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MeterModuleSlot {
    pub kind: MeterModuleKind,
    /// 相对宽度权重（布局时归一化；不是像素）。
    pub weight: f32,
}

/// 默认主输出表模块：常用的四个；频谱图/波形/VU 从「+」添加。
pub fn default_meter_modules() -> Vec<MeterModuleSlot> {
    vec![
        MeterModuleSlot {
            kind: MeterModuleKind::Loudness,
            weight: 1.15,
        },
        MeterModuleSlot {
            kind: MeterModuleKind::Stereometer,
            weight: 1.0,
        },
        MeterModuleSlot {
            kind: MeterModuleKind::Spectrum,
            weight: 1.6,
        },
        MeterModuleSlot {
            kind: MeterModuleKind::Oscilloscope,
            weight: 1.25,
        },
    ]
}

/// 用户可拖拽调整的布局状态（跨会话持久化）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutSettings {
    pub right_panel_width: f32,
    pub arr_split: f32,
    pub transport_panel_width: f32,
    /// 工程走带视图是否显示（至少一个视图必须开着）。
    #[serde(default = "default_true")]
    pub show_arrange: bool,
    pub show_pianoroll_in_arrange: bool,
    /// 三视图通用底部设备栏是否展开。
    pub show_bottom_dock: bool,
    /// 底部设备栏高度（px）。
    pub bottom_dock_height: f32,
    /// 混音台视图是否显示（可与走带/钢琴卷帘同时开）。
    pub show_mixer_panel: bool,
    /// MIX 视图底部混音台面板高度（px）。仅在 `mix_height_auto == false`
    /// （用户拖拽过分割条）时使用。
    pub mix_height: f32,
    /// 混音台高度是否随通道数量自动扩展。用户拖拽分割条后转为手动，
    /// 双击分割条恢复自动。
    #[serde(default = "default_mix_height_auto")]
    pub mix_height_auto: bool,
    /// 钢琴卷帘浮动窗口（泊出为独立窗口）。
    pub float_pianoroll: FloatPanelState,
    /// 底部设备栏浮动窗口。
    pub float_bottom_dock: FloatPanelState,
    /// 混音台浮动窗口。
    pub float_mixer: FloatPanelState,
    /// 工程走带（ARRANGE 主视图）浮动窗口。
    pub float_arrange: FloatPanelState,
    /// 三视图通用主输出表是否展开。
    pub show_meter_panel: bool,
    /// 主输出表高度（px）。
    pub meter_height: f32,
    /// 主输出表浮动窗口。
    pub float_meter: FloatPanelState,
    /// 主输出表模块顺序与宽度。
    pub meter_modules: Vec<MeterModuleSlot>,
    /// 右栏多栏选项卡布局。
    pub right_panel_layout: RightPanelLayout,
    /// 左右侧栏共用组件池的布局版本：0/缺省 = 旧版左右独立（可能重复）。
    #[serde(default)]
    pub side_pool_layout_version: u8,
    /// 左栏宽度（px）。
    pub left_panel_width: f32,
    /// 左栏是否展开。
    pub left_panel_open: bool,
    /// 左栏多栏选项卡布局（默认图层/事件/历史）。
    pub left_panel_layout: RightPanelLayout,
    /// 桌面编辑 HUD 偏好（角落/固定/折叠/显隐/静息行）。
    #[serde(default)]
    pub edit_hud: EditHudPreferences,
}

/// `mix_height_auto` 的 serde 默认值：旧配置文件没有该字段时默认开启自动高度。
fn default_mix_height_auto() -> bool {
    true
}

/// `show_arrange` 的 serde 默认值：旧配置没有该字段时默认打开走带，
/// 保证升级后仍能看到主视图。
fn default_true() -> bool {
    true
}

impl LayoutSettings {
    /// 至少一个视图（走带 / 钢琴卷帘 / 混音台）开着。
    pub fn any_view(&self) -> bool {
        self.show_arrange || self.show_pianoroll_in_arrange || self.show_mixer_panel
    }

    /// 面板布局迁移与规范化（幂等）：
    /// v0 旧版左右独立布局只迁移一次（补齐旧默认面板）；v1→v2 仅规范化，
    /// 不复活用户主动删除的标签；每次加载都局部修复非法权重/活动下标/重复项。
    pub fn migrate_panel_layout(&mut self) -> bool {
        use crate::right_panel_layout::{
            SIDE_POOL_SCHEMA_VERSION, migrate_side_pools, normalize_side_pools,
        };
        let mut changed = false;
        if self.side_pool_layout_version == 0 {
            changed |=
                migrate_side_pools(&mut self.left_panel_layout, &mut self.right_panel_layout);
            self.side_pool_layout_version = 1;
        }
        if self.side_pool_layout_version < SIDE_POOL_SCHEMA_VERSION {
            let _ = normalize_side_pools(&mut self.left_panel_layout, &mut self.right_panel_layout);
            self.side_pool_layout_version = SIDE_POOL_SCHEMA_VERSION;
            changed = true;
        } else if self.side_pool_layout_version > SIDE_POOL_SCHEMA_VERSION {
            // 来自更新版本：不降级覆盖布局，只做非破坏性规范化，保留能够理解的部分。
            changed |=
                normalize_side_pools(&mut self.left_panel_layout, &mut self.right_panel_layout);
        } else {
            changed |=
                normalize_side_pools(&mut self.left_panel_layout, &mut self.right_panel_layout);
        }
        // HUD 持久化组只做局部修复（未知/重复/非法权重），不补默认标签。
        changed |= self.edit_hud.groups.sanitize();
        changed
    }
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            right_panel_width: 320.0,
            arr_split: 0.3,
            transport_panel_width: 200.0,
            show_arrange: true,
            show_pianoroll_in_arrange: false,
            show_bottom_dock: false,
            bottom_dock_height: 200.0,
            show_mixer_panel: false,
            mix_height: 200.0,
            mix_height_auto: true,
            float_pianoroll: FloatPanelState::default(),
            float_bottom_dock: FloatPanelState::default(),
            float_mixer: FloatPanelState::default(),
            float_arrange: FloatPanelState::default(),
            show_meter_panel: false,
            meter_height: 220.0,
            float_meter: FloatPanelState::default(),
            meter_modules: default_meter_modules(),
            right_panel_layout: RightPanelLayout::default(),
            side_pool_layout_version: SIDE_POOL_SCHEMA_VERSION,
            left_panel_width: 260.0,
            left_panel_open: false,
            left_panel_layout: default_left_layout(),
            edit_hud: EditHudPreferences::default(),
        }
    }
}

#[cfg(test)]
mod meter_layout_tests {
    use super::*;

    #[test]
    fn old_config_gets_default_meter_modules() {
        let v: LayoutSettings = serde_json::from_str("{}").expect("空配置应可读");
        assert_eq!(v.meter_modules, default_meter_modules());
        // 缺字段按旧版（0）读入，触发一次共用组件池迁移；新默认已是 v1。
        assert_eq!(v.side_pool_layout_version, 0);
        assert_eq!(
            LayoutSettings::default().side_pool_layout_version,
            SIDE_POOL_SCHEMA_VERSION
        );
        assert!(!v.show_meter_panel);
        assert!(v.show_arrange, "旧配置缺字段应默认打开走带");
        assert!(v.any_view());
    }

    #[test]
    fn explicitly_empty_meter_layout_is_preserved() {
        let v: LayoutSettings =
            serde_json::from_str(r#"{"meter_modules":[]}"#).expect("空布局应可读");
        assert!(v.meter_modules.is_empty());
    }

    #[test]
    fn edit_hud_preferences_default_for_old_saves_and_roundtrip() {
        // 旧配置缺少 edit_hud 字段：默认右上角、未固定/未折叠/可见/显示静息行。
        let old: LayoutSettings =
            serde_json::from_str(r#"{"right_panel_width":300.0}"#).expect("旧配置应可读");
        assert_eq!(old.edit_hud, EditHudPreferences::default());
        assert_eq!(old.edit_hud.corner, EditHudCorner::TopRight);
        assert!(old.edit_hud.show_resting);

        let custom = EditHudPreferences {
            corner: EditHudCorner::BottomLeft,
            fixed: true,
            collapsed: true,
            hidden: true,
            show_resting: false,
            groups: default_hud_layout(),
            recent_items: vec!["panel.summary".into()],
        };
        let layout = LayoutSettings {
            edit_hud: custom.clone(),
            ..Default::default()
        };
        let text = serde_json::to_string(&layout).expect("序列化");
        let back: LayoutSettings = serde_json::from_str(&text).expect("反序列化");
        assert_eq!(back.edit_hud, custom);
        // 新格式里菜单隐藏保持隐藏，不会被误迁移成收起。
        let hidden_menu: LayoutSettings =
            serde_json::from_str(&serde_json::to_string(&layout).unwrap()).unwrap();
        assert!(hidden_menu.edit_hud.hidden);

        // 旧版（无 hud_v2 标记）hidden=true 来自眼睛/旧菜单：升级后恢复为收起小按钮。
        let legacy: LayoutSettings = serde_json::from_str(
            r#"{"edit_hud":{"corner":"bottom_left","fixed":true,"collapsed":false,"hidden":true,"show_resting":false}}"#,
        )
        .expect("旧配置应可读");
        assert!(!legacy.edit_hud.hidden);
        assert!(legacy.edit_hud.collapsed, "旧隐藏偏好升级为主动收起");
        assert_eq!(legacy.edit_hud.corner, EditHudCorner::BottomLeft);
        assert!(legacy.edit_hud.fixed);
        assert!(!legacy.edit_hud.show_resting);

        let mut menu = EditHudPreferences {
            collapsed: true,
            ..Default::default()
        };
        menu.set_menu_visible(false);
        assert!(menu.hidden);
        menu.set_menu_visible(true);
        assert!(!menu.hidden && !menu.collapsed, "菜单恢复直接展开");
        let mut task = EditHudPreferences {
            collapsed: true,
            ..Default::default()
        };
        task.reveal_for_task();
        assert!(!task.hidden && !task.collapsed);
    }

    #[test]
    fn meter_modules_roundtrip_in_order() {
        let v = LayoutSettings {
            meter_modules: vec![
                MeterModuleSlot {
                    kind: MeterModuleKind::Spectrum,
                    weight: 2.0,
                },
                MeterModuleSlot {
                    kind: MeterModuleKind::Vu,
                    weight: 0.5,
                },
            ],
            ..Default::default()
        };
        let text = serde_json::to_string(&v).expect("序列化");
        let back: LayoutSettings = serde_json::from_str(&text).expect("反序列化");
        assert_eq!(back.meter_modules, v.meter_modules);
    }
}
