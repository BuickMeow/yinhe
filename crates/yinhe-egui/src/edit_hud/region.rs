//! MIRINAE 区域 HUD 参数摘要与面板（默认值/草稿/永久区域共用一套控件）。

use eframe::egui::{self, Sense, WidgetInfo};
use rust_i18n::t;
use yinhe_editor_core::document::mirinae_edit::{RegionEditOp, RegionVelocityPreset};
use yinhe_editor_core::edit_state::RegionCreateDefaults;
use yinhe_editor_core::num_expr::{apply_ops, parse_num_expr};
use yinhe_types::{MirinaeRegion, RegionGrid, RegionGridAlign, VelocityGradient};

use crate::selection::note_fields::FieldTargetKey;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 渐变类型（固定 / 水平线性 / 行内）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GradientMode {
    Fixed,
    Linear,
    Row,
}

impl GradientMode {
    fn index(self) -> usize {
        match self {
            Self::Fixed => 0,
            Self::Linear => 1,
            Self::Row => 2,
        }
    }

    fn from_index(i: usize) -> Option<Self> {
        match i {
            0 => Some(Self::Fixed),
            1 => Some(Self::Linear),
            2 => Some(Self::Row),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Agg<T: Copy + PartialOrd> {
    first: Option<T>,
    min: Option<T>,
    max: Option<T>,
    same: bool,
}

impl<T: Copy + PartialOrd> Default for Agg<T> {
    fn default() -> Self {
        Self {
            first: None,
            min: None,
            max: None,
            same: true,
        }
    }
}

impl<T: Copy + PartialOrd> Agg<T> {
    fn push(&mut self, value: T) {
        if self.first.is_none() {
            self.first = Some(value);
            self.min = Some(value);
            self.max = Some(value);
        } else {
            if self.first.is_some_and(|v| v != value) {
                self.same = false;
            }
            if let Some(min) = self.min.as_mut()
                && value < *min
            {
                *min = value;
            }
            if let Some(max) = self.max.as_mut()
                && value > *max
            {
                *max = value;
            }
        }
    }

    fn uniform(&self) -> Option<T> {
        self.same.then_some(self.first).flatten()
    }

    fn range(&self) -> Option<(T, T)> {
        self.min.zip(self.max)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SameAgg<T: Copy + PartialEq> {
    present: bool,
    first: Option<T>,
    same: bool,
}

impl<T: Copy + PartialEq> SameAgg<T> {
    fn push(&mut self, value: T) {
        if !self.present {
            self.present = true;
            self.first = Some(value);
            self.same = true;
        } else if self.first.is_some_and(|v| v != value) {
            self.same = false;
        }
    }
    fn uniform(&self) -> Option<T> {
        self.same.then_some(self.first).flatten()
    }
}

/// 一组区域（或默认值/草稿）的参数聚合，用于显示单值/混合范围/枚举混合态。
#[derive(Clone, Debug, Default)]
pub(crate) struct RegionParamSummary {
    pub(crate) object_count: usize,
    pub(crate) editable_count: usize,
    pub(crate) generated_count: Option<u64>,
    pub(crate) generated_estimate: bool,
    source_count: usize,
    velocity: Agg<u8>,
    grid_on: usize,
    grid_off: usize,
    grid_step: Agg<u32>,
    grid_align: SameAgg<RegionGridAlign>,
    grid_duty: Agg<f32>,
    fixed_n: usize,
    linear_n: usize,
    row_n: usize,
    grad_start: Agg<u8>,
    grad_end: Agg<u8>,
}

impl RegionParamSummary {
    pub(crate) fn from_single(
        velocity: u8,
        grid: Option<RegionGrid>,
        gradient: &VelocityGradient,
    ) -> Self {
        let mut s = Self {
            object_count: 1,
            editable_count: 1,
            source_count: 1,
            ..Self::default()
        };
        s.push_params(velocity, grid, gradient);
        s
    }

    pub(crate) fn from_regions(regions: &[&MirinaeRegion], ppq: u32, editable: usize) -> Self {
        let mut s = Self {
            object_count: regions.len(),
            editable_count: editable,
            source_count: regions.len(),
            ..Self::default()
        };
        let mut generated: Option<u64> = Some(0);
        for region in regions {
            s.push_params(region.velocity, region.grid, &region.velocity_gradient);
            if !region.generator_is_current() {
                generated = None;
                continue;
            }
            if let Some(total) = generated.as_mut() {
                let (count, _, _) = region.generated_stats(ppq);
                match total.checked_add(count) {
                    Some(next) => *total = next,
                    None => generated = None,
                }
            }
        }
        s.generated_count = generated;
        s
    }

    fn push_params(&mut self, velocity: u8, grid: Option<RegionGrid>, gradient: &VelocityGradient) {
        self.velocity.push(velocity);
        if let Some(grid) = grid {
            self.grid_on += 1;
            self.grid_step.push(grid.step_ticks);
            self.grid_align.push(grid.align);
            self.grid_duty.push(grid.gate);
        } else {
            self.grid_off += 1;
        }
        match gradient {
            VelocityGradient::Fixed => self.fixed_n += 1,
            VelocityGradient::Linear {
                start_velocity,
                end_velocity,
                ..
            } => {
                self.linear_n += 1;
                self.grad_start.push(*start_velocity);
                self.grad_end.push(*end_velocity);
            }
            VelocityGradient::Row {
                start_velocity,
                end_velocity,
            } => {
                self.row_n += 1;
                self.grad_start.push(*start_velocity);
                self.grad_end.push(*end_velocity);
            }
        }
    }

    fn grid_all_on(&self) -> bool {
        self.source_count > 0 && self.grid_off == 0
    }
    fn grid_any_on(&self) -> bool {
        self.grid_on > 0
    }
    fn grid_mixed(&self) -> bool {
        self.grid_on > 0 && self.grid_off > 0
    }
    fn gradient_uniform(&self) -> Option<GradientMode> {
        if self.fixed_n == self.source_count && self.source_count > 0 {
            Some(GradientMode::Fixed)
        } else if self.linear_n == self.source_count && self.source_count > 0 {
            Some(GradientMode::Linear)
        } else if self.row_n == self.source_count && self.source_count > 0 {
            Some(GradientMode::Row)
        } else {
            None
        }
    }
    fn all_gradient_fixed(&self) -> bool {
        self.source_count > 0 && self.fixed_n == self.source_count
    }
    fn any_gradient_nonfixed(&self) -> bool {
        self.linear_n + self.row_n > 0
    }
}

/// 区域面板来源；只携带当前帧只读快照，写入通过返回请求交给 App。
pub(crate) enum RegionPanelInput {
    Defaults {
        defaults: RegionCreateDefaults,
        /// 当前默认力度（显式默认或跟随轨最近力度），用于显示。
        effective_velocity: u8,
        fallback_grid: RegionGrid,
    },
    Draft {
        velocity: u8,
        grid: Option<RegionGrid>,
        gradient: VelocityGradient,
        generated: Option<u64>,
        writable: bool,
        fallback_grid: RegionGrid,
    },
    Permanent {
        summary: RegionParamSummary,
        writable: bool,
        fallback_grid: RegionGrid,
    },
}

/// 区域参数编辑请求（由 App 决定写默认值/草稿/永久对象与通知）。
#[derive(Clone, Debug)]
pub(crate) enum RegionEditRequest {
    Defaults(RegionCreateDefaults),
    Draft {
        velocity: u8,
        grid: Option<RegionGrid>,
        gradient: VelocityGradient,
    },
    Permanent(RegionEditOp),
}

/// 面板统计行（不含标题已有对象数）：可改子集、生成量或预计量。
fn region_stats_text(summary: &RegionParamSummary) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if summary.object_count > 0 && summary.editable_count != summary.object_count {
        parts.push(t!("edit_hud.region.editable", n = summary.editable_count).to_string());
    }
    let generated = match summary.generated_count {
        Some(n) if summary.generated_estimate => t!("edit_hud.region.estimated", n = n).to_string(),
        Some(n) => t!("edit_hud.region.generated", n = n).to_string(),
        None => t!("edit_hud.region.generated", n = "—").to_string(),
    };
    parts.push(generated);
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// 渲染区域参数面板；`target` 用于输入缓冲与目标版本绑定。
pub(crate) fn show_region_panel(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    target: FieldTargetKey,
    input: RegionPanelInput,
) -> Option<RegionEditRequest> {
    enum Working {
        Defaults {
            defaults: RegionCreateDefaults,
            effective_velocity: u8,
        },
        Draft {
            velocity: u8,
            grid: Option<RegionGrid>,
            gradient: VelocityGradient,
            generated: Option<u64>,
            writable: bool,
        },
        Permanent {
            summary: RegionParamSummary,
            writable: bool,
        },
    }

    let (mut working, fallback_grid) = match &input {
        RegionPanelInput::Defaults {
            defaults,
            effective_velocity,
            fallback_grid,
        } => (
            Working::Defaults {
                defaults: defaults.clone(),
                effective_velocity: *effective_velocity,
            },
            *fallback_grid,
        ),
        RegionPanelInput::Draft {
            velocity,
            grid,
            gradient,
            generated,
            writable,
            fallback_grid,
        } => (
            Working::Draft {
                velocity: *velocity,
                grid: *grid,
                gradient: gradient.clone(),
                generated: *generated,
                writable: *writable,
            },
            *fallback_grid,
        ),
        RegionPanelInput::Permanent {
            summary,
            writable,
            fallback_grid,
        } => (
            Working::Permanent {
                summary: summary.clone(),
                writable: *writable,
            },
            *fallback_grid,
        ),
    };

    let summary = match &working {
        Working::Defaults {
            defaults,
            effective_velocity,
        } => {
            let mut s = RegionParamSummary {
                source_count: 1,
                ..Default::default()
            };
            s.push_params(
                defaults.velocity.unwrap_or(*effective_velocity),
                defaults.grid,
                &defaults.velocity_gradient,
            );
            s
        }
        Working::Draft {
            velocity,
            grid,
            gradient,
            generated,
            ..
        } => {
            let mut s = RegionParamSummary::from_single(*velocity, *grid, gradient);
            s.generated_count = *generated;
            s.generated_estimate = true;
            s
        }
        Working::Permanent { summary, .. } => summary.clone(),
    };
    let writable = match &working {
        Working::Defaults { .. } => true,
        Working::Draft { writable, .. } | Working::Permanent { writable, .. } => *writable,
    };

    let inner_w = ui.available_width().max(1.0);
    // 标题已显示对象数，这里只补充可改数与生成量/预计量，避免同屏重复“区域 N”。
    // 新建默认值不对应任何对象，不显示计数行。
    if !matches!(working, Working::Defaults { .. })
        && let Some(info) = region_stats_text(&summary)
    {
        let _ = typography::text_wrapped(
            ui,
            tokens,
            TypeStyle::Caption,
            tokens.palette.text_2,
            &info,
            inner_w,
        );
        ui.add_space(tokens.px(2.0));
    }

    let mut request: Option<RegionEditRequest> = None;
    let emit_working = |working: &Working, request: &mut Option<RegionEditRequest>| match working {
        Working::Defaults { defaults, .. } => {
            *request = Some(RegionEditRequest::Defaults(defaults.clone()));
        }
        Working::Draft {
            velocity,
            grid,
            gradient,
            ..
        } => {
            *request = Some(RegionEditRequest::Draft {
                velocity: *velocity,
                grid: *grid,
                gradient: gradient.clone(),
            });
        }
        Working::Permanent { .. } => {}
    };

    // ── 网格（复选框自身带可见标签，同时作为可访问名称）──
    let grid_checkbox_label = t!("edit_hud.region.grid").to_string();
    let mut grid_checked = summary.grid_all_on();
    let grid_mixed = summary.grid_mixed();
    let resp = controls::checkbox_mixed(
        ui,
        tokens,
        &mut grid_checked,
        grid_mixed,
        &grid_checkbox_label,
        writable,
    );
    crate::panel_catalog::publish_field_rect(
        ui.ctx(),
        crate::panel_catalog::FieldId::RegionGrid,
        resp.rect,
    );
    if resp.changed() && writable {
        let enable = grid_checked;
        match &mut working {
            Working::Defaults { defaults, .. } => {
                if enable {
                    defaults.grid = Some(RegionGrid::new(
                        fallback_grid.step_ticks,
                        fallback_grid.align,
                        fallback_grid.gate,
                    ));
                } else {
                    defaults.grid = None;
                }
                emit_working(&working, &mut request);
            }
            Working::Draft { grid, .. } => {
                if enable {
                    if grid.is_none() {
                        *grid = Some(RegionGrid::new(
                            fallback_grid.step_ticks,
                            fallback_grid.align,
                            fallback_grid.gate,
                        ));
                    }
                } else {
                    *grid = None;
                }
                emit_working(&working, &mut request);
            }
            Working::Permanent { .. } => {
                request = Some(RegionEditRequest::Permanent(RegionEditOp::GridEnabled {
                    enabled: enable,
                    default_grid: fallback_grid,
                }));
            }
        }
    }

    let grid_enabled = summary.grid_any_on() && writable;
    // 步长（tick）。
    let step_display = param_display(summary.grid_step.clone(), |v| v.to_string());
    let row_start = ui.cursor().min;
    let step_action = param_number_row(
        ui,
        tokens,
        target,
        "grid_step",
        t!("edit_hud.region.grid_step").as_ref(),
        &step_display,
        grid_enabled,
        if summary.grid_step.uniform().is_some() {
            summary
                .grid_step
                .uniform()
                .unwrap_or(fallback_grid.step_ticks) as f64
        } else {
            summary
                .grid_step
                .range()
                .map_or(fallback_grid.step_ticks, |(lo, _)| lo) as f64
        },
        NumberKind::IntTick {
            min: 1.0,
            max: u32::MAX as f64,
        },
        "tick",
    );
    publish_region_row(ui, row_start, crate::panel_catalog::FieldId::RegionGridStep);
    if let Some(value) = step_action
        && writable
    {
        let step = value.round().clamp(1.0, f64::from(u32::MAX)) as u32;
        match &mut working {
            Working::Defaults { defaults, .. } => {
                if let Some(grid) = defaults.grid.as_mut() {
                    grid.step_ticks = step;
                    emit_working(&working, &mut request);
                }
            }
            Working::Draft { grid, .. } => {
                if let Some(grid) = grid.as_mut() {
                    grid.step_ticks = step;
                    emit_working(&working, &mut request);
                }
            }
            Working::Permanent { .. } => {
                request = Some(RegionEditRequest::Permanent(RegionEditOp::GridStep(step)));
            }
        }
    }

    // 对齐方式。
    let align_label = t!("edit_hud.region.grid_align").to_string();
    let align_options = [
        t!("edit_hud.region.align_global").to_string(),
        t!("edit_hud.region.align_row").to_string(),
    ];
    let align_refs: Vec<&str> = align_options.iter().map(|s| s.as_str()).collect();
    let mut align_active = summary.grid_align.uniform().map(|a| match a {
        RegionGridAlign::Grid => 0usize,
        RegionGridAlign::RowStart => 1usize,
    });
    let row_start = ui.cursor().min;
    row_simple(ui, tokens, &align_label, |ui, tokens| {
        if controls::segmented_control_optional(
            ui,
            tokens,
            &align_refs,
            &mut align_active,
            &format!("hud_region_align_{}_{}", target.doc_id, target.revision),
            grid_enabled,
        ) && let Some(index) = align_active
            && writable
        {
            let align = if index == 0 {
                RegionGridAlign::Grid
            } else {
                RegionGridAlign::RowStart
            };
            match &mut working {
                Working::Defaults { defaults, .. } => {
                    if let Some(grid) = defaults.grid.as_mut() {
                        grid.align = align;
                        emit_working(&working, &mut request);
                    }
                }
                Working::Draft { grid, .. } => {
                    if let Some(grid) = grid.as_mut() {
                        grid.align = align;
                        emit_working(&working, &mut request);
                    }
                }
                Working::Permanent { .. } => {
                    request = Some(RegionEditRequest::Permanent(RegionEditOp::GridAlign(align)));
                }
            }
        }
    });
    publish_region_row(
        ui,
        row_start,
        crate::panel_catalog::FieldId::RegionGridAlign,
    );

    // 占空比（%）：与普通音符 Gate（tick）区分。
    let duty_display = param_display(summary.grid_duty.clone(), format_gate_percent);
    let duty_base_percent = summary
        .grid_duty
        .uniform()
        .map(|g| f64::from(g) * 100.0)
        .unwrap_or_else(|| {
            summary
                .grid_duty
                .range()
                .map(|(lo, _)| f64::from(lo) * 100.0)
                .unwrap_or(f64::from(fallback_grid.gate) * 100.0)
        });
    let row_start = ui.cursor().min;
    let duty_action = param_number_row(
        ui,
        tokens,
        target,
        "grid_duty",
        t!("edit_hud.region.duty").as_ref(),
        &duty_display,
        grid_enabled,
        duty_base_percent,
        NumberKind::Decimals {
            min: 5.0,
            max: 100.0,
            decimals: 1,
        },
        "%",
    );
    publish_region_row(ui, row_start, crate::panel_catalog::FieldId::RegionGridDuty);
    if let Some(percent) = duty_action
        && writable
    {
        let gate = ((((percent.clamp(5.0, 100.0) / 100.0) * 1000.0).round() / 1000.0) as f32)
            .clamp(0.05, 1.0);
        match &mut working {
            Working::Defaults { defaults, .. } => {
                if let Some(grid) = defaults.grid.as_mut() {
                    grid.gate = gate.clamp(0.05, 1.0);
                    emit_working(&working, &mut request);
                }
            }
            Working::Draft { grid, .. } => {
                if let Some(grid) = grid.as_mut() {
                    grid.gate = gate.clamp(0.05, 1.0);
                    emit_working(&working, &mut request);
                }
            }
            Working::Permanent { .. } => {
                request = Some(RegionEditRequest::Permanent(RegionEditOp::GridDuty(
                    gate.clamp(0.05, 1.0),
                )));
            }
        }
    }

    // ── 力度渐变 ──
    let gradient_label = t!("edit_hud.region.gradient").to_string();
    let gradient_options = [
        t!("edit_hud.region.gradient_fixed").to_string(),
        t!("edit_hud.region.gradient_linear").to_string(),
        t!("edit_hud.region.gradient_row").to_string(),
    ];
    let gradient_refs: Vec<&str> = gradient_options.iter().map(|s| s.as_str()).collect();
    let mut gradient_active = summary.gradient_uniform().map(GradientMode::index);
    let row_start = ui.cursor().min;
    row_simple(ui, tokens, &gradient_label, |ui, tokens| {
        if controls::segmented_control_optional(
            ui,
            tokens,
            &gradient_refs,
            &mut gradient_active,
            &format!("hud_region_grad_{}_{}", target.doc_id, target.revision),
            writable,
        ) && let Some(index) = gradient_active
            && let Some(mode) = GradientMode::from_index(index)
            && writable
        {
            match &mut working {
                Working::Defaults { defaults, .. } => {
                    defaults.velocity_gradient = mode_gradient(mode, &defaults.velocity_gradient);
                    emit_working(&working, &mut request);
                }
                Working::Draft { gradient, .. } => {
                    *gradient = mode_gradient(mode, gradient);
                    emit_working(&working, &mut request);
                }
                Working::Permanent { .. } => {
                    let preset = match mode {
                        GradientMode::Fixed => RegionVelocityPreset::Fixed,
                        GradientMode::Linear => RegionVelocityPreset::Linear,
                        GradientMode::Row => RegionVelocityPreset::Row,
                    };
                    request = Some(RegionEditRequest::Permanent(RegionEditOp::GradientPreset(
                        preset,
                    )));
                }
            }
        }
    });
    publish_region_row(ui, row_start, crate::panel_catalog::FieldId::RegionGradient);

    // 固定力度：仅在全部固定渐变时适用；水平/行内时禁用。
    let velocity_enabled = writable && summary.all_gradient_fixed();
    let velocity_display = param_display(summary.velocity.clone(), |v| v.to_string());
    let velocity_base = summary
        .velocity
        .uniform()
        .or_else(|| summary.velocity.range().map(|(lo, _)| lo))
        .unwrap_or(100) as f64;
    let row_start = ui.cursor().min;
    let velocity_action = param_number_row(
        ui,
        tokens,
        target,
        "velocity",
        t!("edit_hud.region.velocity").as_ref(),
        &velocity_display,
        velocity_enabled,
        velocity_base,
        NumberKind::IntTick {
            min: 1.0,
            max: 127.0,
        },
        "",
    );
    publish_region_row(ui, row_start, crate::panel_catalog::FieldId::RegionVelocity);
    if let Some(value) = velocity_action
        && writable
        && velocity_enabled
    {
        let velocity = value.round().clamp(1.0, 127.0) as u8;
        match &mut working {
            Working::Defaults { defaults, .. } => {
                defaults.velocity = Some(velocity);
                emit_working(&working, &mut request);
            }
            Working::Draft { velocity: v, .. } => {
                *v = velocity;
                emit_working(&working, &mut request);
            }
            Working::Permanent { .. } => {
                request = Some(RegionEditRequest::Permanent(RegionEditOp::Velocity(
                    velocity,
                )));
            }
        }
    }

    // 渐端起止力度：固定渐变时禁用。
    let endpoints_enabled = writable && summary.any_gradient_nonfixed();
    let start_display = param_display(summary.grad_start.clone(), |v| v.to_string());
    let end_display = param_display(summary.grad_end.clone(), |v| v.to_string());
    let start_base = summary
        .grad_start
        .uniform()
        .or_else(|| summary.grad_start.range().map(|(lo, _)| lo))
        .unwrap_or(32) as f64;
    let end_base = summary
        .grad_end
        .uniform()
        .or_else(|| summary.grad_end.range().map(|(lo, _)| lo))
        .unwrap_or(127) as f64;
    let row_start = ui.cursor().min;
    let start_action = param_number_row(
        ui,
        tokens,
        target,
        "gradient_start",
        t!("edit_hud.region.gradient_start").as_ref(),
        &start_display,
        endpoints_enabled,
        start_base,
        NumberKind::IntTick {
            min: 1.0,
            max: 127.0,
        },
        "",
    );
    publish_region_row(
        ui,
        row_start,
        crate::panel_catalog::FieldId::RegionGradientStart,
    );
    if let Some(value) = start_action
        && writable
        && endpoints_enabled
    {
        let start = value.round().clamp(1.0, 127.0) as u8;
        match &mut working {
            Working::Defaults { defaults, .. } => {
                set_gradient_start(&mut defaults.velocity_gradient, start);
                emit_working(&working, &mut request);
            }
            Working::Draft { gradient, .. } => {
                set_gradient_start(gradient, start);
                emit_working(&working, &mut request);
            }
            Working::Permanent { .. } => {
                request = Some(RegionEditRequest::Permanent(RegionEditOp::GradientStart(
                    start,
                )));
            }
        }
    }
    let row_start = ui.cursor().min;
    let end_action = param_number_row(
        ui,
        tokens,
        target,
        "gradient_end",
        t!("edit_hud.region.gradient_end").as_ref(),
        &end_display,
        endpoints_enabled,
        end_base,
        NumberKind::IntTick {
            min: 1.0,
            max: 127.0,
        },
        "",
    );
    publish_region_row(
        ui,
        row_start,
        crate::panel_catalog::FieldId::RegionGradientEnd,
    );
    if let Some(value) = end_action
        && writable
        && endpoints_enabled
    {
        let end = value.round().clamp(1.0, 127.0) as u8;
        match &mut working {
            Working::Defaults { defaults, .. } => {
                set_gradient_end(&mut defaults.velocity_gradient, end);
                emit_working(&working, &mut request);
            }
            Working::Draft { gradient, .. } => {
                set_gradient_end(gradient, end);
                emit_working(&working, &mut request);
            }
            Working::Permanent { .. } => {
                request = Some(RegionEditRequest::Permanent(RegionEditOp::GradientEnd(end)));
            }
        }
    }

    // 渐变预览条（固定渐变不显示）。
    if summary.any_gradient_nonfixed() {
        let start = summary
            .grad_start
            .uniform()
            .or_else(|| summary.grad_start.range().map(|(lo, _)| lo))
            .unwrap_or(32);
        let end = summary
            .grad_end
            .uniform()
            .or_else(|| summary.grad_end.range().map(|(_, hi)| hi))
            .unwrap_or(127);
        paint_gradient_preview(ui, tokens, start, end);
    }

    request
}

fn mode_gradient(mode: GradientMode, old: &VelocityGradient) -> VelocityGradient {
    let (start, end) = match old {
        VelocityGradient::Linear {
            start_velocity,
            end_velocity,
            ..
        }
        | VelocityGradient::Row {
            start_velocity,
            end_velocity,
        } => (*start_velocity, *end_velocity),
        VelocityGradient::Fixed => (32, 127),
    };
    match mode {
        GradientMode::Fixed => VelocityGradient::Fixed,
        // 线性坐标由 transients 的 fitted_to_geometry 在提交前拟合。
        GradientMode::Linear => VelocityGradient::Linear {
            start_velocity: start,
            end_velocity: end,
            start_tick: 0.0,
            start_key: 0.0,
            end_tick: 0.0,
            end_key: 0.0,
        },
        GradientMode::Row => VelocityGradient::Row {
            start_velocity: start,
            end_velocity: end,
        },
    }
}

fn set_gradient_start(gradient: &mut VelocityGradient, start: u8) {
    match gradient {
        VelocityGradient::Fixed => {}
        VelocityGradient::Linear { start_velocity, .. }
        | VelocityGradient::Row { start_velocity, .. } => *start_velocity = start.clamp(1, 127),
    }
}

fn set_gradient_end(gradient: &mut VelocityGradient, end: u8) {
    match gradient {
        VelocityGradient::Fixed => {}
        VelocityGradient::Linear { end_velocity, .. }
        | VelocityGradient::Row { end_velocity, .. } => *end_velocity = end.clamp(1, 127),
    }
}

struct ParamDisplay {
    text: String,
    placeholder: String,
}

fn param_display<T: Copy + PartialOrd>(agg: Agg<T>, fmt: impl Fn(T) -> String) -> ParamDisplay {
    if let Some(v) = agg.uniform() {
        ParamDisplay {
            text: fmt(v),
            placeholder: String::new(),
        }
    } else if let Some((lo, hi)) = agg.range() {
        let a = fmt(lo);
        let b = fmt(hi);
        ParamDisplay {
            text: String::new(),
            placeholder: if a == b { a } else { format!("{a}–{b}") },
        }
    } else {
        ParamDisplay {
            text: String::new(),
            placeholder: "—".to_string(),
        }
    }
}

fn format_gate_percent(gate: f32) -> String {
    let percent = gate * 100.0;
    if (percent - percent.round()).abs() < 0.05 {
        format!("{percent:.0}")
    } else {
        format!("{percent:.1}")
    }
}

#[derive(Clone, Copy)]
enum NumberKind {
    IntTick { min: f64, max: f64 },
    Decimals { min: f64, max: f64, decimals: usize },
}

impl NumberKind {
    fn normalize(self, value: f64) -> Option<f64> {
        if !value.is_finite() {
            return None;
        }
        match self {
            Self::IntTick { min, max } => {
                let v = value.round();
                (v >= min && v <= max).then_some(v)
            }
            Self::Decimals { min, max, decimals } => {
                let f = 10f64.powi(decimals as i32);
                let v = (value * f).round() / f;
                (v >= min && v <= max).then_some(v)
            }
        }
    }
}

fn row_simple(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    add: impl FnOnce(&mut egui::Ui, &Tokens),
) {
    let row_h = tokens.px(24.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(6.0);
        let label_w = tokens.px(64.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(label_w, row_h), Sense::hover());
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Label,
            tokens.palette.text_2,
            label,
            rect,
            false,
        );
        add(ui, tokens);
    });
}

fn publish_region_row(ui: &egui::Ui, start: egui::Pos2, field: crate::panel_catalog::FieldId) {
    let end = egui::pos2(ui.max_rect().right(), ui.cursor().min.y.max(start.y + 1.0));
    crate::panel_catalog::publish_field_rect(ui.ctx(), field, egui::Rect::from_min_max(start, end));
}

#[allow(clippy::too_many_arguments)]
fn param_number_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    target: FieldTargetKey,
    key: &'static str,
    label: &str,
    display: &ParamDisplay,
    enabled: bool,
    base: f64,
    kind: NumberKind,
    suffix: &str,
) -> Option<f64> {
    let ctx = ui.ctx().clone();
    let mut result = None;
    let row_h = tokens.px(24.0);
    let label_w = tokens.px(64.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(6.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(label_w, row_h), Sense::hover());
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Label,
            tokens.palette.text_2,
            label,
            rect,
            false,
        );
        let id_salt = ("edit_hud_region", target, key);
        let te_id = ui.scope_id().with(id_salt);
        let buf_id = te_id.with("buf");
        let is_editing = enabled && ctx.memory(|m| m.has_focus(te_id));
        let mut text: String = ctx.data(|d| d.get_temp(buf_id).unwrap_or_default());
        if !enabled && !text.is_empty() {
            text.clear();
            ctx.data_mut(|d| d.insert_temp::<String>(buf_id, String::new()));
        }
        let placeholder;
        if is_editing {
            placeholder = display.placeholder.clone();
        } else if text.is_empty() {
            text = display.text.clone();
            placeholder = display.placeholder.clone();
        } else {
            placeholder = display.placeholder.clone();
        }
        let suffix = if suffix.is_empty() { "" } else { suffix };
        let suffix_w = if suffix.is_empty() {
            0.0
        } else {
            typography::layout_no_wrap(
                ui.painter(),
                tokens,
                TypeStyle::Micro,
                tokens.palette.text_3,
                suffix,
            )
            .size()
            .x
        };
        let gap = if suffix.is_empty() {
            0.0
        } else {
            tokens.px(4.0)
        };
        let field_w_css =
            ((ui.available_width() - suffix_w - gap) / tokens.factor).clamp(1.0, 96.0);
        let resp = controls::text_field(
            ui,
            tokens,
            &mut text,
            field_w_css,
            &placeholder,
            id_salt,
            enabled,
        );
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::TextInput, enabled, label.to_string()));
        ctx.data_mut(|d| d.insert_temp(buf_id, text.clone()));
        if !suffix.is_empty() {
            let _ = typography::text_colored(
                ui,
                tokens,
                TypeStyle::Micro,
                tokens.palette.text_3,
                suffix,
            );
        }
        if is_editing {
            let escaped = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            if escaped {
                ctx.memory_mut(|m| m.surrender_focus(te_id));
                ctx.data_mut(|d| d.insert_temp::<String>(buf_id, String::new()));
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                text.clear();
            }
            let submit = !escaped
                && (resp.lost_focus()
                    || (resp.has_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter))));
            if submit {
                let trimmed = text.trim().replace('。', ".");
                if !trimmed.is_empty()
                    && let Some(ops) = parse_num_expr(&trimmed)
                {
                    let raw = apply_ops(&ops, base);
                    if let Some(value) = kind.normalize(raw) {
                        result = Some(value);
                    }
                }
                ctx.data_mut(|d| d.insert_temp::<String>(buf_id, String::new()));
            }
        }
    });
    result
}

