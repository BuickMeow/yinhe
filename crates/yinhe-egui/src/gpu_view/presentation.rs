//! 双渲染路径共享的呈现事实与决策规则。
//!
//! 这里不绑定具体生产者：CPU `render_thread`、GPU 渐进/环形画布各自给出与
//! 实际采样纹理绑定的 [`PresentedTexture`]，共同决定源音符可见性、固定纹理
//! 重投影、覆盖/缺口以及 `RenderContext` 的交接结论。

use crate::render_context::Presentation;

use super::{TexturePlacement, ViewParams};

/// 一份已发布底图的内容事实。字段必须来自真正写入采样纹理的那份任务，
/// 不能由当前 UI 请求倒推。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PresentedContent {
    pub doc_id: u64,
    /// 几何/显隐/LOD 等内容指纹（含隐藏集合）。
    pub data: u64,
    /// 样式指纹；仅影响画面配色/选区，不决定源音符是否被隐藏。
    pub style: u64,
    pub hidden_hash: u64,
    pub hidden_empty: bool,
    /// 该纹理是否已经是一份完整绘制结果（非分批进行中的不完整画面）。
    pub complete: bool,
}

impl PresentedContent {
    pub(crate) fn new(
        doc_id: u64,
        data: u64,
        style: u64,
        hidden_hash: u64,
        hidden_empty: bool,
        complete: bool,
    ) -> Self {
        Self {
            doc_id,
            data,
            style,
            hidden_hash,
            hidden_empty,
            complete,
        }
    }
}

/// 绑定到本帧实际采样目标的底图事实。
#[derive(Clone, Copy, Debug)]
pub(crate) struct PresentedTexture {
    pub content: PresentedContent,
    /// 生成该纹理像素时的视口投影参数（不是当前请求视口）。
    pub scene: ViewParams,
    pub uv_max: (f32, f32),
    /// 纹理是否属于当前目标代次（false = 尺寸交接中的旧目标预览）。
    pub current_target: bool,
}

/// 底图像素相对当前手势隐藏集合的源可见关系。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourcePresence {
    /// 底图按当前隐藏集合渲染（源可见性完全由当前手势决定）。
    Current,
    /// 当前要求隐藏源，但底图像素还没有反映该隐藏集合（可能仍显示源）。
    StaleShowsSources,
    /// 当前不需要隐藏源，但底图仍隐藏着此前的源。
    StaleHidesSources,
    /// 文档不匹配或没有合法底图。
    Unavailable,
}

/// 由实际底图内容与当前请求内容判断源可见关系，CPU/GPU 共用。
pub(crate) fn source_presence(
    displayed: Option<&PresentedTexture>,
    current: &PresentedContent,
) -> SourcePresence {
    let Some(displayed) = displayed else {
        return SourcePresence::Unavailable;
    };
    if !displayed.content.complete || displayed.content.doc_id != current.doc_id {
        return SourcePresence::Unavailable;
    }
    if displayed.content.hidden_hash == current.hidden_hash
        && displayed.content.hidden_empty == current.hidden_empty
    {
        SourcePresence::Current
    } else if !current.hidden_empty {
        SourcePresence::StaleShowsSources
    } else if !displayed.content.hidden_empty {
        SourcePresence::StaleHidesSources
    } else {
        SourcePresence::StaleShowsSources
    }
}

/// 底图像素是否已完整呈现当前数据版本（含隐藏集合与完整性），不要求视口相同。
pub(crate) fn displayed_matches_data(
    displayed: Option<&PresentedTexture>,
    current: &PresentedContent,
) -> bool {
    displayed.is_some_and(|displayed| {
        let content = displayed.content;
        content.doc_id == current.doc_id
            && content.complete
            && content.data == current.data
            && content.hidden_hash == current.hidden_hash
            && content.hidden_empty == current.hidden_empty
    })
}

/// 共享固定纹理映射入口：同一布局身份下复用 `placement_to` 的平移/缩放
/// 重投影与有效 UV 裁剪；不兼容返回 None，由调用方决定 Blank/重建。
pub(crate) fn fixed_placement(
    displayed: &PresentedTexture,
    current_scene: &ViewParams,
) -> Option<TexturePlacement> {
    displayed
        .scene
        .placement_to(current_scene, displayed.uv_max)
}

/// 覆盖判定输入：由各生产者在自己的真实调度状态上填写。
#[derive(Clone, Copy, Debug)]
pub(crate) struct CoverageInput {
    pub has_frame: bool,
    pub complete: bool,
    pub doc_matches: bool,
    pub data_matches: bool,
    pub hidden_matches: bool,
    pub scene_matches: bool,
    pub layer_matches: bool,
    pub has_pending_fill: bool,
    /// 旧纹理有效内容区与当前视口有效内容区仍有重叠（边界 Clamp 不算覆盖）。
    pub valid_overlap: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoverageState {
    /// 没有任何可展示画面。
    Empty,
    /// 底图属于其他文档或不能合法映射，必须清空。
    Invalid,
    /// 有合法旧画面/预览，但数据、布局或层尚未追平。
    Preview,
    /// 当前数据/布局已可用，但仍有待补画区域或仅有边界复制，不算追平。
    NeedsFill,
    /// 数据、布局、层完全一致且无缺口。
    CaughtUp,
}

/// 覆盖/缺口/追平统一分类，CPU 与 GPU 各自据此调度补齐。
pub(crate) fn classify_coverage(input: &CoverageInput) -> CoverageState {
    if !input.has_frame {
        return CoverageState::Empty;
    }
    if !input.doc_matches {
        return CoverageState::Invalid;
    }
    let data_exact = input.complete && input.data_matches && input.hidden_matches;
    if data_exact
        && input.scene_matches
        && input.layer_matches
        && input.valid_overlap
        && !input.has_pending_fill
    {
        return CoverageState::CaughtUp;
    }
    if input.has_pending_fill || (data_exact && input.valid_overlap) {
        return CoverageState::NeedsFill;
    }
    CoverageState::Preview
}

/// 渲染目标接管结论：当前目标已有合法画面 -> Ready；旧目标/旧尺寸仍有合法
/// 预览 -> Pending；跨文档或不兼容失效 -> Cleared。CPU/GPU 共用以避免各自
/// 用完整指纹相等或模式标签推断接管。
pub(crate) fn adopt_presentation(
    current_target_has_frame: bool,
    retired_preview_legal: bool,
    doc_matches: bool,
) -> Presentation {
    if !doc_matches {
        return Presentation::Cleared;
    }
    if current_target_has_frame {
        Presentation::Ready
    } else if retired_preview_legal {
        Presentation::Pending
    } else {
        Presentation::Cleared
    }
}
