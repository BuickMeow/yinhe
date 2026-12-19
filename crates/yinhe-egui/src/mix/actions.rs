//! 混音台交互动作：一帧内 strip 收集，渲染后统一应用。

use eframe::egui;
use rust_i18n::t;
use yinhe_audio::InsertTarget;
use yinhe_mixer::{MasterParams, StripParams};
use yinhe_types::ChannelId;

use super::{App, PluginEntry, assign_instrument_plugin, insert_refs, start_plugin_scan};

/// 一帧内 strip 交互产出的动作（渲染完统一应用，避开借用冲突）。
pub(crate) enum MixAction {
    /// 点击通道卡片上被控件占用的区域（如电平表）：仍然选中该通道。
    SelectChannel {
        channel: ChannelId,
    },
    /// 更新任意混音节点（AP 通道 / 音频 / 每轨 LC）的 strip 参数。
    SetNodeStrip {
        node: ChannelId,
        params: StripParams,
    },
    /// 左键切换通道静音位。
    ToggleChannelMute {
        node: ChannelId,
    },
    /// 右键在通道组内独占（只留该通道发声 / 唯一发声时全部解除静音）。
    SoloChannel {
        node: ChannelId,
    },
    SetMaster {
        params: MasterParams,
    },
    AddInsert {
        target: InsertTarget,
        plugin: PluginEntry,
    },
    /// 缺失插件重新定位：把新插件写回原槽位（保留顺序与旁通）。
    RelocateInsert {
        target: InsertTarget,
        slot: usize,
        plugin: PluginEntry,
    },
    /// C 的任意通道发送（dB 旋钮）。
    SetChannelSend {
        source: ChannelId,
        target: ChannelId,
        amount: f32,
        pre_fader: bool,
    },
    /// 给任意混音节点添加 MixerGain 自动化 lane。
    AddMixerGainAutomation {
        channel: ChannelId,
    },
    /// 给任意混音节点添加 MixerPan 自动化 lane。
    AddMixerPanAutomation {
        channel: ChannelId,
    },
    /// 冻结一条 LC（离线渲染整条时间轴）。
    FreezeChannel {
        channel: ChannelId,
    },
    /// 解除某节点的冻结。
    UnfreezeChannel {
        node: yinhe_types::ChannelId,
    },
    /// 为 MIDI 通道**追加**一个插件乐器到链尾（InsertRef 入持久化层 +
    /// 机架加载 + 安装引擎）。
    AssignInstrument {
        channel: u8,
        plugin: PluginEntry,
    },
    /// 清空某 MIDI 通道的全部插件乐器（回到内置 XSynth）。
    ClearInstruments {
        channel: u8,
    },
    RescanPlugins,
}

pub(crate) fn apply_action(app: &mut App, _ctx: &egui::Context, idx: usize, action: MixAction) {
    match action {
        MixAction::SelectChannel { channel } => {
            crate::mix::strip::select_channel(app, idx, channel);
        }
        MixAction::SetNodeStrip { node, params } => {
            app.note_mixer_edit(t!("undo.mix_param").as_ref());
            app.apply_node_strip(idx, node, params);
        }
        MixAction::ToggleChannelMute { node } => {
            app.note_mixer_edit(t!("undo.mix_param").as_ref());
            let doc = &mut app.docs.workspace_mut().documents[idx];
            if doc.toggle_channel_mute(node) {
                app.push_mixer_state_to_engine(idx);
            }
        }
        MixAction::SoloChannel { node } => {
            app.note_mixer_edit(t!("undo.mix_param").as_ref());
            let doc = &mut app.docs.workspace_mut().documents[idx];
            if doc.solo_channel(node) {
                app.push_mixer_state_to_engine(idx);
            }
        }
        MixAction::SetMaster { params } => {
            app.note_mixer_edit(t!("undo.mix_param").as_ref());
            app.apply_master(idx, params);
        }
        MixAction::AddInsert { target, plugin } => {
            apply_add_insert(app, idx, target, plugin);
        }
        MixAction::RelocateInsert {
            target,
            slot,
            plugin,
        } => apply_relocate_insert(app, idx, target, slot, plugin),
        MixAction::SetChannelSend {
            source,
            target,
            amount,
            pre_fader,
        } => {
            app.note_mixer_edit(t!("undo.mix_send").as_ref());
            if app.docs.workspace_mut().documents[idx]
                .mixer_mut()
                .set_channel_send(source, target, amount, pre_fader)
            {
                app.push_mixer_state_to_engine(idx);
            }
        }
        MixAction::FreezeChannel { channel } => app.start_lc_freeze(idx, channel),
        MixAction::UnfreezeChannel { node } => apply_unfreeze(app, idx, node),
        MixAction::AddMixerGainAutomation { channel } => {
            apply_mixer_automation_lane(app, idx, channel, false);
        }
        MixAction::AddMixerPanAutomation { channel } => {
            apply_mixer_automation_lane(app, idx, channel, true);
        }
        MixAction::AssignInstrument { channel, plugin } => {
            assign_instrument_plugin(app, idx, channel, &plugin);
            app.mix_host.ui.instrument_picker_for = None;
        }
        MixAction::ClearInstruments { channel } => apply_clear_instruments(app, idx, channel),
        MixAction::RescanPlugins => start_plugin_scan(app),
    }
}

