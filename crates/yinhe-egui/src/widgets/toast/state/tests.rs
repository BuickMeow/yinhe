use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use super::super::kind::ToastKind;
use super::super::model::{LocalizedText, ProgressOutcome, ProgressSource};
use super::*;

struct Src {
    fraction: f32,
    cancel: Option<Arc<AtomicBool>>,
    pause: Option<Arc<AtomicBool>>,
}

impl Src {
    fn new(fraction: f32) -> Self {
        Self {
            fraction,
            cancel: Some(Arc::new(AtomicBool::new(false))),
            pause: None,
        }
    }

    fn with_pause(fraction: f32) -> Self {
        Self {
            fraction,
            cancel: Some(Arc::new(AtomicBool::new(false))),
            pause: Some(Arc::new(AtomicBool::new(false))),
        }
    }
}

impl ProgressSource for Src {
    fn title(&self) -> String {
        "任务".to_string()
    }
    fn fraction(&self) -> f32 {
        self.fraction
    }
    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        self.cancel.clone()
    }
    fn pause(&self) -> Option<Arc<AtomicBool>> {
        self.pause.clone()
    }
}

fn src(fraction: f32) -> Arc<dyn ProgressSource> {
    Arc::new(Src::new(fraction))
}

fn find(n: &Notifications, id: u64) -> &Notification {
    n.items.iter().find(|x| x.id == id).expect("entry exists")
}

#[test]
fn push_replaces_previous_result() {
    let mut n = Notifications::new();
    let a = n.push(ToastKind::Success, "a", "1");
    let b = n.push(ToastKind::Info, "b", "2");
    assert_ne!(a, b);
    assert_eq!(n.items.len(), 1, "结果通知只保留最新一条");
    assert_eq!(find(&n, b).title.resolve(), "b");
    assert_eq!(n.primary, Some(b));
}

#[test]
fn result_stays_until_replaced() {
    let mut n = Notifications::new();
    let first = n.success("a", "1");
    n.tick();
    assert_eq!(n.items.len(), 1, "结果通知常驻，不自动过期");
    let second = n.success("b", "2");
    assert_ne!(first, second);
    assert_eq!(n.items.len(), 1, "新结果替换旧结果");
    assert_eq!(n.primary, Some(second));
}

#[test]
fn ensure_progress_reuses_id() {
    let mut n = Notifications::new();
    n.ensure_progress(LOADING_PROGRESS_ID, ToastKind::Info, src(0.2));
    n.ensure_progress(LOADING_PROGRESS_ID, ToastKind::Info, src(0.6));
    assert_eq!(n.items.len(), 1);
    assert_eq!(n.primary, Some(LOADING_PROGRESS_ID));
    assert!((find(&n, LOADING_PROGRESS_ID).snapshot_fraction().unwrap() - 0.6).abs() < 1e-6);
}

#[test]
fn finish_completed_promotes_to_result() {
    let mut n = Notifications::new();
    n.ensure_progress(SAVE_PROGRESS_ID, ToastKind::Info, src(0.5));
    let id = n.finish_progress(
        SAVE_PROGRESS_ID,
        ProgressOutcome::Completed,
        "保存完成",
        "a.yin",
        None,
    );
    assert_ne!(id, 0);
    assert_eq!(n.items.len(), 1);
    assert_eq!(n.primary, Some(id));
    let r = find(&n, id);
    assert_eq!(r.kind, ToastKind::Success);
    assert_eq!(r.progress, None, "完成通知不再保留 100% 进度条");
    assert!(r.source.is_none());
}

#[test]
fn finish_failed_pushes_error_and_removes_task() {
    let mut n = Notifications::new();
    n.ensure_progress(SAVE_PROGRESS_ID, ToastKind::Info, src(0.5));
    let id = n.finish_progress(
        SAVE_PROGRESS_ID,
        ProgressOutcome::Failed,
        "保存失败",
        "disk full",
        None,
    );
    assert_eq!(id, 0);
    assert!(n.items.is_empty());
    let err = n.front_error().expect("error queued");
    assert_eq!(err.title.resolve(), "保存失败");
    assert_eq!(err.message.resolve(), "disk full");
}

