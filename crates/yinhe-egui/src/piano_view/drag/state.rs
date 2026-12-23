use eframe::egui;

use yinhe_editor_core::ResizeSide;

use super::types::*;

/// 轴锁定：第一次超过死区后决定本次手势方向。
///
/// `Main` = 沿时间轴（横向 PR 的 X / 纵向 PR 的 Y），沿用 Gate/Scale/Riff；
/// `Cross` = 垂直时间轴（横向 PR 的 Y / 纵向 PR 的 X），做时间渐变或力度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GestureAxis {
    Main,
    Cross,
}

/// 自由变换手柄拖动状态：(手柄, 按下时并集包围盒 `(t0, t1, k0, k1)`)。
#[derive(Clone, Copy, Debug)]
pub(crate) struct TransformDrag {
    pub(crate) handle: crate::piano_view::transform_handle::TransformHandle,
    pub(crate) bounds: (f64, f64, u8, u8),
}

/// 边缘手势跨帧状态。
#[derive(Clone, Copy, Debug)]
pub(crate) struct EdgeGestureState {
    pub(crate) edge: crate::selection::drag::SelectionEdge,
    pub(crate) t0: f64,
    pub(crate) t1: f64,
    pub(crate) k0: u8,
    pub(crate) k1: u8,
    pub(crate) press: egui::Pos2,
    pub(crate) mode: crate::widgets::selection_actions::SelectionDragMode,
    pub(crate) lock: Option<GestureAxis>,
}

/// sel_drag_frame 的帧内可变状态：5 个互斥拖拽状态机 + 帧输出。
///
/// 曾全部内联在 sel_drag_frame 一个 800+ 行的函数里；拆分后各状态机
/// 函数共享本结构，主函数只负责加载 / 分发 / 持久化。
pub(crate) struct SelDragFrameState {
    /// 选区整体移动：(origin_tick, origin_key, alt)。None = 未在移动。
    pub(crate) note_drag_origin: Option<(f64, f64, bool)>,
    /// 组拖开始时冻结的布局（音阶模式按行位移，手势期间不变）。
    pub(crate) note_drag_layout: Option<yinhe_types::PitchLayout>,
    /// 组拖选中音符的行范围 `(min_row, max_row)`，用于整组位移边界约束。
    pub(crate) note_drag_row_range: Option<(i32, i32)>,
    /// 拖拽中预计算的选中音符（选区移动/选区缩放共用，press 时构建一次）。
    /// `Arc` 存储：状态经 egui persisted data 跨帧保存，而 `get_persisted`
    /// 返回 clone——全选拖拽时 Vec 每帧 clone 是 GB 级开销，Arc 化后 O(1)。
    pub(crate) drag_notes: Option<std::sync::Arc<Vec<SelDragNoteInfo>>>,
    /// 拖拽中已触发预览的 key delta（每变化 1 key 触发一次整组预览）。
    pub(crate) preview_last_dk: i32,
    /// 选区移动是否曾产生过位移（用于 Alt 复制：点一下不复制，拖动回原位也算移动）。
    pub(crate) note_drag_had_moved: bool,
    /// 选区边缘缩放：(side, origin_boundary_tick, other_boundary_tick)。
    pub(crate) sel_resize_state: Option<(ResizeSide, f64, f64)>,
    /// 选区右缘整体变速：(t0, t1)。
    pub(crate) sel_scale_state: Option<(f64, f64)>,
    /// 选区右下角 Riff：(t0, t1, k0, k1)。
    pub(crate) sel_riff_state: Option<(f64, f64, u8, u8)>,
    /// 自由变换工具手柄拖动。
    pub(crate) transform_state: Option<TransformDrag>,
    /// 选框边缘的纵向手势：时间渐变 / 力度。
    pub(crate) edge_gesture: Option<EdgeGestureState>,
    /// 单音符边缘伸缩：(side, track, start_tick, end_tick, key)。
    pub(crate) sel_note_resize: Option<SelNoteResize>,
    /// 单音符移动：(track, orig_start, orig_key, orig_end, press_tick, last_dk, alt, note_id)。
    pub(crate) sel_note_move: Option<SelNoteMove>,
    /// 单音符移动是否曾产生过位移（同上）。
    pub(crate) single_note_had_moved: bool,
    /// 本次 group move 是否从选框内空白按下（未拖动松手时取消选择）。
    pub(crate) note_drag_blank_in_selection: bool,
    /// 帧输出：幽灵音符 / 隐藏音符 / 预览请求。
    pub(crate) ghost_notes: Vec<super::types::GhostNote>,
    pub(crate) hidden_notes: Vec<super::types::HiddenNote>,
    pub(crate) preview_reqs: Vec<crate::piano_view::PreviewReq>,
}

