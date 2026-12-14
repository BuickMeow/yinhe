use super::*;
use yinhe_test_helpers::make_midi;

/// 旧实现：整体四元组比较排序（含选中置顶）。
fn legacy(insts: &mut [NoteInstance], track_selected: &std::collections::HashSet<u16>) {
    insts.sort_unstable_by(|a, b| {
        let sa = track_selected.contains(&track_of(a));
        let sb = track_selected.contains(&track_of(b));
        sa.cmp(&sb)
            .then_with(|| {
                if sa {
                    track_of(b).cmp(&track_of(a))
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then(a.start_tick.cmp(&b.start_tick))
            .then(b.end_tick.cmp(&a.end_tick))
            .then(a.velocity().cmp(&b.velocity()))
            .then(track_of(a).cmp(&track_of(b)))
    });
}

/// 合成密集段基准：单个 key 在视口窗口内的实例构建成本（不加载真实大文件）。
///
/// `cargo test -p yinhe-wgpu --release bench_dense_key_build -- --ignored --nocapture`
/// 环境变量 `YIN_BENCH_NOTES` 可调窗口内音符数（默认 200 万）。
#[test]
#[ignore]
fn bench_dense_key_build() {
    let n = std::env::var("YIN_BENCH_NOTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000_000usize);
    // 密集黑乐谱形态：同一 key、每 8 个音符共享一个起点（和弦），
    // start 严格递增 → 与 NoteSource 的「按 start_tick 升序」约定一致。
    let raw: Vec<(u8, u32, u32, u16, u8)> = (0..n)
        .map(|i| {
            let start = (i / 8) as u32;
            (60u8, start, start + 1 + (i % 8) as u32, (i % 8) as u16, 100)
        })
        .collect();
    let midi = make_midi(raw);
    let visible = vec![true; 8];
    let hidden = std::collections::HashSet::new();
    let selected_tracks = std::collections::HashSet::new();

    // 预热一次（分配器/页错误），随后测 3 次取最小值。
    // 两条路径都测：选中集合空（`sort_key_z_order`）与桌面实际传入的
    // 「主音轨置顶」（`sort_key_z_order_selected`）。
    let selected_one: std::collections::HashSet<u16> = [0u16].into_iter().collect();
    for (label, tracks) in [("plain", &selected_tracks), ("selected-top", &selected_one)] {
        let mut best = f64::MAX;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let out = build_key_notes_in_range(
                &midi,
                60,
                0,
                u32::MAX,
                &hidden,
                &visible,
                None,
                Some(tracks),
            );
            let dt = t.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(out.len(), n);
            best = best.min(dt);
        }
        println!(
            "[bench] dense key build [{label}]: n={n} best={best:.2}ms ({:.2} ns/note)",
            best * 1e6 / n as f64
        );
    }
}

/// 对照基准：旧「整体比较排序」vs 新「同起点段排序」，同一份合成数据。
///
/// `cargo test -p yinhe-wgpu --release bench_dense_key_build -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_dense_z_order_legacy_vs_new() {
    let n = std::env::var("YIN_BENCH_NOTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000_000usize);
    // 与 bench_dense_key_build 同形态：每 8 个音符共享起点，start 升序。
    let base: Vec<NoteInstance> = (0..n)
        .map(|i| {
            let start = (i / 8) as u32;
            NoteInstance {
                start_tick: start,
                end_tick: start + 1 + (i % 8) as u32,
                packed: NoteInstance::pack(60, (i % 8) as u16, 100),
            }
        })
        .collect();
    let selected: std::collections::HashSet<u16> = [0u16].into_iter().collect();

    let measure = |f: &dyn Fn(&mut [NoteInstance])| {
        let mut best = f64::MAX;
        for _ in 0..3 {
            let mut data = base.clone();
            let t = std::time::Instant::now();
            f(&mut data);
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        best
    };
    let old_ms = measure(&|d| legacy(d, &selected));
    let new_ms = measure(&|d| sort_key_z_order_selected(d, &selected));
    println!("[bench] z-order n={n}: legacy={old_ms:.2}ms new={new_ms:.2}ms");

    // 结果必须逐元素一致（同一全序）。
    let mut a = base.clone();
    let mut b = base.clone();
    legacy(&mut a, &selected);
    sort_key_z_order_selected(&mut b, &selected);
    assert_eq!(a, b, "新排序结果必须与旧的整体排序逐元素一致");
}

/// 回归：新「同起点段排序」必须与旧的「整体比较排序」逐元素一致。
///
/// 覆盖三件容易出错的事：选中高亮位（bit31 在 start_tick 里）、选中轨道
/// 置顶（轨道降序）、同起点多音符的确定顺序。旧实现整体比较排序很慢
/// （2M 音符 ~500ms），这里用小数据保住语义。
#[test]
fn z_order_runs_match_full_sort() {
    // 起点升序（NoteSource 契约），同起点多音符 + 部分音符带选中高亮位。
    let mut base = Vec::new();
    for start in 0u32..40 {
        for j in 0u32..4 {
            let track = (j % 3) as u16;
            let mut inst = NoteInstance {
                start_tick: start * 10,
                end_tick: start * 10 + 1 + j * 3,
                packed: NoteInstance::pack(60, track, (100 - j * 4) as u8),
            };
            inst.set_selected(start % 5 == 0 && j % 2 == 0);
            base.push(inst);
        }
    }
    for ts in [
        std::collections::HashSet::new(),
        [0u16].into_iter().collect::<std::collections::HashSet<_>>(),
        [0u16, 2].into_iter().collect(),
    ] {
        let mut want = base.clone();
        let mut got = base.clone();
        legacy(&mut want, &ts);
        sort_key_z_order_selected(&mut got, &ts);
        assert_eq!(
            got, want,
            "选中轨道集合 {ts:?} 下的 z-order 必须与旧实现一致"
        );
        let mut want_plain = base.clone();
        let mut got_plain = base.clone();
        legacy(&mut want_plain, &std::collections::HashSet::new());
        sort_key_z_order(&mut got_plain);
        assert_eq!(got_plain, want_plain, "无选中轨道时的 z-order 必须一致");
    }
}
