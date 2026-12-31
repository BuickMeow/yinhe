//! 按键流式构建与上传：工作线程 bounded 构建、有界通道交付、主线程消费、
//! 取消/失败收束与按已上传字节触发的提交节奏。
//!
//! 这里不决定“构建哪些层/为什么上传”，由调用者提供构建与上传闭包：
//! 首次装载构建原始层+全部摘要，显隐重建只构建摘要。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use yinhe_types::KEY_COUNT;

/// 流式上传每批在 GPU 队列中积压的写入字节上限；超过即提交等待 GPU，
/// 限制 staging 不随整曲上传线性增长。
pub(super) const STREAM_FLUSH_BYTES: u64 = 64 * 1024 * 1024;
/// 构建线程向主线程交付结果的有界通道深度。
const CHANNEL_DEPTH: usize = 2;

/// 流式加载统计（基准/诊断）：在途已构建临时实例峰值、写入与 flush 次数。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StreamingLoadStats {
    pub temp_peak_bytes: u64,
    pub temp_built_bytes: u64,
    pub keys_uploaded: u32,
    pub flushes: u32,
    pub flush_bytes: u64,
    /// 主线程等待后台构建交付的墙钟累计（ms）。
    pub recv_wait_ms: f64,
    /// 主线程消费/写入 GPU 实例的墙钟累计（ms）。
    pub upload_ms: f64,
    /// 提交并等待 GPU 的墙钟累计（ms）。
    pub flush_ms: f64,
}

/// 运行一次按 key 的流式构建上传。
///
/// - `build` 在工作线程并行调用，按 `key` 产生载荷；返回载荷时由 `payload_bytes`
///   计入在途临时内存峰值，直到主线程消费完才扣减；
/// - `upload` 在主线程按接收顺序消费；返回 `false` 视为消费失败，立刻停止；
/// - 待写字节达到 `STREAM_FLUSH_BYTES` 或收尾时调用 `flush`（提交+等待 GPU）；
/// - `cancel` 为外部取消标志；取消/失败会丢弃接收端，使阻塞在通道发送上的
///   生产者拿到发送错误并退出；正在构建的单个 key 会完成当前构建后才退出。
///
/// 返回 `true` 仅当所有 key 都被构建并成功消费且未被取消。
#[allow(clippy::too_many_arguments)] // 上下文与回调透传，见 AGENTS 约定
pub(super) fn run_key_stream<T, C, B, S, U, F>(
    ctx: &mut C,
    cancel: Option<&AtomicBool>,
    build: B,
    payload_bytes: S,
    mut upload: U,
    mut flush: F,
    stats_out: Option<&mut StreamingLoadStats>,
) -> bool
where
    T: Send,
    B: Fn(u8) -> T + Sync,
    S: Fn(&T) -> u64 + Sync,
    U: FnMut(&mut C, u8, T) -> bool,
    F: FnMut(&mut C),
{
    let aborted = Arc::new(AtomicBool::new(false));
    let temp_live = Arc::new(AtomicU64::new(0));
    let temp_peak = Arc::new(AtomicU64::new(0));
    let temp_built = Arc::new(AtomicU64::new(0));
    let (tx, rx) = std::sync::mpsc::sync_channel::<(u8, T, u64)>(CHANNEL_DEPTH);
    let next_key = Arc::new(AtomicUsize::new(0));
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(KEY_COUNT);
    let mut stats = StreamingLoadStats::default();
    let mut pending_bytes = 0u64;
    let mut uploaded_any = false;
    let mut ok = true;

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let tx = tx.clone();
            let next_key = next_key.clone();
            let aborted_worker = aborted.clone();
            let temp_live = temp_live.clone();
            let temp_peak = temp_peak.clone();
            let temp_built = temp_built.clone();
            let build = &build;
            let payload_bytes = &payload_bytes;
            handles.push(scope.spawn(move || {
                loop {
                    if aborted_worker.load(Ordering::Relaxed)
                        || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                    {
                        break;
                    }
                    let key = next_key.fetch_add(1, Ordering::Relaxed);
                    if key >= KEY_COUNT {
                        break;
                    }
                    let payload = build(key as u8);
                    if aborted_worker.load(Ordering::Relaxed)
                        || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                    {
                        break;
                    }
                    let bytes = payload_bytes(&payload);
                    temp_built.fetch_add(bytes, Ordering::Relaxed);
                    let live = temp_live.fetch_add(bytes, Ordering::Relaxed) + bytes;
                    temp_peak.fetch_max(live, Ordering::Relaxed);
                    if tx.send((key as u8, payload, bytes)).is_err() {
                        temp_live.fetch_sub(bytes, Ordering::Relaxed);
                        break;
                    }
                }
            }));
        }
        drop(tx);

        loop {
            let recv_start = std::time::Instant::now();
            let received = rx.recv();
            stats.recv_wait_ms += recv_start.elapsed().as_secs_f64() * 1000.0;
            let Ok((key, payload, bytes)) = received else {
                break;
            };
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                aborted.store(true, Ordering::Relaxed);
                ok = false;
                temp_live.fetch_sub(bytes, Ordering::Relaxed);
                break;
            }
            let upload_start = std::time::Instant::now();
            let consumed = upload(ctx, key, payload);
            stats.upload_ms += upload_start.elapsed().as_secs_f64() * 1000.0;
            temp_live.fetch_sub(bytes, Ordering::Relaxed);
            uploaded_any = true;
            stats.keys_uploaded += 1;
            pending_bytes += bytes;
            if pending_bytes >= STREAM_FLUSH_BYTES {
                let flush_start = std::time::Instant::now();
                flush(ctx);
                stats.flush_ms += flush_start.elapsed().as_secs_f64() * 1000.0;
                stats.flushes += 1;
                stats.flush_bytes += pending_bytes;
                pending_bytes = 0;
            }
            if !consumed {
                ok = false;
                aborted.store(true, Ordering::Relaxed);
                break;
            }
        }
        drop(rx);
        aborted.store(true, Ordering::Relaxed);
        for handle in handles {
            let _ = handle.join();
        }
    });

    if pending_bytes > 0 || uploaded_any {
        let flush_start = std::time::Instant::now();
        flush(ctx);
        stats.flush_ms += flush_start.elapsed().as_secs_f64() * 1000.0;
        stats.flushes += 1;
        stats.flush_bytes += pending_bytes;
    }
    stats.temp_peak_bytes = temp_peak.load(Ordering::Relaxed);
    stats.temp_built_bytes = temp_built.load(Ordering::Relaxed);
    if let Some(out) = stats_out {
        *out = stats;
    }
    ok && !cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests;
