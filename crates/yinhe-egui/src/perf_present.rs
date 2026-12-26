//! 把 wgpu 的 present 时刻接入帧探针。
//!
//! `egui-wgpu` 在 `queue.present()` 前后用 `profiling::scope!("present")`
//! 包住调用。启用 `profiling` 的 tracing 后端后，这个 scope 会变成 tracing
//! span；本层在 span 关闭时记录时间戳。span 本身不产生日志事件，原有 fmt
//! 输出不变。
//!
//! 记录的是 present 调用返回，不是扫描输出（scan-out）。probe 输出字段
//! 用 `ui2p` / `c2p` 等名字，不把它说成“屏幕已显示”。

use tracing::span::Id;
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::util::SubscriberInitExt;

struct PresentSpanLayer;

impl<S> Layer<S> for PresentSpanLayer
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        if ctx.span(&id).is_some_and(|span| span.name() == "present") {
            yinhe_memtrace::perf_probe::record_present();
            #[cfg(feature = "tracy")]
            tracy_client::frame_mark();
        }
    }
}

/// 安装 fmt 日志 + present 计时层（替代裸 `tracing_subscriber::fmt()`）。
pub(crate) fn init(env_filter: tracing_subscriber::EnvFilter) {
    use tracing_subscriber::layer::SubscriberExt as _;
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(env_filter))
        .with(PresentSpanLayer)
        .init();
}