/// 是否有选框工具的拖拽状态机正在进行（跨帧持久化状态）。
///
/// 供 `effective_tool` 在拖拽期间锁定选择工具：否则 Alt 拖拽克隆时
/// 鼠标一旦移出音符原位，hover 命中失败就会被误判为"悬停空白"，
/// 临时切成铅笔工具、中断本次拖拽。
pub(crate) fn sel_drag_in_progress(ui: &egui::Ui) -> bool {
    let id = ui.scope_id();
    SelDragFrameState::load(ui).is_dragging()
        || ui.data_mut(|d| {
            d.get_persisted::<Option<((f64, f32), egui::Pos2, egui::Pos2)>>(id.with("sel_drag"))
                .is_some_and(|v| v.is_some())
        })
}

impl SelDragFrameState {
    /// 是否有任一拖拽状态机正在进行。
    ///
    /// 新增状态时只改这里——`handle_sel_marquee` 与 `sel_drag_in_progress`
    /// 共用同一个判断，避免两处状态列表漂移（曾漏掉 scale/riff 导致拖控制点
    /// 同时拉起第二个选框）。
    pub(crate) fn is_dragging(&self) -> bool {
        self.note_drag_origin.is_some()
            || self.sel_resize_state.is_some()
            || self.sel_scale_state.is_some()
            || self.sel_riff_state.is_some()
            || self.transform_state.is_some()
            || self.edge_gesture.is_some()
            || self.sel_note_resize.is_some()
            || self.sel_note_move.is_some()
    }