/// 追加插件 insert：持久化引用 + 机架加载 + 推引擎。
pub(crate) fn apply_add_insert(
    app: &mut App,
    idx: usize,
    target: InsertTarget,
    plugin: PluginEntry,
) {
    if let Some(refs) = insert_refs(app.docs.workspace_mut().documents[idx].mixer_mut(), target) {
        refs.push(yinhe_mixer::InsertRef {
            uid: 0,
            plugin_path: plugin.path.clone(),
            plugin_id: plugin.id.clone(),
            name: plugin.name.clone(),
            format: plugin.format,
            bypassed: false,
            state: None,
        });
    }
    app.docs.workspace_mut().documents[idx].data.bump_revision();
    let rack = app.mixer_rack_mut(idx);
    if let Err(e) = rack.load_plugin(
        target,
        plugin.format,
        &plugin.path,
        &plugin.id,
        &plugin.name,
        None,
        false,
    ) {
        // 加载失败：引用已入持久化层（保存不丢），但机架无实例；
        // 状态行提示用户。
        rack.last_error = Some(e.0);
    }
    app.push_mixer_state_to_engine(idx);
    app.mix_host.ui.picker_for = None;
}

/// 把工程里第 `slot` 条 InsertRef 指向新插件。
///
/// 策略：path/id/name/format 跟随新插件；`state` 清空（旧插件的状态字节
/// 与新插件不兼容）；`uid` 与 `bypassed` 保留。返回是否实际写入。
pub(crate) fn relocate_insert_ref(
    chain: &mut [yinhe_mixer::InsertRef],
    slot: usize,
    plugin: &PluginEntry,
) -> bool {
    let Some(reference) = chain.get_mut(slot) else {
        return false;
    };
    reference.plugin_path = plugin.path.clone();
    reference.plugin_id = plugin.id.clone();
    reference.name = plugin.name.clone();
    reference.format = plugin.format;
    reference.state = None;
    true
}

/// 在扫描结果里按插件 id 找回旧插件（路径可能因重装/换目录变化）。
///
/// 只接受扫描成功的条目（`error.is_none()`）；同 id 多条时优先同格式。
pub(crate) fn find_relocation_target<'a>(
    reference: &yinhe_mixer::InsertRef,
    scanned: &'a [PluginEntry],
) -> Option<&'a PluginEntry> {
    let mut fallback: Option<&PluginEntry> = None;
    for plugin in scanned {
        if plugin.error.is_some() || plugin.id != reference.plugin_id {
            continue;
        }
        if plugin.format == reference.format {
            return Some(plugin);
        }
        if fallback.is_none() {
            fallback = Some(plugin);
        }
    }
    fallback
}

