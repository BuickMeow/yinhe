//! 双渲染路径共享的呈现事实与决策规则。
//!
//! 这里不绑定具体生产者：CPU `render_thread`、GPU 渐进/环形画布各自给出与
//! 实际采样纹理绑定的 [`PresentedTexture`]，共同决定源音符可见性、固定纹理
//! 重投影、覆盖/缺口、目标接管以及 `RenderContext` 的交接结论。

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
    /// 底图按当前隐藏集合完整渲染（源可见性完全由当前手势决定）。
    Current,
    /// 当前要求隐藏源，但底图像素还没有反映该隐藏集合（可能仍显示源）。
    StaleShowsSources,
    /// 当前不需要隐藏源，但底图仍隐藏着此前的源。
    StaleHidesSources,
    /// 同文档底图仍在渐进/分块绘制中，尚未形成可采信的完整隐藏事实。
    Incomplete,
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
    if displayed.content.doc_id != current.doc_id {
        return SourcePresence::Unavailable;
    }
    if !displayed.content.complete {
        return SourcePresence::Incomplete;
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

/// 覆盖判定输入：由各生产者在自己的真实调度状态上填写，不再以“是否已决定
/// 发任务”回填缺口。
#[derive(Clone, Copy, Debug)]
pub(crate) struct CoverageInput {
    pub has_frame: bool,
    /// 底图是完整绘制结果（false = 渐进/分块尚未完成）。
    pub complete: bool,
    pub doc_matches: bool,
    /// 底图属于当前目标代次（false = 尺寸交接中的旧目标预览或旧结果）。
    pub target_matches: bool,
    pub data_matches: bool,
    pub style_matches: bool,
    pub hidden_matches: bool,
    /// 实际绘制质量层与请求层一致。
    pub layer_matches: bool,
    /// 底图场景与当前请求场景一致（不含视口重投影）。
    pub scene_matches: bool,
    /// 有效内容区与旧纹理有效区仍有重叠或合法环形显示（不把边界 Clamp 当覆盖）。
    pub valid_overlap: bool,
    /// 当前有效内容区被旧纹理/环形画布实际覆盖，无边界复制或缺失缺口。
    pub fully_covered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoverageState {
    /// 没有任何可展示画面。
    Empty,
    /// 底图属于其他文档或不能合法映射，必须清空。
    Invalid,
    /// 有合法旧画面预览，但数据/样式/隐藏版本尚未追平。
    Preview,
    /// 当前内容版本已知，但目标代次/绘制质量/场景或覆盖仍欠补画。
    NeedsFill,
    /// 数据、样式、隐藏、目标代次、绘制质量、场景和完整覆盖全部一致。
    CaughtUp,
}

impl CoverageState {
    /// 本帧是否允许显示已有画面（需再结合 placement/display 合法性）。
    pub(crate) fn displayable(self) -> bool {
        matches!(self, Self::Preview | Self::NeedsFill | Self::CaughtUp)
    }

    /// 是否仍欠内容/工作（只有 CaughtUp 才静止）。
    pub(crate) fn needs_work(self) -> bool {
        self != Self::CaughtUp
    }
}

/// 覆盖/缺口/追平统一分类。调用方据 `needs_work` 驱动真实任务与下一帧唤醒，
/// 据 `displayable` + 实际 placement 驱动 PaintPlan，两件事分开。
pub(crate) fn classify_coverage(input: &CoverageInput) -> CoverageState {
    if !input.has_frame {
        return CoverageState::Empty;
    }
    if !input.doc_matches {
        return CoverageState::Invalid;
    }
    let current_content = input.complete
        && input.data_matches
        && input.style_matches
        && input.hidden_matches
        && input.layer_matches;
    if current_content
        && input.target_matches
        && input.scene_matches
        && input.valid_overlap
        && input.fully_covered
    {
        return CoverageState::CaughtUp;
    }
    if input.data_matches && input.style_matches && input.hidden_matches {
        return CoverageState::NeedsFill;
    }
    CoverageState::Preview
}

/// 接管判定所需真实事实：当前请求文档、当前场景、实际已就绪的当前目标候选
/// 与尺寸交接中仍持有的旧目标预览。候选/预览必须来自实际绘制/发布结果。
#[derive(Clone, Copy, Debug)]
pub(crate) struct AdoptionFacts {
    pub requested_doc_id: u64,
    pub current_scene: ViewParams,
    /// 当前目标上实际已就绪、可供展示的画面。
    pub candidate: Option<PresentedTexture>,
    /// 仍保留在 retired 目标上的旧画面预览。
    pub preview: Option<PresentedTexture>,
}

/// 渲染目标接管结论：当前目标有合法候选 -> Ready；没有当前候选但旧目标
/// 预览文档匹配且投影可合法放置 -> Pending；跨文档/无合法预览 -> Cleared。
/// 先用真实候选/预览算出结论，再交换或释放 retired，避免预填固定布尔值。
pub(crate) fn decide_adoption(facts: &AdoptionFacts) -> Presentation {
    if let Some(candidate) = facts.candidate
        && candidate.current_target
        && candidate.content.doc_id == facts.requested_doc_id
    {
        return Presentation::Ready;
    }
    if let Some(preview) = facts.preview
        && !preview.current_target
        && preview.content.doc_id == facts.requested_doc_id
        && fixed_placement(&preview, &facts.current_scene).is_some()
    {
        return Presentation::Pending;
    }
    Presentation::Cleared
}
