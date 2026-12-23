use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::kind::ToastKind;
use super::model::{
    ErrorReport, LocalizedText, Notification, ProgressFade, ProgressOutcome, ProgressSource,
    ToastActionKind,
};

mod render;

#[cfg(test)]
mod tests;

pub const LOADING_PROGRESS_ID: u64 = 0x4C4F4144; // "LOAD"
pub const SAVE_PROGRESS_ID: u64 = 0x53415645; // "SAVE"
pub const EXPORT_PROGRESS_ID: u64 = 0x45585054; // "EXPT"
pub const MIDI_EXPORT_PROGRESS_ID: u64 = 0x4D455849; // "MEXI"
pub const FLP_EXPORT_PROGRESS_ID: u64 = 0x464C5058; // "FLPX"
pub const RESCALE_PROGRESS_ID: u64 = 0x5253434C; // "RSCL"
pub const FREEZE_PROGRESS_ID: u64 = 0x46525A45; // "FRZE"
pub const ENGINE_PROGRESS_ID: u64 = 0x454E474E; // "ENGN"
pub const ARCHIVE_PROGRESS_ID: u64 = 0x41524348; // "ARCH"

/// 错误队列上限：阻塞窗口逐条确认，异常情况下也不能无限堆积。
const MAX_ERRORS: usize = 32;
/// 普通结果通知自动收起时间；结束后主槽回到实时状态/活动任务。
const RESULT_TTL: Duration = Duration::from_secs(4);

/// 结果通知到期后的淡出时长；淡出期间条目保留供渲染层渐隐。
fn result_fade() -> Duration {
    Duration::from_secs_f32(crate::ui_kit::animation::duration::TOAST)
}

/// 标题栏通知：最多 6 个进行中的任务 + 1 条结果通知 + 若干常驻通知，
/// 不保存历史。错误不在这里展示，单独进阻塞队列（`front_error` / `pop_error`）。
pub struct Notifications {
    next_id: u64,
    /// 纯视觉过渡标识，不参与通知身份/队列语义。
    next_anim_id: u64,
    /// 进行中的任务 + 至多一条普通结果通知 + 常驻（sticky）通知。
    items: Vec<Notification>,
    /// 主槽显示的条目；失效时自动回退到最新的常驻通知，其次最后一个活动任务/结果通知。
    primary: Option<u64>,
    /// 多任务弹窗是否展开（点击 `+N`）。
    tasks_open: bool,
    /// 阻塞式错误队列，一次显示一条。
    errors: VecDeque<ErrorReport>,
    /// 本帧被点击、待 App 执行的动作。通知层不直接改 App 状态。
    pending_action: Option<ToastActionKind>,
}

impl Default for Notifications {
    fn default() -> Self {
        Self::new()
    }
}

