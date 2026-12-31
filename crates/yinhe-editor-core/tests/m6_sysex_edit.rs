//! M6：SysEx 显式身份编辑、草稿事务、保存重开与轨道归属。

use std::sync::Arc;

use yinhe_core::{ConductorData, SysexEvent, TrackData, YinModel};
use yinhe_editor_core::document::Document;
use yinhe_editor_core::history::UndoAction;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_yin::{MappingFile, ProjectFile};

fn model_with_sysex(events: Vec<SysexEvent>) -> YinModel {
    let mut t0 = TrackData::new(0, 0);
    t0.name = "T0".into();
    let mut t1 = TrackData::new(1, 0);
    t1.name = "T1".into();
    let mut t2 = TrackData::new(1, 0);
    t2.name = "T2".into();
    let mut model = YinModel {
        conductor: Arc::new(ConductorData::default()),
        tracks: vec![Arc::new(t0), Arc::new(t1), Arc::new(t2)],
        sysex_events: events,
        ..Default::default()
    };
    model.ensure_sysex_ids();
    model
}

fn doc_for(model: YinModel) -> Document {
    Document::from_model(
        "sysex.mid",
        model,
        QuantizePreset::Fraction(1, 4),
        QuantizePreset::Fraction(1, 16),
        ProjectFile::default(),
        MappingFile::default(),
        None,
    )
    .expect("document")
}

fn ev(tick: u32, track: u16, status: u8, data: Vec<u8>) -> SysexEvent {
    SysexEvent {
        tick,
        track,
        status,
        data,
        id: 0,
    }
}

fn commit(doc: &mut Document, action: Option<UndoAction>, label: &str) -> bool {
    let Some(action) = action else {
        return false;
    };
    let snapshot = doc.capture_snapshot();
    doc.push_undo(action, label, snapshot);
    true
}

#[test]
fn duplicate_identical_sysex_events_edit_only_target_id_and_undo_redo() {
    let dup = ev(480, 1, 0xF0, vec![0x7E, 0x7F, 0x09, 0x01, 0xF7]);
    let other = ev(480, 1, 0xF7, vec![0x80, 0xFF, 0x00]);
    let model = model_with_sysex(vec![dup.clone(), dup.clone(), other.clone()]);
    let mut doc = doc_for(model);
    // Document 含 Master(0) + 两个内容轨(1,2)；原 track1 映射到内容轨 2? 查找存在轨道。
    let events = doc.sysex_snapshot();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].data, events[1].data, "同 tick 同内容重复事件");
    assert_ne!(events[0].id, events[1].id, "重复事件有显式不同身份");
    let id0 = events[0].id;
    let id1 = events[1].id;
    let id2 = events[2].id;

    // 只改第一条重复事件的载荷（保持 status F0 与字节边界）。
    let changed_data = vec![0x7E, 0x7F, 0x09, 0x03, 0xF7];
    let action = doc.update_sysex_event(id0, 480, 1, 0xF0, changed_data.clone());
    assert!(commit(&mut doc, action, "edit sysex"));
    let after = doc.sysex_snapshot();
    let a = after.iter().find(|e| e.id == id0).unwrap();
    let b = after.iter().find(|e| e.id == id1).unwrap();
    assert_eq!(a.data, changed_data);
    assert_eq!(a.status, 0xF0);
    assert_eq!(b.data, dup.data, "旁观重复事件不改");
    assert_eq!(b.status, dup.status);
    assert_eq!(after.iter().find(|e| e.id == id2).unwrap().data, other.data);
    assert_eq!(
        after
            .iter()
            .filter(|e| e.tick == 480 && e.track == 1)
            .count(),
        3
    );

    assert!(doc.undo());
    let restored = doc.sysex_snapshot();
    assert_eq!(
        restored.iter().find(|e| e.id == id0).unwrap().data,
        dup.data
    );
    assert!(doc.redo());
    assert_eq!(
        doc.sysex_snapshot()
            .iter()
            .find(|e| e.id == id0)
            .unwrap()
            .data,
        changed_data
    );

    // 同值更新返回 None，不 bump revision。
    let rev = doc.data.revision;
    assert!(
        doc.update_sysex_event(id0, 480, 1, 0xF0, changed_data)
            .is_none()
    );
    assert_eq!(doc.data.revision, rev);

    // 删除第二条重复事件只删它自己。
    let action = doc.delete_sysex_events(&[id1]);
    assert!(commit(&mut doc, action, "delete"));
    let after = doc.sysex_snapshot();
    assert_eq!(after.len(), 2);
    assert!(after.iter().all(|e| e.id != id1));
    assert!(after.iter().any(|e| e.id == id0));
    assert!(doc.undo());
    assert_eq!(doc.sysex_snapshot().len(), 3);
}