/// 按 id 自动找回的完整提交：找不到返回 Ok(false)（引用不动），
/// 找到但加载失败返回 Err（引用不动），成功才写引用。
pub(crate) fn auto_relocate_with<E>(
    chain: &mut [yinhe_mixer::InsertRef],
    slot: usize,
    scanned: &[PluginEntry],
    load: impl FnOnce(&PluginEntry) -> Result<(), E>,
) -> Result<bool, E> {
    let Some(reference) = chain.get(slot) else {
        return Ok(false);
    };
    let Some(plugin) = find_relocation_target(reference, scanned) else {
        return Ok(false);
    };
    load(plugin)?;
    Ok(relocate_insert_ref(chain, slot, plugin))
}

/// 重新定位的提交顺序：先加载，成功才改引用。
///
/// 抽成泛型是为了可测试：测试用闭包模拟加载成功/失败，验证
/// 「成功 → 引用更新」「失败 → 引用一字不改」。
pub(crate) fn relocate_with<E>(
    chain: &mut [yinhe_mixer::InsertRef],
    slot: usize,
    plugin: &PluginEntry,
    load: impl FnOnce() -> Result<(), E>,
) -> Result<bool, E> {
    load()?;
    Ok(relocate_insert_ref(chain, slot, plugin))
}

/// 重新定位缺失槽位：先尝试把新插件装进原槽位，成功后才改工程引用；
/// 失败时引用保持原样（只更新 last_error）。
pub(crate) fn apply_relocate_insert(
    app: &mut App,
    idx: usize,
    target: InsertTarget,
    slot: usize,
    plugin: PluginEntry,
) {
    let Some(reference) = insert_refs(app.docs.workspace_mut().documents[idx].mixer_mut(), target)
        .and_then(|chain| chain.get(slot).cloned())
    else {
        return;
    };
    let Some(chain) = insert_refs(app.docs.workspace_mut().documents[idx].mixer_mut(), target)
    else {
        return;
    };
    let has_rack = idx < app.mix_host.mixer_racks.len();
    let result = relocate_with(chain, slot, &plugin, || {
        if has_rack {
            app.mix_host.mixer_racks[idx].relocate_slot(
                target,
                slot,
                plugin.format,
                &plugin.path,
                &plugin.id,
                &plugin.name,
                reference.bypassed,
            )
        } else {
            Ok(())
        }
    });
    match result {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            if has_rack {
                app.mix_host.mixer_racks[idx].last_error = Some(e.0);
            }
            return; // 引用不动
        }
    }
    app.docs.workspace_mut().documents[idx].data.bump_revision();
    app.push_mixer_state_to_engine(idx);
    app.mix_host.ui.relocate_picker_for = None;
}

/// 按插件 id 自动找回缺失槽位：找不到/加载失败都不改引用。
pub(crate) fn apply_auto_relocate_insert(
    app: &mut App,
    idx: usize,
    target: InsertTarget,
    slot: usize,
) {
    let scanned = app.mix_host.ui.scanned.clone().unwrap_or_default();
    let bypassed = insert_refs(app.docs.workspace_mut().documents[idx].mixer_mut(), target)
        .and_then(|chain| chain.get(slot))
        .map(|reference| reference.bypassed)
        .unwrap_or(false);
    let Some(chain) = insert_refs(app.docs.workspace_mut().documents[idx].mixer_mut(), target)
    else {
        return;
    };
    let has_rack = idx < app.mix_host.mixer_racks.len();
    let result = auto_relocate_with(chain, slot, &scanned, |plugin| {
        if has_rack {
            app.mix_host.mixer_racks[idx].relocate_slot(
                target,
                slot,
                plugin.format,
                &plugin.path,
                &plugin.id,
                &plugin.name,
                // 旁通状态沿用工程引用（写入引用时也保留它）。
                bypassed,
            )
        } else {
            Ok(())
        }
    });
    match result {
        Ok(true) => {
            app.docs.workspace_mut().documents[idx].data.bump_revision();
            app.push_mixer_state_to_engine(idx);
        }
        Ok(false) => {
            if idx < app.mix_host.mixer_racks.len() {
                app.mix_host.mixer_racks[idx].last_error =
                    Some("扫描结果中找不到该插件（按 id 匹配）".into());
            }
        }
        Err(e) => {
            if idx < app.mix_host.mixer_racks.len() {
                app.mix_host.mixer_racks[idx].last_error = Some(e.0);
            }
        }
    }
}

