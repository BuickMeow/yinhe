use super::*;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct OrderedContext {
    uploaded: Vec<u8>,
    flush_sizes: Vec<u64>,
}

#[test]
fn streams_every_key_once_with_bounded_channel_and_flushes() {
    let mut ctx = OrderedContext {
        uploaded: Vec::new(),
        flush_sizes: Vec::new(),
    };
    let mut stats = StreamingLoadStats::default();
    // 仅作为统计口径的虚拟大小：每 4 个 key 达到 64MiB 提交阈值。
    let per_key = STREAM_FLUSH_BYTES / 4;
    let ok = run_key_stream(
        &mut ctx,
        None,
        |key| key,
        move |_: &u8| per_key,
        |ctx, key, payload| {
            assert_eq!(key, payload, "每个交付载荷必须对应其构建 key");
            ctx.uploaded.push(key);
            true
        },
        |ctx| ctx.flush_sizes.push(STREAM_FLUSH_BYTES),
        Some(&mut stats),
    );
    assert!(ok);
    let mut sorted = ctx.uploaded.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..KEY_COUNT).map(|k| k as u8).collect::<Vec<_>>());
    // 256 key / 4 = 64 次达到预算提交，收尾再提交一次。
    assert_eq!(stats.keys_uploaded, KEY_COUNT as u32);
    assert_eq!(stats.flushes, 65);
    assert_eq!(stats.flush_bytes, KEY_COUNT as u64 * per_key);
    assert_eq!(ctx.flush_sizes.len(), 65);
    assert_eq!(stats.temp_built_bytes, KEY_COUNT as u64 * per_key);
    // 通道深度 2 与并发构建上界保证在途临时数据远小于整曲。
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(KEY_COUNT) as u64;
    assert!(stats.temp_peak_bytes >= per_key);
    assert!(stats.temp_peak_bytes < stats.temp_built_bytes);
    assert!(
        stats.temp_peak_bytes <= (workers + CHANNEL_DEPTH as u64 + 2) * per_key,
        "在途峰值受工作线程数 + 通道深度约束"
    );
}

struct Droppable {
    live: Arc<AtomicUsize>,
}
impl Droppable {
    fn new(live: &Arc<AtomicUsize>) -> Self {
        live.fetch_add(1, Ordering::SeqCst);
        Self {
            live: Arc::clone(live),
        }
    }
}
impl Drop for Droppable {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

#[test]
fn consumer_failure_wakes_blocked_producers_and_drops_payloads() {
    let live = Arc::new(AtomicUsize::new(0));
    let built = std::sync::Arc::new(AtomicUsize::new(0));
    let upload_calls = std::sync::Arc::new(AtomicUsize::new(0));
    let progress = std::sync::Arc::new(Mutex::new(true));
    let started = Instant::now();
    let mut flush_count = 0u32;
    let built_producer = built.clone();
    let built_consumer = built.clone();
    let live_producer = Arc::clone(&live);
    let upload_worker = upload_calls.clone();
    let progress_worker = progress.clone();
    let ok = run_key_stream(
        &mut flush_count,
        None,
        move |_key| {
            built_producer.fetch_add(1, Ordering::SeqCst);
            Droppable::new(&live_producer)
        },
        |_payload: &Droppable| 1,
        move |_ctx, _key, _payload| {
            upload_worker.fetch_add(1, Ordering::SeqCst);
            // 等待工作线程填满有界通道并阻塞在 send 上，再模拟消费者失败。
            let deadline = Instant::now() + Duration::from_secs(2);
            while built_consumer.load(Ordering::SeqCst) < 4 && Instant::now() < deadline {
                std::thread::yield_now();
            }
            *progress_worker.lock().unwrap() =
                built_consumer.load(Ordering::SeqCst) >= 4 && Instant::now() <= deadline;
            false
        },
        |ctx| *ctx += 1,
        None,
    );
    assert!(!ok, "消费者失败必须返回失败");
    assert!(
        *progress.lock().unwrap(),
        "通道满时生产者应已阻塞在 send，而不是等待整曲构建"
    );
    assert_eq!(upload_calls.load(Ordering::SeqCst), 1);
    assert!(
        built.load(Ordering::SeqCst) < KEY_COUNT,
        "失败后应丢弃接收端并唤醒阻塞生产者"
    );
    assert_eq!(live.load(Ordering::SeqCst), 0, "所有在途/排队载荷都已释放");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "失败不得等待超时"
    );
    assert_eq!(flush_count, 1, "已有写入仍需收尾 flush");
}

#[test]
fn cancel_stops_workers_and_releases_inflight_payloads() {
    let live = Arc::new(AtomicUsize::new(0));
    let cancel = AtomicBool::new(false);
    let built = std::sync::Arc::new(AtomicUsize::new(0));
    let uploaded = std::sync::Arc::new(AtomicUsize::new(0));
    let built_worker = built.clone();
    let uploaded_worker = uploaded.clone();
    let live_worker = Arc::clone(&live);
    let ok = run_key_stream(
        &mut (),
        Some(&cancel),
        move |_key| {
            built_worker.fetch_add(1, Ordering::SeqCst);
            Droppable::new(&live_worker)
        },
        |_payload: &Droppable| 1,
        |_ctx, _key, _payload| {
            // 交付顺序由并发构建决定，按已上传数量触发取消。
            if uploaded_worker.fetch_add(1, Ordering::SeqCst) + 1 == 10 {
                cancel.store(true, Ordering::SeqCst);
            }
            true
        },
        |_| {},
        None,
    );
    assert!(!ok, "外部取消不得报告整轮流式成功");
    assert_eq!(uploaded.load(Ordering::SeqCst), 10);
    assert!(
        built.load(Ordering::SeqCst) < KEY_COUNT,
        "取消后不再继续构建整曲"
    );
    assert_eq!(
        live.load(Ordering::SeqCst),
        0,
        "取消后所有在途临时载荷已释放"
    );

    let preset = AtomicBool::new(true);
    let live_after = Arc::new(AtomicUsize::new(0));
    let built_after = std::sync::Arc::new(AtomicUsize::new(0));
    let built_worker = built_after.clone();
    let live_after_worker = Arc::clone(&live_after);
    let ok = run_key_stream(
        &mut (),
        Some(&preset),
        move |_key| {
            built_worker.fetch_add(1, Ordering::SeqCst);
            Droppable::new(&live_after_worker)
        },
        |_payload: &Droppable| 1,
        |_ctx, _, _payload| true,
        |_| {},
        None,
    );
    assert!(!ok);
    assert_eq!(
        built_after.load(Ordering::SeqCst),
        0,
        "预先取消不得启动任何构建"
    );
    assert_eq!(live_after.load(Ordering::SeqCst), 0);
}
