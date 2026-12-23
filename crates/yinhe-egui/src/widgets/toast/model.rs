use std::path::PathBuf;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Instant;

use super::kind::ToastKind;

/// 通知文案：可随当前界面语言实时刷新。
///
/// 通知条/错误弹窗的生命周期可能跨过一次语言切换（例如常驻通知、
/// 后台导出的完成卡、尚未确认的错误）。如果入队时把 `t!()` 结果直接存成
/// `String`，旧语言会被冻结在通知里；这里保存 i18n key + 命名参数，
/// 渲染/悬停时按当前 locale 重新解析。外部错误文本、文件名等纯文本走 `Plain`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LocalizedText {
    Plain(String),
    Key {
        key: &'static str,
        args: Vec<(&'static str, String)>,
    },
}

impl LocalizedText {
    pub(crate) const fn key(key: &'static str) -> Self {
        Self::Key {
            key,
            args: Vec::new(),
        }
    }

    pub(crate) fn with_args(key: &'static str, args: Vec<(&'static str, String)>) -> Self {
        Self::Key { key, args }
    }

    pub(crate) fn plain(text: impl Into<String>) -> Self {
        Self::Plain(text.into())
    }

    /// 按当前 locale 解析为最终文案。
    pub(crate) fn resolve(&self) -> String {
        let locale = rust_i18n::locale();
        self.resolve_in(&locale)
    }

    /// 按指定 locale 解析（测试与需要固定语言的场景用）。
    pub(crate) fn resolve_in(&self, locale: &str) -> String {
        match self {
            Self::Plain(text) => text.clone(),
            Self::Key { key, args } => {
                let template = rust_i18n::t!(*key, locale = locale);
                if args.is_empty() {
                    return template.into_owned();
                }
                let names: Vec<&str> = args.iter().map(|(name, _)| *name).collect();
                let values: Vec<String> = args.iter().map(|(_, value)| value.clone()).collect();
                rust_i18n::replace_patterns(&template, &names, &values)
            }
        }
    }
}

impl From<String> for LocalizedText {
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}

impl From<&str> for LocalizedText {
    fn from(text: &str) -> Self {
        Self::Plain(text.to_owned())
    }
}

/// 构造随当前 locale 刷新的通知文案：语法与 `t!` 的 key + 命名参数一致。
macro_rules! toast_text {
    ($key:literal) => {
        $crate::widgets::toast::model::LocalizedText::key($key)
    };
    ($key:literal, $name:ident = $value:expr $(, $more_name:ident = $more_value:expr)* $(,)?) => {{
        $crate::widgets::toast::model::LocalizedText::with_args(
            $key,
            vec![
                (stringify!($name), format!("{}", $value)),
                $( (stringify!($more_name), format!("{}", $more_value)) ),*
            ],
        )
    }};
}
pub(crate) use toast_text;

/// 通知上的操作按钮（如“打开文件夹”）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToastActionKind {
    /// 在文件管理器中定位文件（打开所在目录）
    RevealInFolder(PathBuf),
    /// 重置音频输出并重连（音频设备切换失败后的重试入口）。
    ///
    /// 通知层只记录意图，实际动作由 App 执行（`Notifications::take_action`）。
    ResetAudio,
}

/// 通知上的操作按钮。
#[derive(Clone, Debug)]
pub(crate) struct ToastAction {
    pub label: LocalizedText,
    pub kind: ToastActionKind,
    /// 有图标画图标按钮（无文字，hover tooltip 显示 label），无则走文字分支。
    pub icon: Option<egui_material_icons::MaterialIcon>,
}

