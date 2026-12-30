//! 模态弹窗输入封锁状态：按视口登记主模态、应用级全局锁与输入封锁判定。
//!
//! 模态外壳与视图输入层共用同一份状态；视图交互只读取封锁结果，不依赖弹窗外壳。

use std::collections::BTreeMap;

use eframe::egui;

/// 模态封锁范围。
///
/// - `Viewport`：只封锁所属窗口（例如浮动 AR 的新建音轨弹窗不会拦住主窗口）；
/// - `Application`：全局错误 / 未保存确认等必须跨所有窗口封锁输入。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModalScope {
    Viewport,
    Application,
}

#[derive(Clone, Debug)]
pub(crate) struct ModalSlot {
    pub(crate) id: egui::Id,
    frame: u64,
    doc_id: Option<u64>,
}

#[derive(Clone, Default)]
struct ModalRegistry {
    /// 每个视口当前的主模态；同一窗口同一时间只允许一个。
    slots: BTreeMap<egui::ViewportId, ModalSlot>,
    /// 应用级封锁（错误弹窗、未保存确认等）；即使显示在另一视口也锁住全部窗口。
    global_locks: BTreeMap<u64, u64>,
}

fn registry_id() -> egui::Id {
    egui::Id::unique("yinhe_internal_modal_registry")
}

fn slot_live(frame: u64, now: u64) -> bool {
    now <= frame.saturating_add(1)
}

fn cleanup_registry(reg: &mut ModalRegistry, now: u64) {
    reg.slots.retain(|_, slot| slot_live(slot.frame, now));
    reg.global_locks.retain(|_, frame| slot_live(*frame, now));
}

fn has_live_application_lock(reg: &ModalRegistry, now: u64) -> bool {
    reg.global_locks
        .values()
        .any(|&frame| slot_live(frame, now))
}

/// 为应用级窗口（如独立的未保存确认 viewport）登记封锁。
/// 需在窗口显示期间每帧调用；不调用后最多保留 1 帧以吞掉关闭点击。
pub(crate) fn lock_application(ctx: &egui::Context, id: egui::Id) {
    let now = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        let reg = d.get_temp_mut_or_default::<ModalRegistry>(registry_id());
        cleanup_registry(reg, now);
        reg.global_locks.insert(id.value(), now);
    });
}

/// 任一视口当前是否有内部模态打开（用于暂停 macOS 原生菜单加速键）。
pub(crate) fn any_modal_open(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    ctx.data(|d| {
        d.get_temp::<ModalRegistry>(registry_id())
            .is_some_and(|reg| {
                has_live_application_lock(&reg, now)
                    || reg.slots.values().any(|slot| slot_live(slot.frame, now))
            })
    })
}

/// 当前视口主模态绑定的文档身份（没有则 None）。
pub(crate) fn active_modal_doc(ctx: &egui::Context) -> Option<u64> {
    let now = ctx.cumulative_frame_nr();
    let vp = ctx.viewport_id();
    ctx.data(|d| {
        d.get_temp::<ModalRegistry>(registry_id())
            .and_then(|reg| reg.slots.get(&vp).cloned())
            .filter(|slot| slot_live(slot.frame, now))
            .and_then(|slot| slot.doc_id)
    })
}

/// 内部模态弹窗是否封锁当前视口输入。
///
/// 普通业务弹窗只封锁所属视口；应用级封锁（错误/未保存确认）封锁所有视口。
/// 上一帧快照保留到下一帧，点击遮罩关闭弹窗的那次点击不会穿透到底层 PR/AR。
pub(crate) fn blocks_input(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    let vp = ctx.viewport_id();
    ctx.data(|d| {
        d.get_temp::<ModalRegistry>(registry_id())
            .is_some_and(|reg| {
                has_live_application_lock(&reg, now)
                    || reg
                        .slots
                        .get(&vp)
                        .is_some_and(|slot| slot_live(slot.frame, now))
            })
    })
}

pub(crate) fn claim(
    ctx: &egui::Context,
    id: egui::Id,
    scope: ModalScope,
    doc_id: Option<u64>,
) -> bool {
    let now = ctx.cumulative_frame_nr();
    let vp = ctx.viewport_id();
    ctx.data_mut(|d| {
        let reg = d.get_temp_mut_or_default::<ModalRegistry>(registry_id());
        cleanup_registry(reg, now);
        if scope == ModalScope::Viewport && has_live_application_lock(reg, now) {
            return false;
        }
        if scope == ModalScope::Viewport
            && let Some(slot) = reg.slots.get(&vp)
            && slot.id != id
        {
            return false;
        }
        reg.slots.insert(
            vp,
            ModalSlot {
                id,
                frame: now,
                doc_id,
            },
        );
        if scope == ModalScope::Application {
            reg.global_locks.insert(id.value(), now);
        }
        true
    })
}

pub(crate) fn release_slot(ctx: &egui::Context, vp: egui::ViewportId) -> Option<ModalSlot> {
    ctx.data_mut(|d| {
        let reg = d.get_temp_mut_or_default::<ModalRegistry>(registry_id());
        let slot = reg.slots.remove(&vp)?;
        reg.global_locks.remove(&slot.id.value());
        Some(slot)
    })
}
