//! 通道默认鼓属性 / 当前有效设备映射的共享显示文本与定位目标。

use rust_i18n::t;
use yinhe_core::channel_drum::{ChannelDrumMap, ChannelDrumSourceKind, ChannelDrumView};
use yinhe_types::midi_interpret::DeviceMode;

/// 点击当前状态来源时交给 App 的 SysEx 定位请求。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DrumLocate {
    pub track: u16,
    pub tick: u32,
    pub sysex_id: u32,
}

pub(crate) fn map_name(map: ChannelDrumMap) -> String {
    match map {
        ChannelDrumMap::Off => t!("track.drum_map_off").to_string(),
        ChannelDrumMap::Map1 => t!("track.drum_map_1").to_string(),
        ChannelDrumMap::Map2 => t!("track.drum_map_2").to_string(),
    }
}

pub(crate) fn mode_name(mode: DeviceMode) -> &'static str {
    match mode {
        DeviceMode::Gm => "GM",
        DeviceMode::Gs => "GS",
        DeviceMode::Xg => "XG",
    }
}

pub(crate) fn current_text(view: &ChannelDrumView) -> String {
    format!("{} · {}", map_name(view.current_map), mode_name(view.mode))
}

pub(crate) fn source_text(view: &ChannelDrumView) -> String {
    let label = match view.source.kind {
        ChannelDrumSourceKind::Convention => t!("track.drum_source_convention").to_string(),
        ChannelDrumSourceKind::UserDefault => t!("track.drum_source_user").to_string(),
        ChannelDrumSourceKind::DeviceReset => t!("track.drum_source_reset").to_string(),
        ChannelDrumSourceKind::RhythmPart => t!("track.drum_source_rhythm").to_string(),
    };
    match (view.source.track, view.source.tick) {
        (Some(track), Some(tick)) => format!("{label} · T{track:02} @ {tick}"),
        _ => label,
    }
}

pub(crate) fn hover_text(view: &ChannelDrumView) -> String {
    let mut text = format!("{} {}", t!("track.drum_current"), current_text(view));
    text.push_str(" · ");
    text.push_str(&source_text(view));
    if view.current_map.is_drum() {
        text.push_str(" · ");
        text.push_str(t!("track.drum_capability_single_bank").as_ref());
    }
    if locate_of(view).is_some() {
        text.push_str(" · ");
        text.push_str(t!("track.drum_locate").as_ref());
    }
    text
}

pub(crate) fn locate_of(view: &ChannelDrumView) -> Option<DrumLocate> {
    Some(DrumLocate {
        track: view.source.track?,
        tick: view.source.tick?,
        sysex_id: view.source.sysex_id?,
    })
}

/// 默认开关显示值：跟随设备（None）显示关，只有显式覆盖才显示开。
pub(crate) fn default_switch(view: &ChannelDrumView) -> bool {
    view.default_override.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_core::channel_drum::{ChannelDrumSource, ChannelDrumSourceKind};

    fn view() -> ChannelDrumView {
        ChannelDrumView {
            default_override: None,
            current_map: ChannelDrumMap::Off,
            mode: DeviceMode::Gm,
            source: ChannelDrumSource {
                kind: ChannelDrumSourceKind::Convention,
                track: None,
                sysex_id: None,
                tick: None,
            },
        }
    }

    #[test]
    fn current_value_does_not_repeat_row_label() {
        let v = view();
        let current = current_text(&v);
        assert_eq!(current, format!("{} · {}", map_name(v.current_map), "GM"));
        let label = t!("track.drum_current");
        assert!(
            !current.starts_with(label.as_ref()),
            "只读值不应自带字段标题：{current}"
        );
    }

    #[test]
    fn hover_prefixes_current_label_once() {
        let v = view();
        let label = t!("track.drum_current");
        let hover = hover_text(&v);
        let prefix = format!("{} {}", label, current_text(&v));
        assert!(hover.starts_with(&prefix), "hover={hover} prefix={prefix}");
        assert_eq!(hover.matches(label.as_ref()).count(), 1, "hover={hover}");
    }
}