// ── 进度数据源（pull 式）：标题栏渲染时实时读取，后台任务只管写自己的共享状态，
// 不再每帧往通知层拷贝文案。完成/失败/中止时快照进 title/message，source 清空转静态。
pub(crate) trait ProgressSource: Send + Sync {
    /// 通知标题（核心动作文案，如“正在导出 MIDI”）。
    fn title(&self) -> String;
    /// 进度 0.0~1.0。
    fn fraction(&self) -> f32;
    /// 取消句柄（保存任务不支持取消，给 None）。
    fn cancel(&self) -> Option<Arc<AtomicBool>>;
    /// 暂停句柄（仅导出任务给 Some，其余默认 None → 暂停按钮自动只出现在导出任务）。
    fn pause(&self) -> Option<Arc<AtomicBool>> {
        None
    }
}

/// 进度任务的收尾方式：决定 kind、默认详情文案与结果通知的配色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressOutcome {
    Completed,
    Failed,
    Aborted,
}

/// 标题栏实时状态（没有事件通知时显示，或音频异常时临时高于普通任务）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TitleBarLiveStatus {
    pub text: String,
    pub hint: String,
    pub kind: ToastKind,
    /// true = 实时运行异常（音频欠载/不可用），渲染优先级高于进行中任务但低于常驻故障。
    pub alert: bool,
}

/// 阻塞式错误窗口的一条错误。
#[derive(Clone, Debug)]
pub(crate) struct ErrorReport {
    pub title: LocalizedText,
    pub message: LocalizedText,
}

/// 进度任务原地转成结果通知时保留的旧进度快照，仅用于 150ms 交叉淡出。
pub(crate) struct ProgressFade {
    pub(crate) title: LocalizedText,
    pub(crate) fraction: f32,
    pub(crate) kind: ToastKind,
}

/// 通知条目：进行中的任务（`source = Some`）或一条结果通知（`source = None`）。
/// 结果通知只保留一条，新结果覆盖旧结果；`sticky` 条目例外，常驻到显式清除。
pub(crate) struct Notification {
    pub(crate) id: u64,
    /// 视觉过渡标识：原地从进度卡转成结果后保持不变，避免过渡重新从首帧开始。
    pub(crate) anim_id: u64,
    pub(crate) kind: ToastKind,
    pub(crate) title: LocalizedText,
    pub(crate) message: LocalizedText,
    /// 进度：None=普通通知，Some(0.0..1.0)=进度条
    pub(crate) progress: Option<f32>,
    /// 进度任务转结果前的进度快照（进度条/文案淡出用）。
    pub(crate) progress_fade: Option<ProgressFade>,
    /// 取消句柄快照（进行中由 source 提供 live 句柄）。
    pub(crate) cancel: Option<Arc<AtomicBool>>,
    /// 进度任务进行中为 Some，渲染时 pull；结束后快照并清空。
    pub(crate) source: Option<Arc<dyn ProgressSource>>,
    /// 操作按钮（如“打开文件夹”）。
    pub(crate) action: Option<ToastAction>,
    /// stop 已点、中止确认中（标题显示“正在中止…”）。
    pub(crate) cancelling: bool,
    /// 用户已取消/收起：不再渲染，但保留到任务真正结束。
    pub(crate) dismissed: bool,
    /// 常驻通知：不会被普通结果通知顶掉，直到 `Notifications::clear_sticky`。
    pub(crate) sticky: bool,
    /// 普通结果通知的自动收起时刻；进行中任务 / 常驻通知为 None。
    pub(crate) expires_at: Option<Instant>,
}

impl Notification {
    /// 当前进度快照：进行中读 source，否则读冻结值。
    pub(crate) fn snapshot_fraction(&self) -> Option<f32> {
        self.source
            .as_ref()
            .map(|s| s.fraction().clamp(0.0, 1.0))
            .or(self.progress)
    }

    /// 取消句柄解析：有 source 读 live（换任务时句柄会换），无则读快照。
    pub(crate) fn cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        self.source
            .as_ref()
            .and_then(|s| s.cancel())
            .or_else(|| self.cancel.clone())
    }

    /// 暂停句柄解析：有 source 读 live；无 source 则无暂停（暂停只存在于进行中导出）。
    pub(crate) fn pause_flag(&self) -> Option<Arc<AtomicBool>> {
        self.source.as_ref().and_then(|s| s.pause())
    }
}
