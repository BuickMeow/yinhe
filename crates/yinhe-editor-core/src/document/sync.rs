use super::*;

impl Document {
    /// 每帧预算内增量刷新滚动条密度预览。
    ///
    /// 维护两份数据：`density` 跟随 `track_visible`（AR/通道 AR 用），
    /// `density_pr` 跟随 PR 专属显隐（`track_pianoroll_visible`，与 PR 画布
    /// 一致）。预算对半分给两份，编辑时各自只重扫脏 key。
    pub fn sync_density(&mut self, budget: std::time::Duration) {
        let Self {
            data,
            edit,
            density,
            density_pr,
            ..
        } = self;
        let half = budget / 2;
        density.sync(&data.model, &edit.track_visible, half);
        // 与 PR 画布同一份显隐规则（EditState::pr_visible）。
        let pr_visible = edit.pr_visible();
        density_pr.sync(&data.model, &pr_visible, half);
    }

    /// `sync_track_caches` with explicit dark/light theme for Conductor color.
    pub fn sync_track_caches_with_dark(&mut self, is_dark: bool) {
        let conductor_color = if is_dark {
            let c = yinhe_theme::base::BaseColors::DARK.text;
            [
                c.r as f32 / 255.0,
                c.g as f32 / 255.0,
                c.b as f32 / 255.0,
                1.0,
            ]
        } else {
            let c = yinhe_theme::base::BaseColors::LIGHT.text;
            [
                c.r as f32 / 255.0,
                c.g as f32 / 255.0,
                c.b as f32 / 255.0,
                1.0,
            ]
        };
        self.sync_track_caches_with_conductor_color(conductor_color);
    }

    /// `sync_track_caches` with precise Conductor color (`text_primary` from theme).
    pub fn sync_track_caches_with_conductor_color(&mut self, conductor_color: [f32; 4]) {
        self.ensure_audio_targets();
        self.edit.track_cache.rebuild(&self.data, conductor_color);
        let num_tracks = self.data.model.tracks.len();
        while self.edit.track_visible.len() < num_tracks {
            self.edit.track_visible.push(true);
        }
        while self.edit.track_pianoroll_visible.len() < num_tracks {
            self.edit.track_pianoroll_visible.push(true);
        }
        while self.edit.track_locked.len() < num_tracks {
            self.edit.track_locked.push(false);
        }
        while self.edit.track_overrides.len() < num_tracks {
            self.edit.track_overrides.push(Default::default());
        }
        while self.edit.track_visible.len() > num_tracks {
            self.edit.track_visible.pop();
        }
        while self.edit.track_pianoroll_visible.len() > num_tracks {
            self.edit.track_pianoroll_visible.pop();
        }
        while self.edit.track_locked.len() > num_tracks {
            self.edit.track_locked.pop();
        }
        while self.edit.track_overrides.len() > num_tracks {
            self.edit.track_overrides.pop();
        }
        // 轨道结构/种类变化后同步 AP 表（共享 MIDI 通道 -> AP）。
        self.ensure_aps();
    }

    /// 设置 Track 的静音位。返回是否有变化。
    pub fn toggle_track_mute(&mut self, idx: usize) -> bool {
        let Some(ov) = self.edit.track_overrides.get_mut(idx) else {
            return false;
        };
        ov.muted = !ov.muted;
        true
    }

    /// 轨道组内右键独奏（只处理带听感开关的非 Master/非 Folder 轨）。
    /// 返回是否有状态变化。
    pub fn solo_track(&mut self, idx: usize) -> bool {
        solo_track_overrides(&mut self.edit.track_overrides, &self.data.model.tracks, idx)
    }

    /// 选中某音频目标通道对应的全部轨道（MIX 通道卡片点击）。
    ///
    /// AP 通道选中所有链接到该 AP 的轨；每轨 LC / 音频 LC 选中其 source 轨；
    /// Master 选中 Conductor。返回锚点轨道（最小下标）。
    pub fn select_channel_tracks(&mut self, ch: yinhe_types::ChannelId) -> Option<u16> {
        self.edit.track_selected.clear();
        for i in 0..self.data.model.tracks.len() {
            if self.track_channel_id(i) == Some(ch) {
                self.edit.track_selected.insert(i as u16);
            }
        }
        self.edit.track_selected.iter().min().copied()
    }

    /// 切换 Channel 的静音位。返回是否有变化。
    pub fn toggle_channel_mute(&mut self, node: yinhe_types::ChannelId) -> bool {
        if node == yinhe_types::ChannelId::Master {
            return false;
        }
        let Some(n) = self.mixer.node_mut(node) else {
            return false;
        };
        n.strip.mute = !n.strip.mute;
        self.mark_mixer_dirty();
        true
    }

    /// 通道组内右键独奏（Master 除外），返回是否有变化。
    pub fn solo_channel(&mut self, node: yinhe_types::ChannelId) -> bool {
        if node == yinhe_types::ChannelId::Master {
            return false;
        }
        let Some(target) = self.mixer.nodes.iter().position(|n| n.id == node) else {
            return false;
        };
        let changed = yinhe_types::solo_mute_group(
            &mut self.mixer.nodes,
            target,
            |_, n| n.id != yinhe_types::ChannelId::Master,
            |n| n.strip.mute,
            |n, muted| n.strip.mute = muted,
        );
        if changed {
            self.mark_mixer_dirty();
        }
        changed
    }

    /// 控制来源跳过掩码（true = 该轨 CC/PC/SysEx/自动化进入时间线）：
    /// 只由用户手动静音决定；独奏不排除其他轨的控制时间线。
    pub fn compute_control_skip_mask(&self) -> Vec<bool> {
        self.edit
            .track_overrides
            .iter()
            .map(|ov| ov.muted)
            .collect()
    }