#[test]
fn f0_f7_escape_missing_trailer_and_malformed_bytes_roundtrip_without_repair() {
    let events = vec![
        // F0 缺少末尾 F7
        ev(0, 1, 0xF0, vec![0x7E, 0x7F, 0x09, 0x01]),
        // F7 Escape 含 8-bit 字节
        ev(10, 1, 0xF7, vec![0x00, 0x80, 0xFF, 0x7F, 0xF7]),
        // F0 既有异常：8-bit 数据与重复 F7，不自动修复
        ev(20, 1, 0xF0, vec![0x41, 0x80, 0xF7, 0x01]),
        // 未知厂商
        ev(30, 1, 0xF0, vec![0x55, 0xAA, 0x12, 0xF7]),
    ];
    let model = model_with_sysex(events.clone());
    let doc = doc_for(model);
    let yin = yinhe_yin::save_yin_bytes(&doc.data.model).expect("save yin");
    let loaded = yinhe_yin::load_yin_bytes(&yin).expect("load yin");
    let check = |model: &YinModel| {
        assert_eq!(model.sysex_events.len(), 4);
        for (got, want) in model.sysex_events.iter().zip(events.iter()) {
            assert_eq!(got.tick, want.tick);
            assert_eq!(got.track, want.track);
            assert_eq!(got.status, want.status, "status 必须逐字节保留");
            assert_eq!(got.data, want.data, "payload 必须逐字节保留，不补/删 F7");
        }
    };
    check(&loaded);
    let smf = yinhe_midi::write_to_bytes(&loaded).expect("export smf");
    let reparsed = yinhe_midi::parse_bytes(&smf).expect("reparse smf");
    check(&reparsed);

    // 非法 status 拒绝；载荷允许任意字节（不强制 F7 Escape 为 7-bit）。
    let mut doc = doc_for(model_with_sysex(vec![]));
    assert!(doc.add_sysex_event(0, 1, 0xF1, vec![0x01]).is_none());
    assert!(doc.add_sysex_event(0, 999, 0xF0, vec![0x01]).is_none());
    let action = doc.add_sysex_event(0, 1, 0xF7, vec![0x80, 0xFF]);
    assert!(commit(&mut doc, action, "add escape"));
    assert_eq!(doc.sysex_snapshot()[0].data, vec![0x80, 0xFF]);
}