    /// 从 egui 持久化加载拖拽状态（拖拽跨帧保持）。
    pub(crate) fn load(ui: &egui::Ui) -> Self {
        Self {
            note_drag_origin: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("note_drag_origin")))
                .unwrap_or(None),
            note_drag_layout: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("note_drag_layout")))
                .unwrap_or(None),
            note_drag_row_range: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("note_drag_row_range")))
                .unwrap_or(None),
            drag_notes: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("drag_notes")))
                .unwrap_or(None),
            preview_last_dk: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("note_drag_preview_dk")))
                .unwrap_or(0),
            note_drag_had_moved: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("note_drag_had_moved")))
                .unwrap_or(false),
            sel_resize_state: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("sel_resize_state")))
                .unwrap_or(None),
            sel_scale_state: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("sel_scale_state")))
                .unwrap_or(None),
            sel_riff_state: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("sel_riff_state")))
                .unwrap_or(None),
            transform_state: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("transform_state")))
                .unwrap_or(None),
            edge_gesture: ui
                .data_mut(|d| d.get_temp(ui.scope_id().with("sel_edge_gesture")))
                .unwrap_or(None),
            sel_note_resize: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("sel_note_resize_state")))
                .unwrap_or(None),
            sel_note_move: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("sel_note_move_state")))
                .unwrap_or(None),
            single_note_had_moved: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("single_note_had_moved")))
                .unwrap_or(false),
            note_drag_blank_in_selection: ui
                .data_mut(|d| d.get_persisted(ui.scope_id().with("note_drag_blank_in_selection")))
                .unwrap_or(false),
            ghost_notes: Vec::new(),
            hidden_notes: Vec::new(),
            preview_reqs: Vec::new(),
        }
    }

    /// 持久化拖拽状态（拖拽跨帧保持）。
    pub(crate) fn save(&mut self, ui: &mut egui::Ui) {
        // 解构出各状态字段的可变引用，避免闭包整体 move `self`。
        let Self {
            note_drag_origin,
            note_drag_layout,
            note_drag_row_range,
            drag_notes,
            note_drag_had_moved,
            sel_resize_state,
            sel_scale_state,
            sel_riff_state,
            transform_state,
            edge_gesture,
            sel_note_resize,
            sel_note_move,
            single_note_had_moved,
            note_drag_blank_in_selection,
            ..
        } = self;
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("note_drag_origin"),
                note_drag_origin.take(),
            )
        });
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("note_drag_layout"),
                note_drag_layout.take(),
            )
        });
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("note_drag_row_range"),
                *note_drag_row_range,
            )
        });
        ui.data_mut(|d| d.insert_persisted(ui.scope_id().with("drag_notes"), drag_notes.take()));
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("note_drag_had_moved"),
                *note_drag_had_moved,
            )
        });
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("sel_resize_state"),
                sel_resize_state.take(),
            )
        });
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("sel_scale_state"),
                sel_scale_state.take(),
            )
        });
        ui.data_mut(|d| {
            d.insert_persisted(ui.scope_id().with("sel_riff_state"), sel_riff_state.take())
        });
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("transform_state"),
                transform_state.take(),
            )
        });
        ui.data_mut(|d| d.insert_temp(ui.scope_id().with("sel_edge_gesture"), *edge_gesture));
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("sel_note_resize_state"),
                sel_note_resize.take(),
            )
        });
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("sel_note_move_state"),
                sel_note_move.take(),
            )
        });
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("single_note_had_moved"),
                *single_note_had_moved,
            )
        });
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("note_drag_blank_in_selection"),
                *note_drag_blank_in_selection,
            )
        });
    }

    /// Esc 取消当前 PR 选择工具手势：清全部拖拽/框选状态并恢复已提交选框。
    pub(crate) fn cancel_all(
        &mut self,
        ui: &mut egui::Ui,
        sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    ) {
        self.note_drag_origin = None;
        self.note_drag_layout = None;
        self.note_drag_row_range = None;
        self.drag_notes = None;
        self.preview_last_dk = 0;
        self.note_drag_had_moved = false;
        self.note_drag_blank_in_selection = false;
        self.sel_resize_state = None;
        self.sel_scale_state = None;
        self.sel_riff_state = None;
        self.transform_state = None;
        self.edge_gesture = None;
        self.sel_note_resize = None;
        self.sel_note_move = None;
        self.single_note_had_moved = false;
        self.ghost_notes.clear();
        self.hidden_notes.clear();
        self.preview_reqs.clear();
        sel_rect.cancel_drag();
        sel_rect.cancel_resize();
        sel_rect.clear_preview_rects();
        ui.data_mut(|d| {
            d.insert_persisted(
                ui.scope_id().with("sel_drag"),
                Option::<((f64, f32), egui::Pos2, egui::Pos2)>::None,
            );
        });
        super::free_quant::clear(ui, "free_quant_note_drag");
        super::free_quant::clear(ui, "free_quant_sel_note");
        self.save(ui);
    }

    /// 清理已 stale 的拖拽状态（指针抬起但状态未释放的兜底）。
    /// 清理指针已抬起但状态未释放的陈旧手势，返回是否清掉了手势
    /// （调用方据此结束可能仍在进行的试听会话）。
    pub(crate) fn clear_stale(
        &mut self,
        sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
        pointer: &egui::PointerState,
    ) -> bool {
        let mut cleared = false;
        if self.note_drag_origin.is_some() && !pointer.primary_down() && !pointer.primary_released()
        {
            self.note_drag_origin = None;
            self.note_drag_layout = None;
            self.note_drag_row_range = None;
            self.drag_notes = None;
            self.note_drag_had_moved = false;
            self.note_drag_blank_in_selection = false;
            sel_rect.cancel_drag();
            cleared = true;
        }
        if self.sel_resize_state.is_some() && !pointer.primary_down() && !pointer.primary_released()
        {
            self.sel_resize_state = None;
            self.drag_notes = None;
            sel_rect.cancel_resize();
            cleared = true;
        }
        if self.sel_scale_state.is_some() && !pointer.primary_down() && !pointer.primary_released()
        {
            self.sel_scale_state = None;
            self.drag_notes = None;
            sel_rect.cancel_resize();
            cleared = true;
        }
        if self.sel_riff_state.is_some() && !pointer.primary_down() && !pointer.primary_released() {
            self.sel_riff_state = None;
            sel_rect.clear_preview_rects();
            cleared = true;
        }
        if self.transform_state.is_some() && !pointer.primary_down() && !pointer.primary_released()
        {
            self.transform_state = None;
            sel_rect.clear_preview_rects();
            cleared = true;
        }
        if self.edge_gesture.is_some() && !pointer.primary_down() && !pointer.primary_released() {
            self.edge_gesture = None;
            self.drag_notes = None;
            cleared = true;
        }
        if self.sel_note_resize.is_some() && !pointer.primary_down() && !pointer.primary_released()
        {
            self.sel_note_resize = None;
            cleared = true;
        }
        if self.sel_note_move.is_some() && !pointer.primary_down() && !pointer.primary_released() {
            self.sel_note_move = None;
            self.single_note_had_moved = false;
            cleared = true;
        }
        cleared
    }
}
