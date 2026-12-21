//! 渲染线程预计算的力度摘要快照发布区。
//!
//! 快照自带数据身份（`VelocitySnapshot::data_key`）与覆盖窗口；
//! Dart / 场景侧只按当前文档/可见轨键校验，不依赖额外平行的键字段。

use std::sync::{Arc, Mutex, OnceLock};

use yinhe_wgpu::VelocitySnapshot;

static CELL: OnceLock<Mutex<Option<Arc<VelocitySnapshot>>>> = OnceLock::new();

fn cell() -> &'static Mutex<Option<Arc<VelocitySnapshot>>> {
    CELL.get_or_init(|| Mutex::new(None))
}

/// 发布一份快照（渲染线程每帧调用；Arc clone 很便宜）。
pub fn publish(snapshot: Arc<VelocitySnapshot>) {
    if let Ok(mut slot) = cell().lock() {
        *slot = Some(snapshot);
    }
}

/// 文档切换 / 摘要清空时调用，避免旧的可见性结果残留。
pub fn clear() {
    if let Ok(mut slot) = cell().lock() {
        *slot = None;
    }
}

/// 取与当前数据身份匹配的快照；不匹配（后台未完成或已过期）返回 None。
pub fn get(data_key: u64) -> Option<Arc<VelocitySnapshot>> {
    let slot = cell().lock().ok()?;
    slot.as_ref()
        .filter(|snapshot| snapshot.data_key() == data_key)
        .cloned()
}
