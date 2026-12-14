//! 视图 / 面板独立开关。
//!
//! 取代旧的 `ViewMode` 三选一枚举：走带、钢琴卷帘、混音台可以任意组合，
//! 辅助面板（设备链、主输出表）也各自独立。唯一约束是三个视图至少留一个。

use crate::app::App;
use crate::app::layout_state::LayoutHost;

/// 用户可切换的视图/面板。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ViewSwitch {
    Arrange,
    Pianoroll,
    Mixer,
    Dock,
    Meter,
}

/// 五个开关的纯状态快照。
///
/// `App::set_view_switch` 读写布局字段时经过这里，开关约束可以脱离
/// GPU/文档单独测试。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct ViewSwitches {
    pub arrange: bool,
    pub pianoroll: bool,
    pub mixer: bool,
    pub dock: bool,
    pub meter: bool,
}

impl ViewSwitches {
    /// 至少一个视图（走带 / 钢琴卷帘 / 混音台）开着。
    pub(crate) fn any_view(&self) -> bool {
        self.arrange || self.pianoroll || self.mixer
    }

    /// 设置开关。视图关掉最后一个时忽略（返回 false）；辅助面板随便关。
    pub(crate) fn set(&mut self, s: ViewSwitch, on: bool) -> bool {
        if !on {
            let is_last_view = match s {
                ViewSwitch::Arrange => !self.pianoroll && !self.mixer,
                ViewSwitch::Pianoroll => !self.arrange && !self.mixer,
                ViewSwitch::Mixer => !self.arrange && !self.pianoroll,
                ViewSwitch::Dock | ViewSwitch::Meter => false,
            };
            if is_last_view {
                return false;
            }
        }
        let slot = match s {
            ViewSwitch::Arrange => &mut self.arrange,
            ViewSwitch::Pianoroll => &mut self.pianoroll,
            ViewSwitch::Mixer => &mut self.mixer,
            ViewSwitch::Dock => &mut self.dock,
            ViewSwitch::Meter => &mut self.meter,
        };
        *slot = on;
        true
    }
}

impl LayoutHost {
    /// 当前五个开关的快照。
    pub(crate) fn view_switches(&self) -> ViewSwitches {
        ViewSwitches {
            arrange: self.show_arrange,
            pianoroll: self.show_pianoroll_in_arrange,
            mixer: self.show_mixer_panel,
            dock: self.show_bottom_dock,
            meter: self.show_meter_panel,
        }
    }

    /// 应用开关快照。只回写五个布尔字段，不动浮动状态与尺寸。
    fn apply_view_switches(&mut self, sw: ViewSwitches) {
        self.show_arrange = sw.arrange;
        self.show_pianoroll_in_arrange = sw.pianoroll;
        self.show_mixer_panel = sw.mixer;
        self.show_bottom_dock = sw.dock;
        self.show_meter_panel = sw.meter;
    }

    /// 设置单个开关，返回是否真的改了。
    pub(crate) fn set_view_switch(&mut self, s: ViewSwitch, on: bool) -> bool {
        let mut sw = self.view_switches();
        if !sw.set(s, on) {
            return false;
        }
        self.apply_view_switches(sw);
        true
    }

    /// 至少一个视图（走带 / 钢琴卷帘 / 混音台）开着。
    pub(crate) fn any_view(&self) -> bool {
        self.view_switches().any_view()
    }
}

impl App {
    /// 当前开关状态（泊出的面板也显示为激活，避免图标与窗口状态不一致）。
    ///
    /// 播放栏目前直接用只读快照 `PlaybackViewState`，这里保留给其它入口。
    #[allow(dead_code)]
    pub(crate) fn view_switch_on(&self, s: ViewSwitch) -> bool {
        match s {
            ViewSwitch::Arrange => self.layout.show_arrange || self.layout.float_arrange,
            ViewSwitch::Pianoroll => {
                self.layout.show_pianoroll_in_arrange || self.layout.float_pianoroll
            }
            ViewSwitch::Mixer => self.layout.show_mixer_panel || self.layout.float_mixer,
            ViewSwitch::Dock => self.layout.show_bottom_dock || self.layout.float_bottom_dock,
            ViewSwitch::Meter => self.layout.show_meter_panel || self.layout.float_meter,
        }
    }

