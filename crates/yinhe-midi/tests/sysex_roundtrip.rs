//! SysEx 导入无损保留与 MIDI 导出往返集成测试（含未知厂商 SysEx 与 0xF7 续包）。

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

#[test]
fn sysex_preserved_and_exported_byte_for_byte() {
    // (tick, status, payload_after_varlen)
    let items: [(u32, u8, &[u8]); 4] = [
        (10, 0xF0, &[0x7E, 0x7F, 0x09, 0x01, 0xF7]),
        (20, 0xF0, &[0x55, 0x66, 0x7F, 0x01, 0x02, 0x03, 0xF7]), // 未知厂商私有 SysEx
        (
            30,
            0xF0,
            &[0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41, 0xF7],
        ), // GS Reset
        (40, 0xF7, &[0x01, 0x02, 0x03]),                         // 0xF7 续包 / Escape
    ];
    let mut body = Vec::new();
    let mut last = 0u32;
    for &(t, st, data) in &items {
        body.extend(vlq(t - last));
        last = t;
        body.push(st);
        body.extend(vlq(data.len() as u32));
        body.extend_from_slice(data);
    }
    // 补一对音符保证内容轨保留并参与导出
    body.extend([
        0x00, 0x90, 60, 100, 0x60, 0x80, 60, 0, 0x00, 0xFF, 0x2F, 0x00,
    ]);
    let mut smf = b"MThd".to_vec();
    smf.extend(6u32.to_be_bytes());
    smf.extend(0u16.to_be_bytes());
    smf.extend(1u16.to_be_bytes());
    smf.extend(480u16.to_be_bytes());
    smf.extend(b"MTrk");
    smf.extend((body.len() as u32).to_be_bytes());
    smf.extend(body);

    let model = yinhe_midi::parse_bytes(&smf).expect("import with sysex");
    assert_eq!(
        model.sysex_events.len(),
        items.len(),
        "导入必须保留全部 SysEx（含未知与 F7 续包）"
    );
    for (ev, &(t, st, data)) in model.sysex_events.iter().zip(items.iter()) {
        assert_eq!(ev.tick, t);
        assert_eq!(ev.status, st);
        assert_eq!(ev.data.as_slice(), data, "SysEx 载荷字节必须原样保留");
        assert!(
            (ev.track as usize) < model.tracks.len(),
            "track 归属索引有效"
        );
    }

    // 导出 MIDI → 再次导入 → SysEx 逐项一致（tick/status/字节无损）
    let out = yinhe_midi::write_to_bytes(&model).expect("export midi");
    let reimported = yinhe_midi::parse_bytes(&out).expect("re-import exported midi");
    assert_eq!(
        reimported.sysex_events.len(),
        items.len(),
        "MIDI 导出不得丢 SysEx"
    );
    for &(t, st, data) in &items {
        assert!(
            reimported
                .sysex_events
                .iter()
                .any(|e| e.tick == t && e.status == st && e.data.as_slice() == data),
            "重导后缺少 tick={t} status={st:#x} 的原始字节"
        );
    }

    // 空轨过滤开启时，挂在纯 SysEx 轨（无音符）上的 SysEx 也不应被剔除丢失
    let mut pure_sysex_smf = b"MThd".to_vec();
    pure_sysex_smf.extend(6u32.to_be_bytes());
    pure_sysex_smf.extend(0u16.to_be_bytes());
    pure_sysex_smf.extend(2u16.to_be_bytes());
    pure_sysex_smf.extend(480u16.to_be_bytes());
    // track0: 指挥轨 tempo
    let t0 = vec![
        0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, 0x00, 0xFF, 0x2F, 0x00,
    ];
    pure_sysex_smf.extend(b"MTrk");
    pure_sysex_smf.extend((t0.len() as u32).to_be_bytes());
    pure_sysex_smf.extend(t0);
    // track1: 只有一条 SysEx，没有任何音符/普通 CC
    let mut t1 = Vec::new();
    t1.extend(vlq(0));
    t1.push(0xF0);
    let payload = [0x55, 0x01, 0x02, 0xF7];
    t1.extend(vlq(payload.len() as u32));
    t1.extend(payload);
    t1.extend([0x00, 0xFF, 0x2F, 0x00]);
    pure_sysex_smf.extend(b"MTrk");
    pure_sysex_smf.extend((t1.len() as u32).to_be_bytes());
    pure_sysex_smf.extend(t1);

    let m2 = yinhe_midi::parse_bytes(&pure_sysex_smf).expect("pure sysex track import");
    assert_eq!(m2.sysex_events.len(), 1, "纯 SysEx 轨不得被丢弃");
    let out2 = yinhe_midi::write_to_bytes(&m2).expect("export pure sysex track");
    let re2 = yinhe_midi::parse_bytes(&out2).expect("reimport pure sysex");
    assert_eq!(re2.sysex_events.len(), 1, "空轨过滤不得删掉含 SysEx 的轨");
    assert_eq!(re2.sysex_events[0].data, m2.sysex_events[0].data);
}

#[test]
fn duplicate_identical_sysex_gets_distinct_session_ids_and_roundtrips() {
    let mut body = Vec::new();
    // 两条完全相同的 F0（同 tick 同载荷）+ 一条 F7 Escape。
    for _ in 0..2 {
        body.extend([0x00, 0xF0, 0x05, 0x7E, 0x7F, 0x09, 0x01, 0xF7]);
    }
    body.extend([0x00, 0xF7, 0x03, 0x80, 0xFF, 0x00]);
    body.extend([0x00, 0xFF, 0x2F, 0x00]);
    let mut smf = b"MThd".to_vec();
    smf.extend(6u32.to_be_bytes());
    smf.extend(0u16.to_be_bytes());
    smf.extend(1u16.to_be_bytes());
    smf.extend(480u16.to_be_bytes());
    smf.extend(b"MTrk");
    smf.extend((body.len() as u32).to_be_bytes());
    smf.extend(body);
    let model = yinhe_midi::parse_bytes(&smf).expect("parse");
    assert_eq!(model.sysex_events.len(), 3);
    let ids: std::collections::HashSet<u32> = model.sysex_events.iter().map(|e| e.id).collect();
    assert_eq!(ids.len(), 3, "重复事件也必须有显式唯一 id");
    assert!(ids.iter().all(|&id| id != 0));
    assert_eq!(model.sysex_events[0].data, model.sysex_events[1].data);
    assert_eq!(model.sysex_events[2].status, 0xF7);
    assert_eq!(model.sysex_events[2].data, vec![0x80, 0xFF, 0x00]);

    let out = yinhe_midi::write_to_bytes(&model).expect("export");
    let re = yinhe_midi::parse_bytes(&out).expect("reimport");
    assert_eq!(re.sysex_events.len(), 3);
    assert_eq!(re.sysex_events[0].data, model.sysex_events[0].data);
    assert_eq!(re.sysex_events[1].data, model.sysex_events[1].data);
    assert_eq!(re.sysex_events[2].status, 0xF7);
    assert_eq!(re.sysex_events[2].data, vec![0x80, 0xFF, 0x00]);
    let re_ids: std::collections::HashSet<u32> = re.sysex_events.iter().map(|e| e.id).collect();
    assert_eq!(re_ids.len(), 3);
    assert!(re_ids.iter().all(|&id| id != 0));
}