    /// 音符/音频发声跳过掩码：独奏时隔离非独奏轨；无独奏时等同手动静音。
    pub fn compute_note_skip_mask(&self) -> Vec<bool> {
        let any_solo = self.edit.track_overrides.iter().any(|ov| ov.solo);
        self.edit
            .track_overrides
            .iter()
            .map(|ov| if any_solo { !ov.solo } else { ov.muted })
            .collect()
    }

    /// 兼容入口：返回最终音符/音频可听跳过掩码（旧调用方不再用于控制过滤）。
    pub fn compute_skip_mask(&self) -> Vec<bool> {
        self.compute_note_skip_mask()
    }

    /// 保存前把运行时静音状态写回 model.tracks，
    /// 使 `sync_mapping_file` 能读到正确的持久化值。
    ///
    /// `TrackData` 是 `Arc`，用 `Arc::make_mut` 做 copy-on-write，
    /// 不影响 undo/redo 快照持有的旧 Arc。
    ///
    /// 只复制真正有变化的轨道：保存大工程时渲染线程通常持有同一份
    /// `Arc`，无条件 `make_mut` 会为每个轨道复制整条 `TrackData`。
    pub fn sync_overrides_to_model(&mut self) {
        let changed: Vec<usize> = self
            .edit
            .track_overrides
            .iter()
            .enumerate()
            .filter_map(|(i, ov)| {
                let td = self.data.model.tracks.get(i)?;
                (td.muted != ov.muted).then_some(i)
            })
            .collect();
        if changed.is_empty() {
            return;
        }
        let model = Arc::make_mut(&mut self.data.model);
        for i in changed {
            let ov = &self.edit.track_overrides[i];
            if let Some(td) = model.tracks.get_mut(i) {
                let td = Arc::make_mut(td);
                td.muted = ov.muted;
            }
        }
    }
}

/// 轨道组内右键独奏（非 Master/非 Folder 轨为组员）。
///
/// 供 AR 轨道面板（直接改 `track_overrides` 切片，叠加手势 undo 快照）
/// 与 [`Document::solo_track`] 共用同一规则。
pub fn solo_track_overrides(
    overrides: &mut [TrackOverride],
    tracks: &[Arc<yinhe_core::TrackData>],
    target: usize,
) -> bool {
    let is_member = |i: usize| {
        tracks.get(i).is_some_and(|t| {
            !matches!(
                t.kind,
                yinhe_core::TrackKind::Master | yinhe_core::TrackKind::Folder
            )
        })
    };
    if target >= overrides.len() || !is_member(target) {
        return false;
    }
    let other_solo = overrides
        .iter()
        .enumerate()
        .any(|(i, o)| i != target && is_member(i) && o.solo);
    // 目标已是唯一独奏 → 取消全部独奏；否则目标成为唯一独奏。
    let cancel = overrides[target].solo && !other_solo;
    let mut changed = false;
    for (i, ov) in overrides.iter_mut().enumerate() {
        if !is_member(i) {
            continue;
        }
        let want = !cancel && i == target;
        if ov.solo != want {
            ov.solo = want;
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use yinhe_core::TrackAudioTarget;
    use yinhe_types::{ApChannelId, ApGroupId, ChannelId};

    use super::*;

    /// AP 通道选中所有链接到同一 AP 的轨道（含清除旧选择）。
    #[test]
    fn select_channel_tracks_selects_all_ap_tracks() {
        let mut doc = Document::empty();
        doc.edit.track_selected.insert(5);

        let model = Arc::make_mut(&mut doc.data.model);
        for i in [1usize, 2] {
            Arc::make_mut(&mut model.tracks[i]).audio_target =
                Some(TrackAudioTarget::Ap { ap: ApGroupId(0) });
        }

        let ch = ChannelId::Ap(ApChannelId::new(ApGroupId(0), 0));
        assert_eq!(doc.select_channel_tracks(ch), Some(1));
        let mut selected: Vec<u16> = doc.edit.track_selected.iter().copied().collect();
        selected.sort_unstable();
        assert_eq!(selected, vec![1, 2]);
    }

    /// 每轨 LC 只选中它自己的 source 轨。
    #[test]
    fn select_channel_tracks_selects_own_lc_track() {
        let mut doc = Document::empty();
        let ch = doc.track_channel_id(1).expect("track 1 应有 LC");
        assert!(matches!(ch, ChannelId::Lc(_)));
        assert_eq!(doc.select_channel_tracks(ch), Some(1));
        assert_eq!(
            doc.edit.track_selected.iter().copied().collect::<Vec<_>>(),
            vec![1]
        );
    }

    /// 新工程每条通道默认 0 dB Master send：进 Master 的唯一路径必须存在。
    #[test]
    fn new_document_defaults_each_channel_to_unity_master_send() {
        let doc = Document::empty();
        let mut count = 0;
        for node in doc.mixer.nodes() {
            assert_eq!(
                doc.mixer.channel_send_amount(node.id, ChannelId::Master),
                1.0,
                "{:?} 缺少默认 Master send",
                node.id
            );
            count += 1;
        }
        assert!(count > 0, "空白工程应有每轨 LC 节点");
    }

    /// Master 通道选中 Conductor。
    #[test]
    fn select_channel_tracks_selects_conductor_for_master() {
        let mut doc = Document::empty();
        assert_eq!(doc.select_channel_tracks(ChannelId::Master), Some(0));
        assert_eq!(
            doc.edit.track_selected.iter().copied().collect::<Vec<_>>(),
            vec![0]
        );
    }
}