/// 解除节点冻结并推引擎。
pub(crate) fn apply_unfreeze(app: &mut App, idx: usize, node: yinhe_types::ChannelId) {
    let doc = &mut app.docs.workspace_mut().documents[idx];
    let before = doc.capture_snapshot();
    if let Some(action) = doc.set_node_freeze(node, None) {
        doc.push_undo(action, t!("undo.freeze_lc").as_ref(), before);
        app.push_mixer_state_to_engine(idx);
    }
}

/// 新增 MixerGain / MixerPan 自动化 lane。
pub(crate) fn apply_mixer_automation_lane(
    app: &mut App,
    idx: usize,
    channel: ChannelId,
    pan: bool,
) {
    let doc = &mut app.docs.workspace_mut().documents[idx];
    let node_id = channel;
    let (target, value) = if pan {
        let pan = doc.mixer.node_strip(channel).pan;
        (
            yinhe_types::AutomationTarget::MixerPan { channel },
            (pan.clamp(-1.0, 1.0) + 1.0) * 0.5,
        )
    } else {
        (
            yinhe_types::AutomationTarget::MixerGain { channel },
            doc.mixer.node_strip(channel).gain.clamp(0.0, 1.0),
        )
    };
    let before = doc.capture_snapshot();
    if let Some(action) = doc.add_mixer_automation_lane(node_id, target, value) {
        doc.push_undo(action, t!("undo.create_automation").as_ref(), before);
        doc.mark_mixer_dirty();
        app.push_mixer_state_to_engine(idx);
    }
}

/// 清空某通道的乐器链（持久化 + 机架实例）。
pub(crate) fn apply_clear_instruments(app: &mut App, idx: usize, channel: u8) {
    app.docs.workspace_mut().documents[idx].mixer_mut().racks[channel as usize]
        .instruments
        .clear();
    app.docs.workspace_mut().documents[idx].data.bump_revision();
    if idx < app.mix_host.instrument_racks.len() {
        let handle = app.audio.state.handle.as_ref().map(|a| &a.handle);
        let rack = &mut app.mix_host.instrument_racks[idx];
        while rack.slot_count(channel) > 0 {
            rack.remove(channel, 0, handle);
        }
    }
    app.notify_audio_model_changed();
    app.push_mixer_state_to_engine(idx);
}

#[cfg(test)]
mod relocate_tests {
    use super::*;
    use std::path::PathBuf;
    use yinhe_mixer::PluginFormat;

    fn plugin(name: &str, format: PluginFormat, path: &str) -> PluginEntry {
        PluginEntry {
            format,
            path: PathBuf::from(path),
            id: format!("{name}-id"),
            name: name.to_string(),
            vendor: String::new(),
            is_instrument: false,
            is_effect: true,
            error: None,
        }
    }

    fn original() -> yinhe_mixer::InsertRef {
        yinhe_mixer::InsertRef {
            uid: 7,
            plugin_path: PathBuf::from("/plugins/Old.clap"),
            plugin_id: "old-id".into(),
            name: "Old".into(),
            format: PluginFormat::Clap,
            bypassed: true,
            state: Some(vec![1, 2, 3]),
        }
    }

    /// 加载成功：引用改成新插件的 path/id/name/format；state 清空、旁通与 uid 保留。
    #[test]
    fn successful_relocate_updates_reference() {
        let mut refs = vec![original()];
        let new = plugin("New", PluginFormat::Vst3, "/plugins/New.vst3");
        let updated =
            relocate_with(&mut refs, 0, &new, || Ok::<(), String>(())).expect("模拟加载成功");
        assert!(updated);
        assert_eq!(refs[0].plugin_path, PathBuf::from("/plugins/New.vst3"));
        assert_eq!(refs[0].plugin_id, "New-id");
        assert_eq!(refs[0].name, "New");
        assert_eq!(refs[0].format, PluginFormat::Vst3);
        assert_eq!(refs[0].state, None, "新插件不继承旧状态字节");
        assert!(refs[0].bypassed, "旁通保留");
        assert_eq!(refs[0].uid, 7, "uid 保留（乐器自动化寻址依赖它）");
    }