#[test]
fn finish_aborted_keeps_fraction() {
    let mut n = Notifications::new();
    n.ensure_progress(EXPORT_PROGRESS_ID, ToastKind::Info, src(0.42));
    let id = n.finish_progress(
        EXPORT_PROGRESS_ID,
        ProgressOutcome::Aborted,
        "已中止",
        "mix.wav",
        None,
    );
    let r = find(&n, id);
    assert_eq!(r.kind, ToastKind::Warning);
    assert!((r.progress.unwrap() - 0.42).abs() < 1e-6);
    let fade = r.progress_fade.as_ref().expect("保留旧进度快照用于淡出");
    assert!((fade.fraction - 0.42).abs() < 1e-6);
    assert_eq!(fade.title.resolve(), "任务");
    assert_eq!(fade.kind, ToastKind::Info);
}

#[test]
fn finish_progress_preserves_anim_id_and_reused_task_gets_new_one() {
    let mut n = Notifications::new();
    n.ensure_progress(SAVE_PROGRESS_ID, ToastKind::Info, src(0.5));
    let old_anim = find(&n, SAVE_PROGRESS_ID).anim_id;
    let id = n.finish_progress(
        SAVE_PROGRESS_ID,
        ProgressOutcome::Completed,
        "保存完成",
        "a.yin",
        None,
    );
    assert_eq!(
        find(&n, id).anim_id,
        old_anim,
        "原地转结果应复用视觉过渡标识，才能从进度态连续淡入"
    );
    n.ensure_progress(SAVE_PROGRESS_ID, ToastKind::Info, src(0.1));
    assert_ne!(
        find(&n, SAVE_PROGRESS_ID).anim_id,
        old_anim,
        "同一进度 key 再次使用时应分配新过渡标识，避免继承旧结果的透明状态"
    );
}

#[test]
fn dismissed_task_not_primary_and_not_resurrected() {
    let mut n = Notifications::new();
    n.ensure_progress(LOADING_PROGRESS_ID, ToastKind::Info, src(0.1));
    n.dismiss(LOADING_PROGRESS_ID);
    assert!(n.is_dismissed(LOADING_PROGRESS_ID));
    assert_eq!(n.primary, None);
    // 后台仍在跑：ensure 只更新数据，不显示。
    n.ensure_progress(LOADING_PROGRESS_ID, ToastKind::Info, src(0.7));
    assert_eq!(n.primary, None);
    assert!((find(&n, LOADING_PROGRESS_ID).snapshot_fraction().unwrap() - 0.7).abs() < 1e-6);
    // 真正结束后移除。
    n.finish_progress(
        LOADING_PROGRESS_ID,
        ProgressOutcome::Aborted,
        "已中止",
        "",
        None,
    );
    assert!(n.get(LOADING_PROGRESS_ID).is_none());
}