#[test]
fn move_copy_paste_cross_track_and_target_removed_reject() {
    let model = model_with_sysex(vec![
        ev(0, 1, 0xF0, vec![0x7E, 0x7F, 0x09, 0x01, 0xF7]),
        ev(100, 1, 0xF7, vec![0x01, 0x02]),
    ]);
    let mut doc = doc_for(model);
    let before = doc.sysex_snapshot();
    let id0 = before[0].id;
    let id1 = before[1].id;

    // 时间移动 + 换轨（内容/status 不变）
    let action = doc.move_sysex_events(&[id0], 50, Some(2));
    assert!(commit(&mut doc, action, "move"));
    let moved = doc.sysex_snapshot();
    let m = moved.iter().find(|e| e.id == id0).unwrap();
    assert_eq!((m.tick, m.track), (50, 2));
    assert_eq!(m.status, before[0].status);
    assert_eq!(m.data, before[0].data);
    assert_eq!(
        moved.iter().find(|e| e.id == id1).unwrap().tick,
        100,
        "旁观事件不变"
    );

    // 跨轨复制（副本新 id，原事件保留）
    let action = doc.duplicate_sysex_events(&[id1], 20, Some(2));
    assert!(commit(&mut doc, action, "copy"));
    let after_copy = doc.sysex_snapshot();
    assert_eq!(after_copy.len(), 3);
    let copy = after_copy
        .iter()
        .find(|e| e.tick == 120 && e.track == 2)
        .expect("副本");
    assert_ne!(copy.id, id1);
    assert_eq!(copy.status, 0xF7);
    assert_eq!(copy.data, vec![0x01, 0x02]);

    // 粘贴到目标 tick/轨：相对偏移保留，新身份
    let clip = vec![after_copy[0].clone(), after_copy[1].clone()];
    let min = clip.iter().map(|e| e.tick).min().unwrap();
    assert_eq!(min, 50);
    let action = doc.paste_sysex_events(&clip, 500, Some(2));
    assert!(commit(&mut doc, action, "paste"));
    let pasted: Vec<_> = doc
        .sysex_snapshot()
        .into_iter()
        .filter(|e| e.tick >= 500 && e.track == 2)
        .collect();
    assert_eq!(pasted.len(), 2);
    assert_eq!(pasted[0].tick, 500);
    assert_eq!(pasted[1].tick, 550);
    assert!(pasted.iter().all(|e| e.id != id0 && e.id != id1));

    // 目标轨不存在：整批拒绝且不写其他对象。
    let rev = doc.data.revision;
    assert!(doc.move_sysex_events(&[id0], 10, Some(999)).is_none());
    assert!(doc.move_sysex_events(&[id0, 999_999], 10, None).is_none());
    assert!(doc.delete_sysex_events(&[id0, 999_999]).is_none());
    assert!(
        doc.update_sysex_event(999_999, 0, 0, 0xF0, vec![])
            .is_none()
    );
    assert!(doc.delete_sysex_events(&[]).is_none());
    assert_eq!(doc.data.revision, rev);

    // 移除目标轨（track2）后其 SysEx 随轨删除，undo 精确恢复。
    let removed_count = doc.sysex_snapshot().iter().filter(|e| e.track == 2).count();
    assert!(removed_count >= 3);
    let action = doc.remove_track(2).expect("remove track");
    assert!(commit(&mut doc, Some(action), "remove track"));
    assert!(doc.sysex_snapshot().iter().all(|e| e.track != 2));
    let remaining = doc.sysex_snapshot().len();
    assert!(doc.undo());
    assert_eq!(doc.sysex_snapshot().len(), remaining + removed_count);
    assert_eq!(
        doc.sysex_snapshot().iter().filter(|e| e.track == 2).count(),
        removed_count
    );
    assert!(doc.redo());
    assert!(doc.sysex_snapshot().iter().all(|e| e.track != 2));
}

#[test]
fn sysex_draft_cancel_is_noop_and_save_snapshot_isolated_from_later_edits() {
    let model = model_with_sysex(vec![ev(0, 1, 0xF0, vec![0x7E, 0x7F, 0x09, 0x01, 0xF7])]);
    let mut doc = doc_for(model);
    let orig = doc.sysex_snapshot();
    let rev = doc.data.revision;

    // 草稿仅修改副本，未提交前模型/版本/历史不变（取消路径）。
    let mut draft = orig.clone();
    draft[0].data = vec![0x55, 0xAA, 0xF7];
    draft.push(ev(100, 2, 0xF7, vec![0x80]));
    assert_eq!(doc.sysex_snapshot(), orig);
    assert_eq!(doc.data.revision, rev);
    assert_eq!(doc.undo_past_len(), 0);

    // 保存快照字节后继续编辑：旧保存内容不包含新编辑。
    let old_bytes = yinhe_yin::save_yin_bytes(&doc.data.model).unwrap();
    assert!(doc.commit_sysex_draft_with_undo(draft, "edit sysex"));
    let new_bytes = yinhe_yin::save_yin_bytes(&doc.data.model).unwrap();
    let old_loaded = yinhe_yin::load_yin_bytes(&old_bytes).unwrap();
    let new_loaded = yinhe_yin::load_yin_bytes(&new_bytes).unwrap();
    assert_eq!(old_loaded.sysex_events.len(), 1);
    assert_eq!(
        old_loaded.sysex_events[0].data,
        vec![0x7E, 0x7F, 0x09, 0x01, 0xF7]
    );
    assert_eq!(new_loaded.sysex_events.len(), 2);
    assert_eq!(new_loaded.sysex_events[1].data, vec![0x80]);
    assert_eq!(doc.undo_past_len(), 1);
    assert!(doc.undo());
    assert_eq!(doc.sysex_snapshot(), orig);
}