    /// 加载失败：引用一字不改，错误向上返回。
    #[test]
    fn failed_relocate_leaves_reference_untouched() {
        let mut refs = vec![original()];
        let before = refs.clone();
        let new = plugin("New", PluginFormat::Vst3, "/plugins/New.vst3");
        let err = relocate_with(&mut refs, 0, &new, || Err::<(), String>("boom".into()))
            .expect_err("模拟加载失败");
        assert_eq!(err, "boom");
        assert_eq!(refs, before, "失败时 InsertRef 必须保持原样");
    }

    fn scanned(id: &str, format: PluginFormat, path: &str, error: Option<&str>) -> PluginEntry {
        PluginEntry {
            format,
            path: PathBuf::from(path),
            id: id.to_string(),
            name: format!("scanned-{id}"),
            vendor: String::new(),
            is_instrument: false,
            is_effect: true,
            error: error.map(str::to_string),
        }
    }

    /// 按 id 找回：跳过扫描失败条目；同 id 多条时优先同格式。
    #[test]
    fn find_relocation_target_matches_id_and_prefers_same_format() {
        let reference = original(); // id = old-id, format = Clap
        let list = vec![
            scanned(
                "old-id",
                PluginFormat::Clap,
                "/bad.clap",
                Some("load failed"),
            ),
            scanned("old-id", PluginFormat::Vst3, "/new.vst3", None),
            scanned("old-id", PluginFormat::Clap, "/new.clap", None),
            scanned("other", PluginFormat::Clap, "/other.clap", None),
        ];
        let found = find_relocation_target(&reference, &list).expect("应找回同 id 插件");
        assert_eq!(found.path, PathBuf::from("/new.clap"), "优先同格式");
        assert!(found.error.is_none());

        let unrelated = [scanned("other", PluginFormat::Clap, "/other.clap", None)];
        let none = find_relocation_target(&reference, &unrelated);
        assert!(none.is_none());
    }

    /// 自动找回成功 → 引用更新；加载失败/未找回 → 引用一字不改。
    #[test]
    fn auto_relocate_updates_only_on_success() {
        let new = scanned("old-id", PluginFormat::Vst3, "/relocated.vst3", None);
        let list = vec![new];

        // 成功
        let mut refs = vec![original()];
        assert!(
            auto_relocate_with(&mut refs, 0, &list, |p| {
                assert_eq!(p.path, PathBuf::from("/relocated.vst3"));
                Ok::<(), String>(())
            })
            .unwrap()
        );
        assert_eq!(refs[0].plugin_path, PathBuf::from("/relocated.vst3"));
        assert_eq!(refs[0].format, PluginFormat::Vst3);
        assert_eq!(refs[0].state, None, "状态字节清空");
        assert!(refs[0].bypassed, "旁通保留");
        assert_eq!(refs[0].uid, 7, "uid 保留");

        // 加载失败
        let mut refs = vec![original()];
        let before = refs.clone();
        assert!(
            auto_relocate_with(&mut refs, 0, &list, |_| Err::<(), String>("boom".into())).is_err()
        );
        assert_eq!(refs, before, "加载失败时引用不变");

        // 未找回
        let mut refs = vec![original()];
        let before = refs.clone();
        let unrelated = vec![scanned("other", PluginFormat::Clap, "/o.clap", None)];
        assert!(!auto_relocate_with(&mut refs, 0, &unrelated, |_| Ok::<(), String>(())).unwrap());
        assert_eq!(refs, before, "未找回时引用不变");
    }

    /// 槽位越界：不写入任何引用。
    #[test]
    fn out_of_range_slot_is_noop() {
        let mut refs = vec![original()];
        let before = refs.clone();
        let new = plugin("New", PluginFormat::Vst3, "/plugins/New.vst3");
        assert!(!relocate_with(&mut refs, 9, &new, || Ok::<(), String>(())).unwrap());
        assert_eq!(refs, before);
    }
}