    /// 设置开关。Arrange/Pianoroll/Mixer 是视图：关掉最后一个时忽略；
    /// Dock/Meter 是辅助面板，随便关。返回是否真的改了。
    pub(crate) fn set_view_switch(&mut self, s: ViewSwitch, on: bool) -> bool {
        if !self.layout.set_view_switch(s, on) {
            return false;
        }
        self.layout_needs_save = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(arrange: bool, pianoroll: bool, mixer: bool) -> ViewSwitches {
        ViewSwitches {
            arrange,
            pianoroll,
            mixer,
            ..Default::default()
        }
    }

    /// 关掉最后一个视图被忽略：返回 false，标志不变。
    #[test]
    fn closing_last_view_is_ignored() {
        let mut sw = flags(true, false, false);
        assert!(!sw.set(ViewSwitch::Arrange, false), "最后一个视图不能关");
        assert!(sw.arrange, "忽略后走带仍应开着");

        let mut sw = flags(false, true, false);
        assert!(!sw.set(ViewSwitch::Pianoroll, false));
        assert!(sw.pianoroll);

        let mut sw = flags(false, false, true);
        assert!(!sw.set(ViewSwitch::Mixer, false));
        assert!(sw.mixer);
    }

    /// 还有别的视图开着时，关任意一个都生效。
    #[test]
    fn closing_view_with_another_open_works() {
        let mut sw = flags(true, true, false);
        assert!(sw.set(ViewSwitch::Arrange, false));
        assert_eq!(sw, flags(false, true, false));

        let mut sw = flags(true, false, true);
        assert!(sw.set(ViewSwitch::Mixer, false));
        assert_eq!(sw, flags(true, false, false));
    }

    /// Dock / Meter 是辅助面板，不受“最后一个视图”约束。
    #[test]
    fn dock_and_meter_can_always_turn_off() {
        let mut sw = flags(true, false, false);
        sw.dock = true;
        sw.meter = true;
        assert!(sw.set(ViewSwitch::Dock, false));
        assert!(sw.set(ViewSwitch::Meter, false));
        assert!(sw.arrange, "辅助面板开关不应影响视图");
    }

    /// 打开开关永远生效。
    #[test]
    fn turning_on_always_works() {
        let mut sw = flags(true, false, false);
        assert!(sw.set(ViewSwitch::Mixer, true));
        assert!(sw.set(ViewSwitch::Dock, true));
        assert!(sw.mixer && sw.dock);
    }

    /// `LayoutHost::set_view_switch`：关最后一个视图返回 false 且字段不变。
    #[test]
    fn layout_host_ignores_closing_last_view() {
        let mut host = test_host();
        host.show_arrange = true;
        host.show_pianoroll_in_arrange = false;
        host.show_mixer_panel = false;
        assert!(!host.set_view_switch(ViewSwitch::Arrange, false));
        assert!(host.show_arrange, "忽略后走带仍应开着");
        assert!(
            host.set_view_switch(ViewSwitch::Dock, false),
            "辅助面板可关"
        );
    }

    fn test_host() -> LayoutHost {
        LayoutHost {
            transport_panel_width: 200.0,
            arr_split: 0.3,
            tab_scroll_offset: 0.0,
            right_panel_width: 320.0,
            right_tab: None,
            right_panel_layout: Default::default(),
            info_content: None,
            float_panel: None,
            show_arrange: true,
            show_pianoroll_in_arrange: false,
            show_bottom_dock: false,
            bottom_dock_height: 200.0,
            show_mixer_panel: false,
            mix_height: 200.0,
            mix_height_auto: true,
            show_meter_panel: false,
            meter_height: 220.0,
            meter_panel: Default::default(),
            float_pianoroll: false,
            float_bottom_dock: false,
            float_mixer: false,
            float_meter: false,
            float_arrange: false,
            float_rects: Default::default(),
        }
    }
}
