//! M2 追加回归：稀疏同 tick 顺序必须保留冲突音符的真实身份，
//! 覆盖删除、移动、撤销重做、保存重开与 MIDI 导出。

use yinhe_editor_core::document::Document;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_yin::{MappingFile, ProjectFile};

fn vlq(mut v: u32) -> Vec<u8> {
    let mut out = vec![(v & 0x7F) as u8];
    v >>= 7;
    while v > 0 {
        out.push(((v & 0x7F) | 0x80) as u8);
        v >>= 7;
    }
    out.reverse();
    out
}

fn smf(events: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    let mut last = 0u32;
    for (tick, bytes) in events {
        body.extend(vlq(*tick - last));
        last = *tick;
        body.extend_from_slice(bytes);
    }
    body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(480u16.to_be_bytes());
    out.extend(b"MTrk");
    out.extend((body.len() as u32).to_be_bytes());
    out.extend(body);
    out
}

fn pc(t: u32, program: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0xC0 | ch, program])
}
fn note_on(t: u32, key: u8, vel: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0x90 | ch, key, vel])
}
fn note_off(t: u32, key: u8, ch: u8) -> (u32, Vec<u8>) {
    (t, vec![0x80 | ch, key, 0])
}

fn doc_from(model: yinhe_core::YinModel) -> Document {
    Document::from_model(
        "order.mid",
        model,
        QuantizePreset::Fraction(1, 4),
        QuantizePreset::Fraction(1, 16),
        ProjectFile::default(),
        MappingFile::default(),
        None,
    )
    .expect("document")
}

/// 极简 SMF 字节读取：返回 tick 0 通道 0 的 `pc:` / `on:key:vel` 顺序。
fn raw_tick0_events(bytes: &[u8]) -> Vec<String> {
    let mut pos = 14usize; // MThd(14)
    let tracks = u16::from_be_bytes([bytes[10], bytes[11]]) as usize;
    let mut out = Vec::new();
    for _ in 0..tracks {
        assert_eq!(&bytes[pos..pos + 4], b"MTrk");
        let len = u32::from_be_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let end = pos + 8 + len;
        let mut p = pos + 8;
        let mut tick = 0u32;
        let mut running = 0u8;
        while p < end {
            let (delta, used) = read_vlq(&bytes[p..]);
            p += used;
            tick += delta;
            let mut status = bytes[p];
            if status < 0x80 {
                status = running;
            } else {
                p += 1;
                if status < 0xF0 {
                    running = status;
                }
            }
            match status {
                0xFF => {
                    let kind = bytes[p];
                    p += 1;
                    let (l, used) = read_vlq(&bytes[p..]);
                    p += used + l as usize;
                    if kind == 0x2F {
                        break;
                    }
                }
                0xF0 | 0xF7 => {
                    let (l, used) = read_vlq(&bytes[p..]);
                    p += used + l as usize;
                }
                s if s < 0xF0 => {
                    let hi = s & 0xF0;
                    let ch = s & 0x0F;
                    let d1 = bytes[p];
                    let d2 = if matches!(hi, 0xC0 | 0xD0) {
                        p += 1;
                        None
                    } else {
                        p += 2;
                        Some(bytes[p - 1])
                    };
                    if tick == 0 && ch == 0 {
                        match hi {
                            0xC0 => out.push(format!("pc:{d1}")),
                            0x90 if d2.unwrap_or(0) > 0 => {
                                out.push(format!("on:{d1}:{}", d2.unwrap()))
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        pos = end;
    }
    out
}

fn read_vlq(b: &[u8]) -> (u32, usize) {
    let mut v = 0u32;
    let mut i = 0usize;
    loop {
        let byte = b[i];
        i += 1;
        v = (v << 7) | u32::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return (v, i);
        }
    }
}

fn program_for_notes(tags: &[String]) -> Vec<(u8, u8, u8)> {
    let mut program = 0u8;
    let mut out = Vec::new();
    for tag in tags {
        if let Some(p) = tag.strip_prefix("pc:") {
            program = p.parse().unwrap();
        } else if let Some(rest) = tag.strip_prefix("on:") {
            let mut it = rest.split(':');
            let key: u8 = it.next().unwrap().parse().unwrap();
            let vel: u8 = it.next().unwrap().parse().unwrap();
            out.push((key, vel, program));
        }
    }
    out
}

#[test]
fn descending_notes_delete_move_undo_redo_and_yin_roundtrip_keep_attribution() {
    let data = smf(&[
        pc(0, 0, 0),
        note_on(0, 72, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 80, 0),
        note_off(120, 72, 0),
        note_off(140, 60, 0),
    ]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let id72 = model.notes[72][0].id;
    let id60 = model.notes[60][0].id;
    let mut doc = doc_from(model);
    assert_eq!(doc.model().tracks[1].tick_orders[0].notes, vec![id72, id60]);

    // 删除前一个高音：剩余低音仍归 PC=40。
    let before = doc.capture_snapshot();
    let action = doc.delete_note_by_id(72, 0, 1, id72).expect("delete");
    doc.push_undo(action, "delete", before);
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(doc.model()).unwrap());
    let assigned = program_for_notes(&tags);
    assert_eq!(assigned, vec![(60, 80, 40)], "删除前音后归属：{tags:?}");

    // 撤销恢复完整顺序与正确归属。
    assert!(doc.undo());
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(doc.model()).unwrap());
    let assigned = program_for_notes(&tags);
    assert!(
        assigned.contains(&(72, 100, 0)) && assigned.contains(&(60, 80, 40)),
        "{tags:?}"
    );

    // 重做再次删除，仍保持低音归属 PC=40。
    assert!(doc.redo());
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(doc.model()).unwrap());
    assert_eq!(program_for_notes(&tags), vec![(60, 80, 40)], "{tags:?}");

    // 撤销后保存 .yin 并重开：稀疏身份与音符 id 一并保留，导出归属不变。
    assert!(doc.undo());
    let yin = yinhe_yin::save_yin_bytes(doc.model()).expect("save yin");
    let reopened = yinhe_yin::load_yin_bytes(&yin).expect("load yin");
    assert_eq!(
        reopened.tracks[1].tick_orders[0].notes,
        vec![id72, id60],
        ".yin 必须保留稀疏音符身份"
    );
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(&reopened).unwrap());
    let assigned = program_for_notes(&tags);
    assert!(
        assigned.contains(&(72, 100, 0)) && assigned.contains(&(60, 80, 40)),
        "{tags:?}"
    );

    // 时间移动高音到下一 tick：tick0 剩余低音仍归 PC=40，移动后的音符位于 tick50。
    doc.edit.selected.add_rect_track(0, 1, 72, 72, 1, 1);
    let before = doc.capture_snapshot();
    let action = doc.move_selected_notes(50, 0).expect("move time");
    doc.push_undo(action, "move", before);
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(doc.model()).unwrap());
    assert_eq!(program_for_notes(&tags), vec![(60, 80, 40)], "{tags:?}");
    assert!(doc.model().notes[72][0].start_tick == 50);
    assert!(doc.undo());
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(doc.model()).unwrap());
    let assigned = program_for_notes(&tags);
    assert!(
        assigned.contains(&(72, 100, 0)) && assigned.contains(&(60, 80, 40)),
        "{tags:?}"
    );
    assert!(doc.redo());
    assert!(doc.model().notes[72][0].start_tick == 50);

    // 撤销时间移动；音高移动（72→74）仍应保留原有冲突顺序。
    assert!(doc.undo());
    doc.edit.selected.clear();
    doc.edit.selected.add_rect_track(0, 1, 72, 72, 1, 1);
    let before = doc.capture_snapshot();
    let action = doc.move_selected_notes(0, 2).expect("move pitch");
    doc.push_undo(action, "move pitch", before);
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(doc.model()).unwrap());
    let i_74 = tags.iter().position(|t| t == "on:74:100").expect("74");
    let i_pc40 = tags.iter().position(|t| t == "pc:40").expect("pc40");
    let i_60 = tags.iter().position(|t| t == "on:60:80").expect("60");
    assert!(
        i_74 < i_pc40 && i_pc40 < i_60,
        "音高移动后顺序错乱：{tags:?}"
    );
    assert!(doc.undo());
    assert!(doc.model().notes[72].iter().any(|n| n.id == id72));
}