fn paint_gradient_preview(ui: &mut egui::Ui, tokens: &Tokens, start: u8, end: u8) {
    let w = ui.available_width().max(1.0);
    let h = tokens.px(6.0);
    ui.add_space(tokens.px(1.0));
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    let left = crate::theme::accent_soft();
    let right = crate::theme::accent();
    let lo = f32::from(start.min(end).clamp(1, 127)) / 127.0;
    let hi = f32::from(start.max(end).clamp(1, 127)) / 127.0;
    let segments = 16usize;
    let seg_w = rect.width() / segments as f32;
    for i in 0..segments {
        let t = (i as f32 + 0.5) / segments as f32;
        let v = if start <= end {
            lo + (hi - lo) * t
        } else {
            hi - (hi - lo) * t
        };
        let color = yinhe_theme::egui_colors::mix(left, right, v.clamp(0.0, 1.0));
        let seg = egui::Rect::from_min_size(
            egui::pos2(rect.min.x + seg_w * i as f32, rect.min.y),
            egui::vec2(seg_w + 0.5, rect.height()),
        );
        ui.painter().rect_filled(seg, 0.0, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit_hud::{
        EditHudHost, HudContext, MixedSubset, apply_region_request_to_doc, resolve_context,
        show_panel,
    };
    use crate::selection::note_fields::FieldTargetKey;
    use crate::tool::Tool;
    use eframe::egui::{self, Key, Role};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use yinhe_core::NoteEvent;
    use yinhe_editor_core::audio_settings::layout::EditHudPreferences;
    use yinhe_editor_core::document::Document;
    use yinhe_editor_core::region::Region;
    use yinhe_editor_core::region_draft::RegionDraft;
    use yinhe_types::RegionId;

    struct RegionTestState {
        doc: Document,
        prefs: EditHudPreferences,
        host: EditHudHost,
        view: egui::Rect,
        tool: Tool,
        region_commits: usize,
        note_commits: usize,
    }

    fn make_doc() -> Document {
        let mut doc = Document::empty();
        let n = doc.data.model.tracks.len().max(2);
        doc.edit.track_pianoroll_visible = vec![true; n];
        doc.edit.track_visible = vec![true; n];
        doc.edit.track_locked = vec![false; n];
        doc.edit.track_selected = [1u16].into_iter().collect();
        doc.mark_saved();
        doc
    }

    fn swept_geometry() -> Region {
        Region::swept_line((0.0, 100.0), (240.0, 100.0), 120.0)
    }

    fn add_region(
        doc: &mut Document,
        velocity: u8,
        grid: Option<RegionGrid>,
        gradient: VelocityGradient,
    ) -> RegionId {
        let (id, _) = doc
            .create_region_with_properties(
                1,
                swept_geometry(),
                Vec::new(),
                velocity,
                grid,
                gradient,
            )
            .expect("create region");
        id
    }

    fn l_grid() -> String {
        t!("edit_hud.region.grid").to_string()
    }
    fn l_step() -> String {
        t!("edit_hud.region.grid_step").to_string()
    }
    fn l_duty() -> String {
        t!("edit_hud.region.duty").to_string()
    }
    fn l_align_row() -> String {
        t!("edit_hud.region.align_row").to_string()
    }
    fn l_grad_row() -> String {
        t!("edit_hud.region.gradient_row").to_string()
    }
    fn l_grad_fixed() -> String {
        t!("edit_hud.region.gradient_fixed").to_string()
    }
    fn l_grad_start() -> String {
        t!("edit_hud.region.gradient_start").to_string()
    }
    fn l_grad_end() -> String {
        t!("edit_hud.region.gradient_end").to_string()
    }
    fn l_region_velocity() -> String {
        t!("edit_hud.region.velocity").to_string()
    }
    fn l_note_velocity() -> String {
        crate::selection::note_fields::field_label(
            yinhe_editor_core::document::note_edit::NoteField::Velocity,
        )
        .to_string()
    }
    fn l_regions_n(n: usize) -> String {
        format!("{} {n}", t!("edit_hud.title.regions"))
    }
    fn l_notes_n(n: usize) -> String {
        format!("{} {n}", t!("edit_hud.title.notes"))
    }

    fn region_harness(mut doc: Document, tool: Tool) -> Harness<'static, RegionTestState> {
        let view = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0));
        doc.mark_saved();
        Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .allow_missing_glyphs()
            .with_size(egui::vec2(800.0, 600.0))
            .build_ui_state(
                move |ui, st: &mut RegionTestState| {
                    let context = resolve_context(ui.ctx(), &st.doc, st.tool);
                    let target = FieldTargetKey::from_doc(&st.doc);
                    let r = show_panel(
                        ui.ctx(),
                        st.view,
                        &context,
                        Some(target),
                        &mut st.prefs,
                        &mut st.host,
                    );
                    if let Some(req) = r.edit
                        && crate::selection::note_fields::commit_request_to_doc(
                            &mut st.doc,
                            &req,
                            "batch",
                        )
                    {
                        st.note_commits += 1;
                    }
                    if let Some(edit) = r.region_edit {
                        let before = st.doc.capture_snapshot();
                        if let Some(action) =
                            apply_region_request_to_doc(&mut st.doc, &edit, &r.region_ids, target)
                        {
                            st.doc.push_undo(action, "region", before);
                            st.doc.finish_history_change();
                            st.region_commits += 1;
                        }
                    }
                },
                RegionTestState {
                    doc,
                    prefs: EditHudPreferences::default(),
                    host: EditHudHost::default(),
                    view,
                    tool,
                    region_commits: 0,
                    note_commits: 0,
                },
            )
    }

    fn set_input(h: &mut Harness<'static, RegionTestState>, label: &str, text: &str) {
        h.get_by_role_and_label(Role::TextInput, label).click();
        h.step();
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        h.step();
        h.event(egui::Event::Text(text.into()));
        h.key_press(Key::Enter);
        h.step();
        h.step();
    }

    fn click_button(h: &mut Harness<'static, RegionTestState>, label: &str) {
        h.get_by_role_and_label(Role::Button, label).click();
        h.step();
        h.step();
    }

    fn click_checkbox(h: &mut Harness<'static, RegionTestState>, label: &str) {
        h.get_by_role_and_label(Role::CheckBox, label).click();
        h.step();
        h.step();
    }

    #[test]
    fn region_defaults_only_affect_future_creation_and_never_dirty_history() {
        let mut doc = make_doc();
        let existing = add_region(&mut doc, 90, None, VelocityGradient::Fixed);
        doc.edit.selected.clear();
        let mut h = region_harness(doc, Tool::Line);
        h.run();
        h.run();

        // 未开启网格前，步长/占空比/对齐均禁用（连续填充）。
        assert!(
            h.get_by_role_and_label(Role::TextInput, &l_step())
                .accesskit_node()
                .is_disabled()
        );
        assert!(
            h.get_by_role_and_label(Role::TextInput, &l_duty())
                .accesskit_node()
                .is_disabled()
        );
        assert!(
            h.get_by_role_and_label(Role::Button, &l_align_row())
                .accesskit_node()
                .is_disabled()
        );

        // 默认固定力度 70、网格 60 tick、行起点、占空比 50%、行内渐变 20..110。
        let label = l_region_velocity();
        set_input(&mut h, &label, "70");
        click_checkbox(&mut h, &l_grid());
        let label = l_step();
        set_input(&mut h, &label, "60");
        let label = l_duty();
        set_input(&mut h, &label, "50");
        click_button(&mut h, &l_align_row());
        click_button(&mut h, &l_grad_row());
        let label = l_grad_start();
        set_input(&mut h, &label, "20");
        let label = l_grad_end();
        set_input(&mut h, &label, "110");

        let st = h.state();
        let defaults = &st.doc.edit.region_create_defaults;
        assert_eq!(defaults.velocity, Some(70));
        let grid = defaults.grid.expect("默认网格");
        assert_eq!(grid.step_ticks, 60);
        assert_eq!(grid.align, RegionGridAlign::RowStart);
        assert!((grid.gate - 0.5).abs() < 0.001);
        assert_eq!(
            defaults.velocity_gradient,
            VelocityGradient::Row {
                start_velocity: 20,
                end_velocity: 110
            }
        );
        assert_eq!(st.doc.undo_past_len(), 0, "默认值不写工程历史");
        assert!(!st.doc.is_dirty(), "改默认值不置脏");
        assert_eq!(st.region_commits, 0);

        // 已有区域完全不受默认值影响。
        let old = st.doc.region(existing).unwrap();
        assert_eq!(old.velocity, 90);
        assert!(old.grid.is_none());
        assert_eq!(old.velocity_gradient, VelocityGradient::Fixed);
        assert_eq!(old.geometry, swept_geometry());

        // 用当前默认值新建 B：继承默认参数。
        let defaults = h.state().doc.edit.region_create_defaults.clone();
        let b = {
            let doc = &mut h.state_mut().doc;
            add_region(doc, 70, defaults.grid, defaults.velocity_gradient.clone())
        };
        let region = h.state().doc.region(b).unwrap();
        assert_eq!(region.velocity, 70);
        assert_eq!(region.grid.unwrap().step_ticks, 60);
        assert_eq!(region.grid.unwrap().align, RegionGridAlign::RowStart);
        assert_eq!(
            region.velocity_gradient,
            VelocityGradient::Row {
                start_velocity: 20,
                end_velocity: 110
            }
        );
    }

    #[test]
    fn draft_parameters_use_local_history_and_generated_stats_without_dirtying_document() {
        let mut doc = make_doc();
        let ppq = doc.data.model.meta.ppq;
        let draft = RegionDraft::from_geometry_with(
            doc.doc_id,
            1,
            100,
            ppq,
            swept_geometry(),
            Vec::new(),
            None,
            VelocityGradient::Fixed,
        );
        doc.edit.region_draft = Some(draft);
        let mut h = region_harness(doc, Tool::Line);
        h.run();
        h.run();
        let initial_count = h
            .state()
            .doc
            .edit
            .region_draft
            .as_ref()
            .unwrap()
            .resolved_region()
            .generated_stats(ppq)
            .0;
        assert!(initial_count > 0);

        click_checkbox(&mut h, &l_grid());
        let label = l_step();
        set_input(&mut h, &label, "60");
        let label = l_duty();
        set_input(&mut h, &label, "50");
        click_button(&mut h, &l_grad_row());
        let label = l_grad_start();
        set_input(&mut h, &label, "30");
        let label = l_grad_end();
        set_input(&mut h, &label, "90");

        {
            let st = h.state();
            let draft = st.doc.edit.region_draft.as_ref().expect("草稿仍在");
            let grid = draft.grid().expect("草稿网格");
            assert_eq!(grid.step_ticks, 60);
            assert!((grid.gate - 0.5).abs() < 0.001);
            assert_eq!(
                draft.velocity_gradient(),
                &VelocityGradient::Row {
                    start_velocity: 30,
                    end_velocity: 90
                }
            );
            assert_eq!(st.doc.undo_past_len(), 0, "草稿参数不写工程历史");
            assert!(!st.doc.is_dirty(), "草稿参数不置脏");
            assert_eq!(st.region_commits, 0);
            let count = draft.resolved_region().generated_stats(ppq).0;
            assert!(count > initial_count, "网格切分后预计生成量增加");
            assert!(draft.can_undo());
        }

        // 局部撤销只回退草稿上一步（结束力度），不影响几何与工程历史。
        assert!(h.state_mut().doc.undo_region_draft());
        let st = h.state();
        let draft = st.doc.edit.region_draft.as_ref().unwrap();
        assert_eq!(
            draft.velocity_gradient(),
            &VelocityGradient::Row {
                start_velocity: 30,
                end_velocity: 127
            }
        );
        assert_eq!(draft.geometry(), &swept_geometry());
        assert_eq!(st.doc.undo_past_len(), 0);
    }

    #[test]
    fn multi_region_edits_only_touch_changed_fields_and_keep_heterogeneous_peers() {
        let mut doc = make_doc();
        let a = add_region(
            &mut doc,
            50,
            Some(RegionGrid::new(30, RegionGridAlign::Grid, 0.5)),
            VelocityGradient::Row {
                start_velocity: 10,
                end_velocity: 20,
            },
        );
        let b = add_region(
            &mut doc,
            90,
            Some(RegionGrid::new(60, RegionGridAlign::RowStart, 1.0)),
            VelocityGradient::Row {
                start_velocity: 30,
                end_velocity: 40,
            },
        );
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([a, b]);
        let mut h = region_harness(doc, Tool::Select);
        h.run();
        h.run();
        {
            let context = resolve_context(&h.ctx, &h.state().doc, Tool::Select);
            let HudContext::Regions { summary, .. } = context else {
                panic!("应为多选区域上下文");
            };
            assert_eq!(summary.object_count, 2);
            let ppq = h.state().doc.data.model.meta.ppq;
            let expected = h.state().doc.region(a).unwrap().generated_stats(ppq).0
                + h.state().doc.region(b).unwrap().generated_stats(ppq).0;
            assert_eq!(
                summary.generated_count,
                Some(expected),
                "重叠区域生成量按对象累计且不物化音符"
            );
        }

        // 非固定渐变时固定力度字段禁用。
        assert!(
            h.get_by_role_and_label(Role::TextInput, &l_region_velocity())
                .accesskit_node()
                .is_disabled()
        );

        // 只改步长：各自对齐/占空比/渐变/力度保留。
        let step_label = l_step();
        set_input(&mut h, &step_label, "45");
        {
            let st = h.state();
            let ra = st.doc.region(a).unwrap();
            let rb = st.doc.region(b).unwrap();
            assert_eq!(ra.grid.unwrap().step_ticks, 45);
            assert_eq!(rb.grid.unwrap().step_ticks, 45);
            assert_eq!(ra.grid.unwrap().align, RegionGridAlign::Grid);
            assert_eq!(rb.grid.unwrap().align, RegionGridAlign::RowStart);
            assert!((ra.grid.unwrap().gate - 0.5).abs() < 0.001);
            assert!((rb.grid.unwrap().gate - 1.0).abs() < 0.001);
            assert_eq!(ra.velocity, 50);
            assert_eq!(rb.velocity, 90);
            assert_eq!(st.doc.undo_past_len(), 1);
            assert_eq!(st.region_commits, 1);
        }
        assert!(h.state_mut().doc.undo());
        h.step();
        assert_eq!(
            h.state().doc.region(a).unwrap().grid.unwrap().step_ticks,
            30
        );
        assert_eq!(
            h.state().doc.region(b).unwrap().grid.unwrap().step_ticks,
            60
        );
        assert!(h.state_mut().doc.redo());
        h.step();

        // 只改起始力度：各自结束力度保留。
        let start_label = l_grad_start();
        set_input(&mut h, &start_label, "33");
        {
            let st = h.state();
            assert_eq!(
                st.doc.region(a).unwrap().velocity_gradient,
                VelocityGradient::Row {
                    start_velocity: 33,
                    end_velocity: 20
                }
            );
            assert_eq!(
                st.doc.region(b).unwrap().velocity_gradient,
                VelocityGradient::Row {
                    start_velocity: 33,
                    end_velocity: 40
                }
            );
        }
        // 只改结束力度：共同起始力度已被上一步写成 33。
        let end_label = l_grad_end();
        set_input(&mut h, &end_label, "99");
        for id in [a, b] {
            assert_eq!(
                h.state().doc.region(id).unwrap().velocity_gradient,
                VelocityGradient::Row {
                    start_velocity: 33,
                    end_velocity: 99
                }
            );
        }
        let pushes = h.state().doc.undo_past_len();
        // 无变化输入不写历史。
        let step_label = l_step();
        set_input(&mut h, &step_label, "45");
        assert_eq!(h.state().doc.undo_past_len(), pushes);
        assert_eq!(h.state().region_commits, 3);

        // 切回固定渐变后可改固定力度，网格与渐变保持不变。
        click_button(&mut h, &l_grad_fixed());
        assert_eq!(
            h.state().doc.region(a).unwrap().velocity_gradient,
            VelocityGradient::Fixed
        );
        assert_eq!(
            h.state().doc.region(b).unwrap().velocity_gradient,
            VelocityGradient::Fixed
        );
        let vel_label = l_region_velocity();
        set_input(&mut h, &vel_label, "77");
        for id in [a, b] {
            let region = h.state().doc.region(id).unwrap();
            assert_eq!(region.velocity, 77);
            assert_eq!(region.grid.unwrap().step_ticks, 45);
            assert_eq!(region.velocity_gradient, VelocityGradient::Fixed);
        }

        // 单次区域编辑不污染新建默认值；切回区域工具空闲看到默认仍为空。
        let st = h.state_mut();
        st.doc.edit.selected.clear();
        st.doc.edit.sel_rect.rects.clear();
        st.tool = Tool::Line;
        h.run();
        h.run();
        let context = resolve_context(&h.ctx, &h.state().doc, Tool::Line);
        match context {
            HudContext::RegionDefaults { defaults, .. } => {
                assert_eq!(defaults, RegionCreateDefaults::default());
            }
            other => panic!("应为新建默认值上下文，实际 {other:?}"),
        }
    }

    #[test]
    fn mixed_selection_requires_explicit_subset_and_preserves_the_other_kind() {
        let mut doc = make_doc();
        doc.add_note(
            1,
            NoteEvent {
                id: 0,
                start_tick: 0,
                end_tick: 100,
                key: 60,
                velocity: 40,
            },
        )
        .unwrap();
        let note_id = doc.data.model.notes[60][0].id;
        let rid = add_region(
            &mut doc,
            50,
            Some(RegionGrid::new(30, RegionGridAlign::Grid, 0.5)),
            VelocityGradient::Fixed,
        );
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(0, 300, 60, 60, 1, 1);
        doc.edit.sel_rect.rects = vec![(0.0, 300.0, 60, 60)];
        doc.edit.selected.set_region_members([rid]);

        let context = resolve_context(&egui::Context::default(), &doc, Tool::Select);
        assert!(matches!(
            context,
            HudContext::Mixed {
                note_summary,
                region_ids,
                ..
            } if note_summary.count == 1 && region_ids == vec![rid]
        ));

        let mut h = region_harness(doc, Tool::Select);
        h.run();
        h.run();
        assert_eq!(
            h.state().host.mixed_subset,
            None,
            "混合选择不默认落到任一类"
        );
        assert!(h.query_by_role(Role::TextInput).is_none());

        let regions_label = l_regions_n(1);
        click_button(&mut h, &regions_label);
        assert_eq!(h.state().host.mixed_subset, Some(MixedSubset::Regions));
        let step_label = l_step();
        set_input(&mut h, &step_label, "45");
        {
            let st = h.state();
            assert_eq!(st.doc.region(rid).unwrap().grid.unwrap().step_ticks, 45);
            let note = &st.doc.data.model.notes[60][0];
            assert_eq!(note.id, note_id);
            assert_eq!(
                (note.start_tick, note.end_tick, note.velocity),
                (0, 100, 40)
            );
            assert_eq!(st.region_commits, 1);
            assert_eq!(st.note_commits, 0);
        }

        let notes_label = l_notes_n(1);
        click_button(&mut h, &notes_label);
        assert_eq!(h.state().host.mixed_subset, Some(MixedSubset::Notes));
        let note_velocity = l_note_velocity();
        set_input(&mut h, &note_velocity, "+10");
        {
            let st = h.state();
            let note = &st.doc.data.model.notes[60][0];
            assert_eq!(note.velocity, 50);
            assert_eq!((note.start_tick, note.end_tick), (0, 100));
            let region = st.doc.region(rid).unwrap();
            assert_eq!(region.velocity, 50);
            assert_eq!(region.grid.unwrap().step_ticks, 45);
            assert_eq!(st.note_commits, 1);
            assert_eq!(st.region_commits, 1);
            assert_eq!(st.doc.undo_past_len(), 2);
        }

        // 撤销只撤回最近一次普通音符编辑，区域参数保持。
        assert!(h.state_mut().doc.undo());
        h.step();
        assert_eq!(h.state().doc.data.model.notes[60][0].velocity, 40);
        assert_eq!(
            h.state().doc.region(rid).unwrap().grid.unwrap().step_ticks,
            45
        );

        // 选区变化后混合子集状态重置，不沿用旧子集。
        let rid2 = {
            let doc = &mut h.state_mut().doc;
            add_region(doc, 66, None, VelocityGradient::Fixed)
        };
        {
            let st = h.state_mut();
            st.doc.edit.selected.clear();
            st.doc.edit.selected.add_rect_track(0, 300, 60, 60, 1, 1);
            st.doc.edit.sel_rect.rects = vec![(0.0, 300.0, 60, 60)];
            st.doc.edit.selected.set_region_members([rid2]);
        }
        h.step();
        h.step();
        assert_eq!(
            h.state().host.mixed_subset,
            None,
            "选区指纹变化重置混合子集"
        );
        assert!(matches!(
            resolve_context(&h.ctx, &h.state().doc, Tool::Select),
            HudContext::Mixed { region_ids, .. } if region_ids == vec![rid2]
        ));
    }

    #[test]
    fn stale_or_locked_region_targets_do_not_write() {
        let mut doc = make_doc();
        let rid = add_region(
            &mut doc,
            80,
            Some(RegionGrid::new(30, RegionGridAlign::Grid, 1.0)),
            VelocityGradient::Fixed,
        );
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([rid]);
        let target = FieldTargetKey::from_doc(&doc);
        // 默认值请求在文档版本变化后失效。
        let defaults_edit = RegionEditRequest::Defaults(RegionCreateDefaults {
            velocity: Some(64),
            grid: None,
            velocity_gradient: VelocityGradient::Fixed,
        });
        doc.data.bump_revision();
        assert!(apply_region_request_to_doc(&mut doc, &defaults_edit, &[], target).is_none());
        assert_eq!(
            doc.edit.region_create_defaults,
            RegionCreateDefaults::default()
        );
        // 区域参数请求在目标版本变化后同样拒绝。
        let target = FieldTargetKey::from_doc(&doc);
        let edit = RegionEditRequest::Permanent(RegionEditOp::GridStep(45));
        doc.data.bump_revision();
        assert!(apply_region_request_to_doc(&mut doc, &edit, &[rid], target).is_none());
        assert_eq!(doc.region(rid).unwrap().grid.unwrap().step_ticks, 30);

        // 锁定轨上的区域：HUD 禁用编辑控件，不产生写入/历史。
        let mut doc = make_doc();
        let rid = add_region(
            &mut doc,
            80,
            Some(RegionGrid::new(30, RegionGridAlign::Grid, 1.0)),
            VelocityGradient::Fixed,
        );
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([rid]);
        doc.edit.track_locked[1] = true;
        let mut h = region_harness(doc, Tool::Select);
        h.run();
        h.run();
        assert!(
            h.get_by_role_and_label(Role::TextInput, &l_step())
                .accesskit_node()
                .is_disabled()
        );
        assert!(
            h.get_by_role_and_label(Role::TextInput, &l_region_velocity())
                .accesskit_node()
                .is_disabled()
        );
        assert!(
            h.get_by_role_and_label(Role::Button, &l_grad_fixed())
                .accesskit_node()
                .is_disabled()
        );
        assert_eq!(h.state().doc.undo_past_len(), 0);
        assert_eq!(
            h.state().doc.region(rid).unwrap().grid.unwrap().step_ticks,
            30
        );

        // 失效草稿：文档/PPQ 不匹配时上下文不可编辑，不显示参数控件。
        let mut doc = make_doc();
        let ppq = doc.data.model.meta.ppq;
        doc.doc_id = 7;
        let mut draft = RegionDraft::from_geometry_with(
            999,
            1,
            100,
            ppq,
            swept_geometry(),
            Vec::new(),
            None,
            VelocityGradient::Fixed,
        );
        draft.apply_change(swept_geometry(), Vec::new());
        doc.edit.region_draft = Some(draft);
        let mut h = region_harness(doc, Tool::Line);
        h.run();
        h.run();
        assert!(matches!(
            resolve_context(&h.ctx, &h.state().doc, Tool::Line),
            HudContext::Invalid { .. }
        ));
        assert!(h.query_by_role(Role::TextInput).is_none());
        assert_eq!(h.state().doc.undo_past_len(), 0);
    }

    #[test]
    fn activated_region_context_writes_only_active_and_conflicts_are_invalid() {
        let mut doc = make_doc();
        let active = add_region(
            &mut doc,
            70,
            Some(RegionGrid::new(30, RegionGridAlign::Grid, 1.0)),
            VelocityGradient::Fixed,
        );
        let other = add_region(
            &mut doc,
            70,
            Some(RegionGrid::new(30, RegionGridAlign::Grid, 1.0)),
            VelocityGradient::Fixed,
        );
        doc.edit.selected.clear();
        doc.edit.region_id = Some(active);
        let mut h = region_harness(doc, Tool::Line);
        h.run();
        h.run();
        assert!(matches!(
            resolve_context(&h.ctx, &h.state().doc, Tool::Line),
            HudContext::Regions { ids, .. } if ids == vec![active]
        ));
        let step_label = l_step();
        set_input(&mut h, &step_label, "45");
        assert_eq!(
            h.state()
                .doc
                .region(active)
                .unwrap()
                .grid
                .unwrap()
                .step_ticks,
            45
        );
        assert_eq!(
            h.state()
                .doc
                .region(other)
                .unwrap()
                .grid
                .unwrap()
                .step_ticks,
            30,
            "仅激活对象被修改"
        );

        // 激活对象与显式选区冲突：上下文标记 Invalid，不写任何对象。
        {
            let st = h.state_mut();
            st.doc.edit.selected.set_region_members([other]);
        }
        h.step();
        h.step();
        assert!(matches!(
            resolve_context(&h.ctx, &h.state().doc, Tool::Line),
            HudContext::Invalid { .. }
        ));
        assert!(h.query_by_role(Role::TextInput).is_none());
        let pushes = h.state().doc.undo_past_len();
        assert_eq!(
            h.state()
                .doc
                .region(other)
                .unwrap()
                .grid
                .unwrap()
                .step_ticks,
            30
        );
        assert_eq!(h.state().doc.undo_past_len(), pushes);
    }

    #[test]
    fn region_stats_line_avoids_repeating_header_object_count() {
        let mut summary = RegionParamSummary::from_single(
            90,
            Some(RegionGrid::new(60, RegionGridAlign::RowStart, 0.5)),
            &VelocityGradient::Fixed,
        );
        summary.object_count = 2;
        summary.editable_count = 1;
        summary.generated_count = Some(240);
        let line = region_stats_text(&summary).expect("统计行");
        assert_eq!(
            line,
            format!(
                "{} · {}",
                t!("edit_hud.region.editable", n = 1),
                t!("edit_hud.region.generated", n = 240)
            ),
            "标题已有区域数，统计行只补充可改数与生成量"
        );
        assert!(!line.contains(&t!("edit_hud.title.regions").to_string()));

        summary.editable_count = 2;
        assert_eq!(
            region_stats_text(&summary).as_deref(),
            Some(t!("edit_hud.region.generated", n = 240).as_ref()),
            "全部可改时不重复显示对象数/可改数"
        );

        summary.editable_count = 0;
        summary.generated_count = None;
        let locked = region_stats_text(&summary).expect("锁定统计行");
        assert_eq!(
            locked,
            format!(
                "{} · {}",
                t!("edit_hud.region.editable", n = 0),
                t!("edit_hud.region.generated", n = "—")
            )
        );

        let mut draft = RegionParamSummary::from_single(80, None, &VelocityGradient::Fixed);
        draft.generated_count = Some(120);
        draft.generated_estimate = true;
        assert_eq!(
            region_stats_text(&draft).as_deref(),
            Some(t!("edit_hud.region.estimated", n = 120).as_ref()),
            "草稿只显示预计量"
        );
    }

    #[test]
    fn dense_region_summary_uses_stats_without_materializing_notes() {
        use yinhe_editor_core::region::{Anchor, Contour};
        let geometry = Region {
            contours: vec![Contour {
                anchors: vec![
                    Anchor::new(0.0, 100.0),
                    Anchor::new(1_000_000.0, 100.0),
                    Anchor::new(1_000_000.0, 100.0),
                    Anchor::new(0.0, 100.0),
                ],
                closed: true,
            }],
        };
        let mut doc = make_doc();
        let (id, _) = doc
            .create_region_with_properties(
                1,
                geometry,
                Vec::new(),
                100,
                Some(RegionGrid::new(1, RegionGridAlign::Grid, 1.0)),
                VelocityGradient::Fixed,
            )
            .unwrap();
        let region = doc.region(id).unwrap();
        let summary = RegionParamSummary::from_regions(&[region], 480, 1);
        assert_eq!(summary.object_count, 1);
        assert_eq!(summary.generated_count, Some(1_000_000));
        assert_eq!(
            region.generated_stats(480).0,
            1_000_000,
            "统计与逐个生成总数一致但无需生成音符"
        );
    }

    #[test]
    fn gradient_preview_and_unit_labeling_distinguish_duty_from_gate() {
        assert_eq!(format_gate_percent(0.5), "50");
        assert_eq!(format_gate_percent(0.125), "12.5");
        let mut doc = make_doc();
        let rid = add_region(
            &mut doc,
            80,
            Some(RegionGrid::new(30, RegionGridAlign::Grid, 0.5)),
            VelocityGradient::Fixed,
        );
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([rid]);
        let mut h = region_harness(doc, Tool::Select);
        h.run();
        h.run();
        // 固定渐变：固定力度可用、端点禁用；占空比按 % 显示且生成量来自统计。
        assert!(
            !h.get_by_role_and_label(Role::TextInput, &l_region_velocity())
                .accesskit_node()
                .is_disabled()
        );
        assert!(
            h.get_by_role_and_label(Role::TextInput, &l_grad_start())
                .accesskit_node()
                .is_disabled()
        );
        assert!(matches!(
            resolve_context(&h.ctx, &h.state().doc, Tool::Select),
            HudContext::Regions { summary, .. } if summary.generated_count == Some(h.state().doc.region(rid).unwrap().generated_stats(h.state().doc.data.model.meta.ppq).0)
        ));

        // 切换到水平线性渐变：坐标按几何外接范围拟合，固定力度禁用。
        let linear_label = t!("edit_hud.region.gradient_linear");
        click_button(&mut h, linear_label.as_ref());
        let region = h.state().doc.region(rid).unwrap();
        let (min_t, max_t, min_k, max_k) = region.geometry.rough_bounds().unwrap();
        assert_eq!(
            region.velocity_gradient,
            VelocityGradient::Linear {
                start_velocity: 32,
                end_velocity: 127,
                start_tick: min_t,
                start_key: (min_k + max_k) * 0.5,
                end_tick: max_t,
                end_key: (min_k + max_k) * 0.5,
            }
        );
        assert!(
            h.get_by_role_and_label(Role::TextInput, &l_region_velocity())
                .accesskit_node()
                .is_disabled()
        );
        assert!(
            !h.get_by_role_and_label(Role::TextInput, &l_grad_start())
                .accesskit_node()
                .is_disabled()
        );
    }
}