#[test]
fn cancel_flag_resolves_live_source() {
    let mut n = Notifications::new();
    let s = Src::new(0.3);
    let flag = s.cancel.clone().unwrap();
    n.ensure_progress(LOADING_PROGRESS_ID, ToastKind::Info, Arc::new(s));
    let live = n.get_cancel_flag(LOADING_PROGRESS_ID).expect("live flag");
    assert!(!live.load(std::sync::atomic::Ordering::Relaxed));
    live.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(flag.load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn pause_is_released_when_dismissed() {
    let mut n = Notifications::new();
    let s = Src::with_pause(0.3);
    let pause = s.pause.clone().unwrap();
    pause.store(true, std::sync::atomic::Ordering::Relaxed);
    n.ensure_progress(EXPORT_PROGRESS_ID, ToastKind::Info, Arc::new(s));
    assert_eq!(n.primary, Some(EXPORT_PROGRESS_ID));
    n.dismiss(EXPORT_PROGRESS_ID);
    assert!(!pause.load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn report_error_dedups_consecutive() {
    let mut n = Notifications::new();
    n.report_error("打开失败", "not found");
    n.report_error("打开失败", "not found");
    assert_eq!(n.errors.len(), 1);
    n.report_error("打开失败", "permission denied");
    assert_eq!(n.errors.len(), 2);
}

#[test]
fn report_error_caps_queue() {
    let mut n = Notifications::new();
    for i in 0..(MAX_ERRORS + 5) {
        n.report_error(format!("e{i}"), "m");
    }
    assert_eq!(n.errors.len(), MAX_ERRORS);
    assert_eq!(n.errors.front().unwrap().title.resolve(), "e5");
}

#[test]
fn set_action_attaches_to_result() {
    let mut n = Notifications::new();
    n.ensure_progress(MIDI_EXPORT_PROGRESS_ID, ToastKind::Info, src(0.9));
    let id = n.finish_progress(
        MIDI_EXPORT_PROGRESS_ID,
        ProgressOutcome::Completed,
        "完成",
        "a.mid",
        None,
    );
    n.set_action_with_icon(
        id,
        "打开文件夹",
        super::super::model::ToastActionKind::RevealInFolder(std::path::PathBuf::from(".")),
        None,
    );
    assert!(find(&n, id).action.is_some());
}

#[test]
fn primary_falls_back_to_active_task() {
    let mut n = Notifications::new();
    let result = n.success("完成", "");
    n.ensure_progress(LOADING_PROGRESS_ID, ToastKind::Info, src(0.1));
    assert_eq!(n.primary, Some(LOADING_PROGRESS_ID));
    n.dismiss(LOADING_PROGRESS_ID);
    assert_eq!(n.primary, None);
    n.tick();
    assert_eq!(n.primary, Some(result), "任务收起后回退到结果通知");
}

#[test]
fn failed_task_does_not_leave_result_toast() {
    let mut n = Notifications::new();
    n.ensure_progress(RESCALE_PROGRESS_ID, ToastKind::Info, src(0.5));
    n.finish_progress(
        RESCALE_PROGRESS_ID,
        ProgressOutcome::Failed,
        "缩放失败",
        "boom",
        None,
    );
    assert!(n.items.is_empty());
}

#[test]
fn take_action_returns_once() {
    let mut n = Notifications::new();
    assert_eq!(n.take_action(), None, "没有点击时没有意图");
    n.pending_action = Some(super::super::model::ToastActionKind::ResetAudio);
    assert_eq!(
        n.take_action(),
        Some(super::super::model::ToastActionKind::ResetAudio)
    );
    assert_eq!(n.take_action(), None, "意图只能被消费一次");
}

#[test]
fn sticky_survives_later_results_and_stays_primary() {
    let mut n = Notifications::new();
    let sticky = n.push_sticky(ToastKind::Warning, "音频设备切换失败", "boom");
    let result = n.push(ToastKind::Success, "保存完成", "a.yin");
    assert_ne!(result, 0);
    assert_eq!(n.primary, Some(sticky), "结果通知不能顶掉常驻通知");
    assert!(n.get(sticky).is_some(), "常驻通知保留");
    n.tick();
    assert_eq!(n.primary, Some(sticky), "渲染帧修正后仍是常驻通知");

    // 任务完成卡同样不能顶掉它。
    n.ensure_progress(SAVE_PROGRESS_ID, ToastKind::Info, src(0.5));
    let done = n.finish_progress(
        SAVE_PROGRESS_ID,
        ProgressOutcome::Completed,
        "保存完成",
        "a.yin",
        None,
    );
    assert_ne!(done, 0);
    n.tick();
    assert_eq!(n.primary, Some(sticky), "导出/保存完成卡不能顶掉常驻通知");
}

#[test]
fn push_sticky_reuses_same_entry() {
    let mut n = Notifications::new();
    let a = n.push_sticky(ToastKind::Warning, "音频设备切换失败", "boom 1");
    let b = n.push_sticky(ToastKind::Warning, "音频设备切换失败", "boom 2");
    assert_eq!(a, b, "同标题只更新同一条，不堆叠");
    assert_eq!(n.items.len(), 1);
    assert_eq!(find(&n, a).message.resolve(), "boom 2");
}

#[test]
fn clear_sticky_falls_back_to_result() {
    let mut n = Notifications::new();
    let result = n.success("保存完成", "a.yin");
    let sticky = n.push_sticky(ToastKind::Warning, "音频设备切换失败", "boom");
    assert_eq!(n.primary, Some(sticky));
    n.clear_sticky();
    assert!(n.get(sticky).is_none(), "常驻通知被清掉");
    assert_eq!(n.primary, Some(result), "主槽回退到普通结果通知");
}

#[test]
fn action_attaches_to_sticky() {
    let mut n = Notifications::new();
    let id = n.push_sticky(ToastKind::Warning, "音频设备切换失败", "boom");
    n.set_action_with_icon(
        id,
        "重置音频",
        super::super::model::ToastActionKind::ResetAudio,
        Some(egui_material_icons::icons::ICON_AUTORENEW),
    );
    let action = find(&n, id).action.as_ref().expect("sticky 上挂上了按钮");
    assert_eq!(
        action.kind,
        super::super::model::ToastActionKind::ResetAudio
    );
    assert_eq!(action.label.resolve(), "重置音频");
}

#[test]
fn discard_progress_removes_card_without_error() {
    let mut n = Notifications::new();
    n.ensure_progress(ENGINE_PROGRESS_ID, ToastKind::Info, src(0.3));
    n.discard_progress(ENGINE_PROGRESS_ID);
    assert!(n.items.is_empty(), "进度卡被移除");
    assert!(n.front_error().is_none(), "不进阻塞错误队列");
    assert_eq!(n.primary, None);
}

/// 语言切换后，已有通知（结果卡 / 常驻 / 错误弹窗）的文案应按当前 locale 重算，
/// 而不是冻结在入队时的语言。
#[test]
fn notification_text_follows_locale_switch() {
    let text = LocalizedText::key("toast.load_done");
    let zh = text.resolve_in("zh-CN");
    let en = text.resolve_in("en-US");
    assert_ne!(zh, en, "不同语言的同一 i18n key 应解析出不同文案");
    assert_eq!(zh, "加载完成");
    assert_eq!(en, "Loaded");

    let mut n = Notifications::new();
    let id = n.push(
        ToastKind::Success,
        LocalizedText::key("toast.load_done"),
        "a.yin",
    );
    assert_eq!(find(&n, id).title.resolve(), zh);
    let err = n.push(
        ToastKind::Error,
        LocalizedText::key("toast.load_done"),
        "boom",
    );
    assert_eq!(err, 0);
    assert_eq!(n.front_error().unwrap().title.resolve(), zh);
    assert_eq!(n.front_error().unwrap().message.resolve(), "boom");
}

#[test]
fn result_expires_after_ttl_and_clears_primary() {
    let mut n = Notifications::new();
    let base = Instant::now();
    let id = n.success("保存完成", "a.yin");
    if let Some(item) = n.items.iter_mut().find(|item| item.id == id) {
        item.expires_at = Some(base);
    }
    n.tick_at(base);
    assert!(n.get(id).is_some(), "到期瞬间进入淡出窗口，条目暂留");
    assert_eq!(n.primary, Some(id), "淡出期间主槽仍显示该通知");
    n.tick_at(base + result_fade() - Duration::from_millis(1));
    assert!(n.get(id).is_some(), "淡出未结束时不得提前清理");
    assert_eq!(n.primary, Some(id));
    n.tick_at(base + result_fade());
    assert!(n.get(id).is_none(), "淡出结束后清理普通结果通知");
    assert_eq!(n.primary, None);
}

#[test]
fn expired_result_falls_back_to_running_task_after_fade() {
    let mut n = Notifications::new();
    n.ensure_progress(SAVE_PROGRESS_ID, ToastKind::Info, src(0.5));
    let base = Instant::now();
    let result = n.success("保存完成", "a.yin");
    if let Some(item) = n.items.iter_mut().find(|item| item.id == result) {
        item.expires_at = Some(base);
    }
    n.tick_at(base);
    assert_eq!(n.primary, Some(result), "淡出期间仍保持结果主槽");
    n.tick_at(base + result_fade());
    assert!(n.get(result).is_none(), "淡出结束清理结果条目");
    assert_eq!(
        n.primary,
        Some(SAVE_PROGRESS_ID),
        "主槽回落到仍在进行的任务"
    );
}

#[test]
fn sticky_and_task_notifications_ignore_result_ttl() {
    let mut n = Notifications::new();
    let sticky = n.push_sticky(ToastKind::Warning, "音频输出不可用", "boom");
    n.ensure_progress(LOADING_PROGRESS_ID, ToastKind::Info, src(0.2));
    n.tick();
    assert!(n.get(sticky).is_some(), "常驻故障不自动收起");
    assert!(n.get(LOADING_PROGRESS_ID).is_some(), "进行中任务不自动收起");
}

#[test]
fn localized_text_replaces_named_arguments_per_locale() {
    let text = crate::widgets::toast::model::toast_text!("toast.saved_to", name = "a.yin");
    assert_eq!(text.resolve_in("zh-CN"), "已保存 a.yin");
    assert_eq!(text.resolve_in("en-US"), "Saved a.yin");
}

#[test]
fn clear_sticky_key_only_removes_matching_sticky() {
    let mut n = Notifications::new();
    let audio = n.push_sticky(
        ToastKind::Warning,
        LocalizedText::key("toast.audio_switch_failed"),
        "boom",
    );
    let plugins = n.push_sticky(
        ToastKind::Warning,
        LocalizedText::key("toast.plugin_missing_title"),
        "missing",
    );
    n.clear_sticky_key("toast.audio_switch_failed");
    assert!(n.get(audio).is_none());
    assert!(n.get(plugins).is_some(), "缺插件常驻提示不应被音频恢复清掉");
    assert_eq!(n.primary, Some(plugins));
}