impl Notifications {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            next_anim_id: 1,
            items: Vec::new(),
            primary: None,
            tasks_open: false,
            errors: VecDeque::new(),
            pending_action: None,
        }
    }

    pub(super) fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn alloc_anim_id(&mut self) -> u64 {
        let id = self.next_anim_id;
        self.next_anim_id += 1;
        id
    }

    pub(super) fn get(&self, id: u64) -> Option<&Notification> {
        self.items.iter().find(|n| n.id == id)
    }

    // ── 普通通知（结果反馈）──

    pub fn success(
        &mut self,
        title: impl Into<LocalizedText>,
        message: impl Into<LocalizedText>,
    ) -> u64 {
        self.push(ToastKind::Success, title, message)
    }

    /// 错误统一进阻塞队列，不再作为一条会自动消失的通知。
    pub fn error(
        &mut self,
        title: impl Into<LocalizedText>,
        message: impl Into<LocalizedText>,
    ) -> u64 {
        self.report_error(title, message);
        0
    }

    pub fn push(
        &mut self,
        kind: ToastKind,
        title: impl Into<LocalizedText>,
        message: impl Into<LocalizedText>,
    ) -> u64 {
        if kind == ToastKind::Error {
            self.report_error(title, message);
            return 0;
        }
        // 普通结果只保留最新一条；进行中的任务与常驻通知不受影响。
        self.items.retain(|n| n.source.is_some() || n.sticky);
        let id = self.alloc_id();
        let anim_id = self.alloc_anim_id();
        self.items.push(Notification {
            id,
            anim_id,
            kind,
            title: title.into(),
            message: message.into(),
            progress: None,
            progress_fade: None,
            cancel: None,
            source: None,
            action: None,
            cancelling: false,
            dismissed: false,
            sticky: false,
            expires_at: Some(Instant::now() + RESULT_TTL),
        });
        self.set_primary(id);
        id
    }

    /// 常驻通知：一直留在标题栏（且不可被普通结果通知顶掉），直到
    /// `clear_sticky`。用于必须被用户看到的失败提示（如音频设备切换失败）。
    ///
    /// 同一标题再次调用时原地更新同一条（重试失败不刷屏），返回同一个 id。
    pub(crate) fn push_sticky(
        &mut self,
        kind: ToastKind,
        title: impl Into<LocalizedText>,
        message: impl Into<LocalizedText>,
    ) -> u64 {
        let title = title.into();
        let message = message.into();
        if let Some(n) = self.items.iter_mut().find(|n| n.sticky && n.title == title) {
            n.kind = kind;
            n.message = message;
            n.dismissed = false;
            let id = n.id;
            self.primary = Some(id);
            return id;
        }
        let id = self.alloc_id();
        let anim_id = self.alloc_anim_id();
        self.items.push(Notification {
            id,
            anim_id,
            kind,
            title,
            message,
            progress: None,
            progress_fade: None,
            cancel: None,
            source: None,
            action: None,
            cancelling: false,
            dismissed: false,
            sticky: true,
            expires_at: None,
        });
        self.primary = Some(id);
        id
    }

    /// 清掉指定 i18n key 的常驻通知（例如音频恢复只清音频失败，不动缺插件）。
    pub(crate) fn clear_sticky_key(&mut self, key: &'static str) {
        let target = LocalizedText::key(key);
        self.items.retain(|n| !(n.sticky && n.title == target));
        if self
            .primary
            .is_some_and(|id| !self.items.iter().any(|n| n.id == id))
        {
            self.primary = None;
        }
        self.tick();
    }

    /// 清掉所有常驻通知（问题已解决时调用），主槽回退到普通结果/任务。
    #[cfg(test)]
    pub(crate) fn clear_sticky(&mut self) {
        self.items.retain(|n| !n.sticky);
        if self
            .primary
            .is_some_and(|id| !self.items.iter().any(|n| n.id == id))
        {
            self.primary = None;
        }
        self.tick();
    }

    /// 取走本帧被点击、待 App 执行的动作（只返回一次）。
    pub(crate) fn take_action(&mut self) -> Option<ToastActionKind> {
        self.pending_action.take()
    }

    /// 最新一条常驻通知；标题栏主槽优先显示它。
    fn sticky_latest(&self) -> Option<u64> {
        self.items
            .iter()
            .rev()
            .find(|n| n.sticky && !n.dismissed)
            .map(|n| n.id)
    }

    /// 当前主槽是否为常驻通知（常驻故障优先级最高，不被实时异常覆盖）。
    pub(super) fn primary_is_sticky(&self) -> bool {
        self.primary
            .and_then(|id| self.items.iter().find(|n| n.id == id && !n.dismissed))
            .is_some_and(|n| n.sticky)
    }

    /// 提升主槽：常驻通知存在时主槽始终留给它（结果/任务不得顶掉）。
    fn set_primary(&mut self, id: u64) {
        if self.sticky_latest().is_none() {
            self.primary = Some(id);
        }
    }

    // ── 进度任务 ──

    /// 确保进度任务存在：同一 key（如 LOADING_PROGRESS_ID）复用同一 id。
    /// 只换数据源（Arc 交换，无文案拷贝），进度文案渲染时 pull。
    /// 用户取消后（dismissed）只更新数据、不再显示。
    pub fn ensure_progress(&mut self, id: u64, kind: ToastKind, source: Arc<dyn ProgressSource>) {
        let title = LocalizedText::plain(source.title());
        let mut promote = false;
        if let Some(n) = self.items.iter_mut().find(|n| n.id == id) {
            let was_done = n.source.is_none();
            n.kind = kind;
            n.source = Some(source);
            n.cancel = n.source.as_ref().and_then(|s| s.cancel());
            n.cancelling = false;
            n.expires_at = None;
            n.progress_fade = None;
            if was_done {
                // 上一任务已结束，同一 key 被重新使用：重置为进行中。
                n.title = title;
                n.message = LocalizedText::plain(String::new());
                n.progress = None;
                n.dismissed = false;
                promote = true;
            }
        } else {
            let anim_id = self.alloc_anim_id();
            self.items.push(Notification {
                id,
                anim_id,
                kind,
                title,
                message: LocalizedText::Plain(String::new()),
                progress: None,
                progress_fade: None,
                cancel: source.cancel(),
                source: Some(source),
                action: None,
                cancelling: false,
                dismissed: false,
                sticky: false,
                expires_at: None,
            });
            promote = true;
        }
        if promote {
            self.set_primary(id);
        }
    }

    /// 进度任务收尾：
    /// - 完成/中止 → 原地转成一条结果通知（5s 后消失），返回新 id 供 set_action 用。
    /// - 失败 → 移除任务并把错误推入阻塞队列，返回 0。
    pub fn finish_progress(
        &mut self,
        id: u64,
        outcome: ProgressOutcome,
        title: impl Into<LocalizedText>,
        message: impl Into<LocalizedText>,
        _detail: Option<String>,
    ) -> u64 {
        let Some(idx) = self.items.iter().position(|n| n.id == id) else {
            // 条目不存在（被取消清理等）：回退普通通知/错误。
            return match outcome {
                ProgressOutcome::Completed => self.push(ToastKind::Success, title, message),
                ProgressOutcome::Aborted => self.push(ToastKind::Warning, title, message),
                ProgressOutcome::Failed => {
                    self.report_error(title, message);
                    0
                }
            };
        };
        if outcome == ProgressOutcome::Failed {
            self.items.remove(idx);
            if self.primary == Some(id) {
                self.primary = None;
            }
            self.report_error(title, message);
            return 0;
        }

        let promoted = self.alloc_id();
        {
            let n = &mut self.items[idx];
            let paused = n
                .pause_flag()
                .is_some_and(|p| p.load(std::sync::atomic::Ordering::Relaxed));
            let old_title = if n.cancelling {
                LocalizedText::key("toast.cancelling")
            } else if paused {
                LocalizedText::key("toast.paused")
            } else if let Some(source) = &n.source {
                LocalizedText::plain(source.title())
            } else {
                n.title.clone()
            };
            let old_fraction = n.snapshot_fraction().unwrap_or(0.0);
            let old_kind = n.kind;
            n.id = promoted;
            n.kind = match outcome {
                ProgressOutcome::Completed => ToastKind::Success,
                ProgressOutcome::Aborted => ToastKind::Warning,
                ProgressOutcome::Failed => unreachable!(),
            };
            n.title = title.into();
            n.message = message.into();
            // 完成后不再显示进度条（100% 即结果通知）；中止保留中断时刻快照。
            n.progress = match outcome {
                ProgressOutcome::Completed => None,
                ProgressOutcome::Aborted => n.snapshot_fraction(),
                ProgressOutcome::Failed => None,
            };
            n.progress_fade = Some(ProgressFade {
                title: old_title,
                fraction: old_fraction,
                kind: old_kind,
            });
            n.cancel = None;
            n.source = None;
            n.cancelling = false;
            n.dismissed = false;
            n.expires_at = Some(Instant::now() + RESULT_TTL);
        }
        self.set_primary(promoted);
        promoted
    }

    /// 给通知挂操作按钮（如“打开文件夹”）。
    pub fn set_action_with_icon(
        &mut self,
        id: u64,
        label: impl Into<LocalizedText>,
        kind: super::model::ToastActionKind,
        icon: Option<egui_material_icons::MaterialIcon>,
    ) {
        if let Some(n) = self.items.iter_mut().find(|n| n.id == id) {
            n.action = Some(super::model::ToastAction {
                label: label.into(),
                kind,
                icon,
            });
        }
    }

    /// 用户取消/收起：不再渲染，但保留源数据直到任务真正结束。
    /// 进行中的暂停任务需要 resume，避免卡片消失后永远暂停。
    pub fn dismiss(&mut self, id: u64) {
        if let Some(n) = self.items.iter_mut().find(|n| n.id == id) {
            if let Some(p) = n.pause_flag() {
                p.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            n.dismissed = true;
        }
        if self.primary == Some(id) {
            self.primary = None;
        }
    }

    pub fn is_dismissed(&self, id: u64) -> bool {
        self.get(id).is_some_and(|n| n.dismissed)
    }

    pub fn get_cancel_flag(&self, id: u64) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        self.get(id).and_then(|n| n.cancel_flag())
    }

    // ── 错误队列（阻塞窗口）──

    pub fn report_error(
        &mut self,
        title: impl Into<LocalizedText>,
        message: impl Into<LocalizedText>,
    ) {
        let title = title.into();
        let message = message.into();
        // 同一错误连续上报（例如后台每帧重试）只保留一条。
        if self
            .errors
            .back()
            .is_some_and(|e| e.title == title && e.message == message)
        {
            return;
        }
        if self.errors.len() >= MAX_ERRORS {
            self.errors.pop_front();
        }
        self.errors.push_back(ErrorReport { title, message });
    }

    pub fn front_error(&self) -> Option<&ErrorReport> {
        self.errors.front()
    }

    pub fn pop_error(&mut self) {
        self.errors.pop_front();
    }

    /// 丢弃一条任务通知（任务被更明确的反馈取代，例如 spawn 失败转常驻通知）：
    /// 不产生结果通知、不进阻塞错误队列，避免出现「僵尸进度卡」。
    pub(crate) fn discard_progress(&mut self, id: u64) {
        self.items.retain(|n| n.id != id);
        if self.primary == Some(id) {
            self.primary = None;
        }
        self.tick();
    }

    // ── 帧内维护 ──

    /// 修正主槽指向。每帧由标题栏渲染调用一次。
    pub(super) fn tick(&mut self) {
        self.tick_at(Instant::now());
    }

    /// 普通结果通知到达 TTL 后先进入 150ms 淡出窗口，淡出结束再清理并回落主槽。
    fn tick_at(&mut self, now: Instant) {
        let fade = result_fade();
        let primary = self.primary;
        let mut removed_primary = false;
        self.items.retain(|n| {
            let expired = n.expires_at.is_some_and(|expires| {
                n.source.is_none()
                    && !n.sticky
                    && expires <= now
                    && now.saturating_duration_since(expires) >= fade
            });
            if expired && primary == Some(n.id) {
                removed_primary = true;
            }
            !expired
        });
        if removed_primary {
            self.primary = None;
        }
        // 常驻通知始终占主槽：普通结果/任务的完成卡都不能把它顶掉。
        if let Some(id) = self.sticky_latest() {
            self.primary = Some(id);
            return;
        }
        if self
            .primary
            .is_some_and(|id| !self.items.iter().any(|n| n.id == id && !n.dismissed))
        {
            self.primary = None;
        }
        if self.primary.is_none() {
            self.primary = self
                .items
                .iter()
                .rev()
                .find(|n| n.source.is_some() && !n.dismissed)
                .or_else(|| self.items.iter().rev().find(|n| !n.dismissed))
                .map(|n| n.id);
        }
    }
}