#[test]
fn duplicate_notes_delete_first_undo_redo_save_reopen_keep_remaining_attribution() {
    let data = smf(&[
        pc(0, 0, 0),
        note_on(0, 60, 100, 0),
        pc(0, 40, 0),
        note_on(0, 60, 100, 0),
        note_off(120, 60, 0),
        note_off(120, 60, 0),
    ]);
    let model = yinhe_midi::parse_bytes(&data).expect("parse");
    let ids: Vec<u32> = model.notes[60]
        .iter()
        .filter(|n| n.start_tick == 0 && n.track == 1)
        .map(|n| n.id)
        .collect();
    assert_eq!(ids.len(), 2);
    let mut doc = doc_from(model);
    assert_eq!(doc.model().tracks[1].tick_orders[0].notes, ids);

    let before = doc.capture_snapshot();
    let action = doc
        .delete_note_by_id(60, 0, 1, ids[0])
        .expect("delete first duplicate");
    doc.push_undo(action, "delete", before);
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(doc.model()).unwrap());
    assert_eq!(
        program_for_notes(&tags),
        vec![(60, 100, 40)],
        "删除前一个重复音符后剩余者应归 PC=40：{tags:?}"
    );

    assert!(doc.undo());
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(doc.model()).unwrap());
    let pcs: Vec<usize> = tags
        .iter()
        .enumerate()
        .filter(|(_, t)| t.starts_with("pc:"))
        .map(|(i, _)| i)
        .collect();
    let notes: Vec<usize> = tags
        .iter()
        .enumerate()
        .filter(|(_, t)| t.starts_with("on:"))
        .map(|(i, _)| i)
        .collect();
    assert!(
        pcs[0] < notes[0] && notes[0] < pcs[1] && pcs[1] < notes[1],
        "撤销恢复重复音符两侧 PC：{tags:?}"
    );

    assert!(doc.redo());
    let yin = yinhe_yin::save_yin_bytes(doc.model()).expect("save");
    let reopened = yinhe_yin::load_yin_bytes(&yin).expect("load");
    let tags = raw_tick0_events(&yinhe_midi::write_to_bytes(&reopened).unwrap());
    assert_eq!(program_for_notes(&tags), vec![(60, 100, 40)], "{tags:?}");
    let remaining: Vec<u32> = reopened.notes[60]
        .iter()
        .filter(|n| n.start_tick == 0 && n.track == 1)
        .map(|n| n.id)
        .collect();
    assert_eq!(remaining, vec![ids[1]], "保存重开保留剩余重复音符身份");
}