#[test]
fn sysex_save_failure_keeps_original_yin_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "yinhe-m6-sysex-save-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let sub = dir.join("locked");
    std::fs::create_dir_all(&sub).unwrap();
    let path = sub.join("project.yin");
    let mut doc = doc_for(model_with_sysex(vec![ev(
        0,
        1,
        0xF0,
        vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
    )]));
    let original = yinhe_yin::save_yin_bytes(&doc.data.model).unwrap();
    std::fs::write(&path, &original).unwrap();
    // 让目录不可写：写临时文件失败，原文件必须保持原字节。
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = doc.commit_sysex_draft_with_undo(
        vec![
            ev(480, 1, 0xF0, vec![0x55, 0xAA, 0xF7]),
            ev(0, 1, 0xF0, vec![0x7E, 0x7F, 0x09, 0x01, 0xF7]),
        ],
        "edit before save",
    );
    assert!(result);
    let save_result = yinhe_yin::save_yin(&doc.data.model, &path);
    let after = std::fs::read(&path).unwrap();
    // 恢复权限供 tempdir 清理。
    let _ = std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(save_result.is_err(), "只读目录保存应失败");
    assert_eq!(after, original, "保存失败不得破坏原工程文件");
}

#[test]
fn track_insert_and_move_remap_sysex_ownership_and_undo_restores() {
    let model = model_with_sysex(vec![
        ev(0, 1, 0xF0, vec![0x7E, 0x7F, 0x09, 0x01, 0xF7]),
        ev(50, 2, 0xF7, vec![0x01, 0x02]),
    ]);
    let mut doc = doc_for(model);
    let before = doc.sysex_snapshot();
    let id_track2 = before[1].id;

    // 在 index1 后插入新轨：原 index2 的事件必须跟随到 index3。
    let action = doc.add_track(1).expect("add track");
    assert!(commit(&mut doc, Some(action), "add track"));
    assert_eq!(doc.data.model.tracks.len(), 4);
    let ev_after_insert = doc.sysex_snapshot();
    let moved = ev_after_insert
        .iter()
        .find(|e| e.id == id_track2)
        .expect("event kept");
    assert_eq!(moved.track, 3, "插入轨后旧轨事件索引必须同步 +1");
    assert_eq!(moved.data, before[1].data);
    assert!(doc.undo());
    assert_eq!(doc.sysex_snapshot(), before, "撤销插入后归属恢复");

    // 把 index1 移到 index2：原 index2 轨道换到 index1。
    let action = doc.move_track(1, 2).expect("move track");
    assert!(commit(&mut doc, Some(action), "move track"));
    let moved = doc
        .sysex_snapshot()
        .into_iter()
        .find(|e| e.id == id_track2)
        .unwrap();
    assert_eq!(moved.track, 1, "轨道换位后事件跟随到新索引");
    assert!(doc.undo());
    assert_eq!(doc.sysex_snapshot(), before);
}

#[test]
fn midi_import_appends_sysex_with_ppq_offset_track_mapping_and_undo_removes() {
    let mut dst_model = model_with_sysex(vec![]);
    dst_model.meta.ppq = 480;
    dst_model.rebuild();
    let mut doc = doc_for(dst_model);
    let old_tracks = doc.data.model.tracks.len();
    let offset = doc.data.model.content_end_tick();

    let mut src = model_with_sysex(vec![
        ev(480, 0, 0xF0, vec![0x7E, 0x7F, 0x09, 0x01, 0xF7]),
        ev(960, 0, 0xF7, vec![0x80, 0xFF, 0x00]),
    ]);
    src.meta.ppq = 960;
    src.rebuild();

    let action = doc
        .import_midi_with_progress(src, &Default::default(), |_| {})
        .expect("import");
    assert_eq!(action.note_count, 0);
    let imported = doc.sysex_snapshot();
    assert_eq!(imported.len(), 2);
    let new_track = old_tracks as u16;
    assert_eq!(imported[0].track, new_track);
    assert_eq!(imported[1].track, new_track);
    assert_eq!(
        imported[0].tick,
        offset + 240,
        "源 960 PPQ 的 480 tick 应缩放到目标 480 PPQ 并加追加偏移"
    );
    assert_eq!(imported[1].tick, offset + 480);
    assert_eq!(imported[0].status, 0xF0);
    assert_eq!(imported[1].status, 0xF7);
    assert_eq!(imported[1].data, vec![0x80, 0xFF, 0x00]);
    assert_ne!(imported[0].id, imported[1].id);

    assert!(doc.undo(), "导入 undo 应移除导入轨与其 SysEx");
    assert!(doc.sysex_snapshot().is_empty());
    assert_eq!(doc.data.model.tracks.len(), old_tracks);
}
