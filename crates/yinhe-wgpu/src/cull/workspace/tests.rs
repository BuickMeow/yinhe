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
    use std::sync::atomic::Ordering;

    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut pool = WorkspacePool::new(&device, false);
    let budget = GpuBudget::new(&device);
    let e = [(60u8, 2u32, 60u64)];

    // 前 3 帧依次占用三个槽位：用受控在途计数固定「GPU 尚未完成」的状态，
    // 不依赖完成回调的执行时机（queue.submit 自身也可能触发旧回调）。
    let mut slots = Vec::new();
    for expected in 0..3 {
        let slot = pool.begin_frame(&budget, &e).expect("layout frame");
        assert_eq!(slot, expected, "在途槽位不应被下一帧覆盖");
        let ws = pool.slots[slot].as_ref().expect("slot");
        ws.pending.fetch_add(1, Ordering::AcqRel);
        slots.push(slot);
    }
    let (allocs, resident, peak, in_flight, last_bytes) = pool.stats();
    assert_eq!(allocs, 3);
    assert!(resident > 0 && peak >= resident);
    assert_eq!(in_flight, 3, "三个槽位均在途");
    assert!(last_bytes > 0);

    // 全部槽位在途：提交一次 GPU 工作，完成回调释放受控在途计数；
    // begin_frame 必须 poll 等待回收后复用已有槽位，不新增分配。
    let enc = device.create_command_encoder(&Default::default());
    queue.submit([enc.finish()]);
    for slot in &slots {
        let pending = Arc::clone(&pool.slots[*slot].as_ref().expect("slot").pending);
        queue.on_submitted_work_done(move || {
            pending.fetch_sub(1, Ordering::AcqRel);
        });
    }
    let slot4 = pool.begin_frame(&budget, &e).expect("4th frame");
    assert!(slot4 < 3, "poll 回收后应复用已有槽位");
    let (allocs4, _, _, in_flight4, _) = pool.stats();
    assert_eq!(allocs4, 3, "回收后应复用槽位容量");
    assert_eq!(in_flight4, 0, "完成回调释放在途计数");

    // 真实提交登记：frame_submitted 增加在途引用，GPU 完成后由回调释放。
    let enc = device.create_command_encoder(&Default::default());
    queue.submit([enc.finish()]);
    pool.frame_submitted(&queue);
    let (_, _, _, in_flight_submitted, _) = pool.stats();
    assert_eq!(in_flight_submitted, 1, "提交后登记一个在途引用");
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let (_, _, _, in_flight_done, _) = pool.stats();
    assert_eq!(in_flight_done, 0, "GPU 完成后回调释放在途引用");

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
