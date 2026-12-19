use super::*;
use crate::cull::tests::headless_device;

#[test]
fn plan_frame_slices_aligns_args_and_packs_offsets() {
    let entries = [(60u8, 3u32, 60u64), (61, 2, 40)];
    let (vis, args, layouts) = plan_frame_slices(&entries);
    assert_eq!(vis, 3 * 1024 + 2 * 1024);
    let l60 = layouts[60].expect("60");
    let l61 = layouts[61].expect("61");
    assert_eq!((l60.visible_offset, l60.visible_bytes()), (0, 3072));
    assert_eq!((l61.visible_offset, l61.visible_bytes()), (3072, 2048));
    assert_eq!((l60.args_offset, l60.args_bytes()), (0, 180));
    // 180B 起点后按 256B 对齐再放下一 key 的 args。
    assert_eq!((l61.args_offset, l61.args_bytes()), (256, 80));
    assert_eq!(args, 512, "总 args 需求也按 256B 对齐");
    assert_eq!(l60.args_per_chunk, 60);
    assert_eq!(l61.args_per_chunk, 40);
    assert!(layouts[0].is_none());

    let (vis0, args0, empty) = plan_frame_slices(&[(5u8, 0u32, 60u64)]);
    assert_eq!((vis0, args0), (0, 0));
    assert!(
        empty.iter().all(Option::is_none),
        "零 chunk 的 key 不占布局"
    );
}

#[test]
fn ring_keeps_slots_inflight_until_poll_and_reuses_after_completion() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut pool = WorkspacePool::new(&device, false);
    let budget = GpuBudget::new(&device);
    let e = [(60u8, 2u32, 60u64)];

    let mut slots = Vec::new();
    for _ in 0..3 {
        let slot = pool.begin_frame(&budget, &e).expect("layout frame");
        slots.push(slot);
        let enc = device.create_command_encoder(&Default::default());
        queue.submit([enc.finish()]);
        pool.frame_submitted(&queue);
    }
    slots.sort_unstable();
    assert_eq!(slots, vec![0, 1, 2], "在途槽位不应被下一帧覆盖");
    let (allocs, resident, peak, in_flight, last_bytes) = pool.stats();
    assert_eq!(allocs, 3);
    assert!(resident > 0 && peak >= resident);
    assert!(in_flight <= 3);
    assert!(last_bytes > 0);

    // 第 4 帧三个槽位都在途：poll 等回收后复用已有槽位，不再新增分配。
    let slot4 = pool.begin_frame(&budget, &e).expect("4th frame");
    assert!(slot4 < 3);
    let (allocs4, _, _, in_flight4, _) = pool.stats();
    assert_eq!(allocs4, 3, "poll 回收后应复用槽位容量");
    assert_eq!(in_flight4, 0, "poll 完成后在途计数归零");

    // 更大本帧需求会触发槽位重分配；clear 清空布局与槽位。
    let big = [(60u8, 256u32, 60u64)];
    let _ = pool.begin_frame(&budget, &big).expect("big frame");
    assert!(pool.frame_layout(60).unwrap().visible_bytes() > 2 * 1024);
    pool.clear_frame();
    assert!(pool.frame_layout(60).is_none());
    pool.clear();
    let stats = pool.stats();
    assert_eq!(stats, (0, 0, 0, 0, 0));
}
