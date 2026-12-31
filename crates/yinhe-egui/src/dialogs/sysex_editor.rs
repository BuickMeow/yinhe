//! SysEx 原始编辑窗口：状态/载荷十六进制/目标轨/时间编辑与已知校验和显式修正。
//!
//! 窗口只维护可取消草稿；确认时把校验后的数据交回 App，按显式事件 id
//! 写入绑定文档。不自动补删 F7、不猜测未知厂商、不向外部设备发送。

use eframe::egui;
use rust_i18n::t;
use yinhe_core::SysexEvent;
use yinhe_types::{HexParseError, interpret_sysex, parse_hex_bytes};

use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::typography::{self, TypeStyle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SysexMode {
    Add,
    Edit(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SysexDraftError {
    InvalidTick,
    InvalidHexChar { pos: usize, ch: String },
    OddHexDigits { pos: usize },
}

/// 校验草稿（纯函数；界面与测试共用，错误定位到具体字符位置 1 基）。
pub fn validate_draft(tick_text: &str, hex_text: &str) -> Result<(u32, Vec<u8>), SysexDraftError> {
    let tick = tick_text
        .trim()
        .parse::<u32>()
        .map_err(|_| SysexDraftError::InvalidTick)?;
    let data =
        parse_hex_bytes(hex_text).map_err(|HexParseError { position, kind }| match kind {
            yinhe_types::HexErrorKind::InvalidChar => SysexDraftError::InvalidHexChar {
                pos: hex_text[..position].chars().count() + 1,
                ch: hex_text[position..]
                    .chars()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            },
            yinhe_types::HexErrorKind::OddDigits => SysexDraftError::OddHexDigits {
                pos: hex_text[..position].chars().count() + 1,
            },
        })?;
    Ok((tick, data))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SysexEditorAction {
    None,
    Confirm {
        doc_id: u64,
        id: Option<u32>,
        tick: u32,
        track: u16,
        status: u8,
        data: Vec<u8>,
    },
    Cancel,
}

fn info_row(
    ui: &mut egui::Ui,
    tokens: &crate::ui_kit::tokens::Tokens,
    label: &str,
    value: &str,
    color: egui::Color32,
) {
    ui.horizontal_top(|ui| {
        ui.add_space(tokens.px(4.0));
        ui.allocate_ui_with_layout(
            egui::vec2(tokens.px(92.0), tokens.px(20.0)),
            egui::Layout::left_to_right(egui::Align::TOP),
            |ui| {
                let _ = typography::text_colored(
                    ui,
                    tokens,
                    TypeStyle::Label,
                    tokens.palette.text_2,
                    label,
                );
            },
        );
        ui.add_space(tokens.px(12.0));
        let w = ui.available_width().max(1.0);
        let _ = typography::text_wrapped(ui, tokens, TypeStyle::Body, color, value, w);
    });
}

pub struct SysexEditorState {
    pub open: bool,
    owner: egui::ViewportId,
    doc_id: u64,
    mode: SysexMode,
    tick_text: String,
    hex_text: String,
    status_index: usize,
    track_index: usize,
    tracks: Vec<(u16, String)>,
}

impl Default for SysexEditorState {
    fn default() -> Self {
        Self {
            open: false,
            owner: egui::ViewportId::ROOT,
            doc_id: 0,
            mode: SysexMode::Add,
            tick_text: String::new(),
            hex_text: String::new(),
            status_index: 0,
            track_index: 0,
            tracks: Vec::new(),
        }
    }
}

impl SysexEditorState {
    pub(crate) fn owner(&self) -> egui::ViewportId {
        self.owner
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc_id
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_add(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        tick: u32,
        track: u16,
        tracks: Vec<(u16, String)>,
    ) {
        self.open = true;
        self.owner = owner;
        self.doc_id = doc_id;
        self.mode = SysexMode::Add;
        self.tick_text = tick.to_string();
        self.hex_text = "7E 7F 09 01 F7".to_string();
        self.status_index = 0;
        self.track_index = tracks.iter().position(|(id, _)| *id == track).unwrap_or(0);
        self.tracks = tracks;
    }

    pub fn open_edit(
        &mut self,
        owner: egui::ViewportId,
        doc_id: u64,
        event: &SysexEvent,
        tracks: Vec<(u16, String)>,
    ) {
        self.open = true;
        self.owner = owner;
        self.doc_id = doc_id;
        self.mode = SysexMode::Edit(event.id);
        self.tick_text = event.tick.to_string();
        self.hex_text = yinhe_types::format_hex_bytes(&event.data);
        self.status_index = if event.status == 0xF7 { 1 } else { 0 };
        self.track_index = tracks
            .iter()
            .position(|(id, _)| *id == event.track)
            .unwrap_or(0);
        self.tracks = tracks;
    }

    pub fn show(&mut self, ctx: &egui::Context) -> SysexEditorAction {
        if !self.open || self.owner != ctx.viewport_id() {
            return SysexEditorAction::None;
        }
        let title = match self.mode {
            SysexMode::Add => t!("dialog.sysex.add_title").to_string(),
            SysexMode::Edit(_) => t!("dialog.sysex.edit_title").to_string(),
        };
        let mut tick_text = self.tick_text.clone();
        let mut hex_text = self.hex_text.clone();
        let mut status_index = self.status_index.min(1);
        let mut track_index = self.track_index.min(self.tracks.len().saturating_sub(1));
        let validation = validate_draft(&tick_text, &hex_text);
        let cancel = t!("common.cancel").to_string();
        let ok = t!("common.ok").to_string();
        let tracks = &self.tracks;
        let outcome = crate::modal::show_with_footer(
            ctx,
            crate::modal::ModalOptions {
                id: egui::Id::unique("sysex_editor_dialog"),
                title: &title,
                width: 520.0,
                dismiss: crate::modal::ModalDismiss::CANCEL,
                alert: false,
                scope: crate::view_interaction::modal_input::ModalScope::Viewport,
                doc_id: Some(self.doc_id),
                draggable: false,
            },
            |ui, tokens| {
                ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                components::form_row(ui, tokens, t!("dialog.sysex.tick").as_ref(), |ui| {
                    let w = (ui.available_width() / tokens.factor).max(1.0);
                    let _ = controls::text_field(
                        ui,
                        tokens,
                        &mut tick_text,
                        w,
                        "",
                        "sysex_tick_field",
                        true,
                    );
                });
                let track_options: Vec<&str> = tracks.iter().map(|(_, l)| l.as_str()).collect();
                components::form_row(ui, tokens, t!("dialog.sysex.track").as_ref(), |ui| {
                    let w = (ui.available_width() / tokens.factor).max(1.0);
                    let _ = controls::combo_box(
                        ui,
                        tokens,
                        &mut track_index,
                        &track_options,
                        w,
                        "sysex_track_field",
                        !track_options.is_empty(),
                    );
                });
                components::form_row(ui, tokens, t!("dialog.sysex.status").as_ref(), |ui| {
                    let labels = ["F0", "F7"];
                    let w = (ui.available_width() / tokens.factor).max(1.0);
                    let _ = controls::combo_box(
                        ui,
                        tokens,
                        &mut status_index,
                        &labels,
                        w,
                        "sysex_status_field",
                        true,
                    );
                });
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width().max(1.0), tokens.px(112.0)),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add_space(tokens.px(4.0));
                        ui.allocate_ui_with_layout(
                            egui::vec2(tokens.px(92.0), tokens.px(20.0)),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                let _ = typography::text_colored(
                                    ui,
                                    tokens,
                                    TypeStyle::Label,
                                    tokens.palette.text_2,
                                    t!("dialog.sysex.payload").as_ref(),
                                );
                            },
                        );
                        ui.add_space(tokens.px(12.0));
                        let w = (ui.available_width() / tokens.factor).max(1.0);
                        let _ = controls::text_area(
                            ui,
                            tokens,
                            &mut hex_text,
                            w,
                            112.0,
                            "",
                            "sysex_payload_field",
                            true,
                        );
                    },
                );
                if let Err(err) = &validate_draft(&tick_text, &hex_text) {
                    let msg = match err {
                        SysexDraftError::InvalidTick => t!("dialog.sysex.error_tick").to_string(),
                        SysexDraftError::InvalidHexChar { pos, ch } => {
                            t!("dialog.sysex.error_hex_char", pos = pos, ch = ch).to_string()
                        }
                        SysexDraftError::OddHexDigits { pos } => {
                            t!("dialog.sysex.error_hex_odd", pos = pos).to_string()
                        }
                    };
                    typography::text_wrapped(
                        ui,
                        tokens,
                        TypeStyle::Caption,
                        tokens.palette.danger_text,
                        &msg,
                        ui.available_width(),
                    );
                }
                if let Ok((_, data)) = &validate_draft(&tick_text, &hex_text) {
                    let status = if status_index == 1 { 0xF7 } else { 0xF0 };
                    let info = interpret_sysex(status, data);
                    let summary = crate::sysex_text::summary_from_info(&info);
                    let trailer = crate::sysex_text::trailer_label(&info);
                    info_row(
                        ui,
                        tokens,
                        t!("dialog.sysex.summary").as_ref(),
                        &format!("{summary} · {trailer}"),
                        tokens.palette.text,
                    );
                    if let Some(cs) = info.checksum {
                        if cs.ok() {
                            info_row(
                                ui,
                                tokens,
                                t!("dialog.sysex.checksum").as_ref(),
                                t!("dialog.sysex.checksum_ok").as_ref(),
                                tokens.palette.text_2,
                            );
                        } else {
                            let msg = t!(
                                "dialog.sysex.checksum_bad",
                                expected = format!("{:02X}", cs.expected),
                                actual = format!("{:02X}", cs.actual)
                            )
                            .to_string();
                            info_row(
                                ui,
                                tokens,
                                t!("dialog.sysex.checksum").as_ref(),
                                &msg,
                                tokens.palette.danger_text,
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if controls::button(
                                        ui,
                                        tokens,
                                        t!("dialog.sysex.fix_checksum").as_ref(),
                                        controls::ButtonKind::Secondary,
                                        true,
                                    )
                                    .clicked()
                                        && let Some(fixed) = info.fixed_checksum_payload(data)
                                    {
                                        hex_text = yinhe_types::format_hex_bytes(&fixed);
                                    }
                                },
                            );
                        }
                    }
                }
            },
            crate::modal::ModalFooter::cancel_primary(&cancel, &ok, validation.is_ok()),
        );
        self.tick_text = tick_text;
        self.hex_text = hex_text;
        self.status_index = status_index;
        self.track_index = track_index;
        let Some(outcome) = outcome else {
            return SysexEditorAction::None;
        };
        let confirmed = outcome.footer_clicked == Some(1);
        if confirmed && let Ok((tick, data)) = validate_draft(&self.tick_text, &self.hex_text) {
            let track = self
                .tracks
                .get(self.track_index)
                .map(|(id, _)| *id)
                .unwrap_or(u16::MAX);
            let status = if self.status_index == 1 { 0xF7 } else { 0xF0 };
            let id = match self.mode {
                SysexMode::Add => None,
                SysexMode::Edit(id) => Some(id),
            };
            crate::modal::release_current(ctx);
            return SysexEditorAction::Confirm {
                doc_id: self.doc_id,
                id,
                tick,
                track,
                status,
                data,
            };
        }
        if confirmed || outcome.footer_clicked == Some(0) || outcome.dismissed {
            crate::modal::release_current(ctx);
            return SysexEditorAction::Cancel;
        }
        SysexEditorAction::None
    }
}

/// 打开窗口时构造轨道标签（含端口名），避免在模态内容里扫描模型。
pub(crate) fn track_options(doc: &yinhe_editor_core::document::Document) -> Vec<(u16, String)> {
    doc.data
        .model
        .tracks
        .iter()
        .enumerate()
        .map(|(i, tr)| {
            let name = if tr.name.is_empty() {
                t!("event_browser.track_unnamed", n = i).to_string()
            } else {
                tr.name.clone()
            };
            (
                i as u16,
                t!(
                    "dialog.sysex.track_option",
                    track = i,
                    name = name,
                    port = tr.port
                )
                .to_string(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_draft_keeps_explicit_status_and_cancels_with_doc_switch() {
        let mut st = SysexEditorState::default();
        let tracks = vec![(0, "Master".to_string()), (2, "Track 2".to_string())];
        let event = SysexEvent {
            id: 9,
            tick: 480,
            track: 2,
            status: 0xF7,
            data: vec![0x80, 0xFF, 0x00],
        };
        st.open_edit(egui::ViewportId::ROOT, 77, &event, tracks.clone());
        assert!(st.open);
        assert_eq!(st.mode, SysexMode::Edit(9));
        assert_eq!(st.tick_text, "480");
        assert_eq!(st.hex_text, "80 FF 00");
        assert_eq!(st.status_index, 1);
        assert_eq!(st.track_index, 1);
        // 绑定其他文档的取消不影响；绑定同一文档切页/关闭窗口时取消且不写模型。
        let mut dialogs = crate::app::dialog_state::DialogState {
            sysex_editor: st,
            ..Default::default()
        };
        dialogs.cancel_for_doc(78);
        assert!(dialogs.sysex_editor.open);
        dialogs.cancel_for_doc(77);
        assert!(!dialogs.sysex_editor.open);

        let mut st = SysexEditorState::default();
        st.open_add(egui::ViewportId::ROOT, 77, 0, 2, tracks);
        assert_eq!(st.status_index, 0);
        assert_eq!(st.hex_text, "7E 7F 09 01 F7");
        let mut dialogs = crate::app::dialog_state::DialogState {
            sysex_editor: st,
            ..Default::default()
        };
        dialogs.cancel_doc_bound();
        assert!(!dialogs.sysex_editor.open);
    }

    struct EditorHarness {
        st: SysexEditorState,
        action: SysexEditorAction,
    }

    fn editor_harness(event: &SysexEvent) -> egui_kittest::Harness<'static, EditorHarness> {
        let mut st = SysexEditorState::default();
        st.open_edit(
            egui::ViewportId::ROOT,
            5,
            event,
            vec![(0, "Master".into()), (1, "Track 1".into())],
        );
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
                crate::theme::apply_to_ctx(ctx);
            })
            .with_size(egui::vec2(800.0, 600.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, h: &mut EditorHarness| {
                    let action = h.st.show(ui.ctx());
                    if action != SysexEditorAction::None {
                        h.action = action;
                    }
                },
                EditorHarness {
                    st,
                    action: SysexEditorAction::None,
                },
            );
        h.step();
        h.step();
        h
    }

    #[test]
    fn modal_blocks_invalid_draft_disables_ok_and_escape_cancels() {
        use egui_kittest::kittest::{NodeT as _, Queryable as _};
        let event = SysexEvent {
            id: 9,
            tick: 0,
            track: 1,
            status: 0xF0,
            data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
        };
        let mut h = editor_harness(&event);
        let ok_label = t!("common.ok").to_string();
        let ok = h.get_by_label(ok_label.as_str());
        assert!(!ok.accesskit_node().is_disabled());
        // 非法十六进制：确定禁用，点击不产生半条消息。
        h.state_mut().st.hex_text = "7E 7G".into();
        h.step();
        let ok = h.get_by_label(ok_label.as_str());
        assert!(ok.accesskit_node().is_disabled(), "非法输入必须禁用确定");
        let rect = ok.rect().center();
        crate::test_support::click_at(&mut h, rect);
        h.step();
        assert_eq!(h.state().action, SysexEditorAction::None);

        // Esc 取消，不输出确认动作。
        h.key_press(egui::Key::Escape);
        h.run();
        assert_eq!(h.state().action, SysexEditorAction::Cancel);
    }

    #[test]
    fn modal_tiny_window_keeps_actions_reachable() {
        use egui_kittest::kittest::Queryable as _;
        let event = SysexEvent {
            id: 1,
            tick: 0,
            track: 1,
            status: 0xF0,
            data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
        };
        let mut st = SysexEditorState::default();
        st.open_edit(
            egui::ViewportId::ROOT,
            5,
            &event,
            vec![(0, "Master".into()), (1, "Track 1".into())],
        );
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::theme::apply_to_ctx(ctx);
            })
            .with_size(egui::vec2(280.0, 220.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut SysexEditorState| {
                    if !matches!(st.show(ui.ctx()), SysexEditorAction::None) {
                        st.open = false;
                    }
                },
                st,
            );
        h.step();
        h.step();
        let cancel = t!("common.cancel").to_string();
        let ok = t!("common.ok").to_string();
        assert!(h.query_by_label(cancel.as_str()).is_some());
        assert!(h.query_by_label(ok.as_str()).is_some());
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(!h.state().open, "极小窗口下 Esc 仍可取消");
    }

    #[test]
    fn modal_checksum_fix_is_explicit_and_confirm_returns_original_bytes_otherwise() {
        use egui_kittest::kittest::Queryable as _;
        let addr = [0x40u8, 0x00, 0x7F];
        let sum: u32 = addr.iter().map(|&b| u32::from(b)).sum();
        let bad_chk = ((0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F) as u8 ^ 1;
        let bad = vec![
            0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, bad_chk, 0xF7,
        ];
        let event = SysexEvent {
            id: 3,
            tick: 120,
            track: 1,
            status: 0xF0,
            data: bad.clone(),
        };
        // 不点修正：确认原样返回坏校验和，不自动修复。
        let mut h = editor_harness(&event);
        let ok = t!("common.ok").to_string();
        let rect = h.get_by_label(ok.as_str()).rect().center();
        crate::test_support::click_at(&mut h, rect);
        h.step();
        match &h.state().action {
            SysexEditorAction::Confirm {
                id,
                tick,
                track,
                status,
                data,
                ..
            } => {
                assert_eq!(*id, Some(3));
                assert_eq!((*tick, *track, *status), (120, 1, 0xF0));
                assert_eq!(data, &bad, "未点修正时应逐字节保留既有异常数据");
            }
            other => panic!("expected confirm, got {other:?}"),
        }

        // 显式点「修正校验和」：仅校验和字节变化，其余字节含末尾 F7 不变。
        let mut h = editor_harness(&event);
        let fix_label = t!("dialog.sysex.fix_checksum").to_string();
        let fix_rect = h.get_by_label(fix_label.as_str()).rect().center();
        crate::test_support::click_at(&mut h, fix_rect);
        h.step();
        let ok_rect = h.get_by_label(ok.as_str()).rect().center();
        crate::test_support::click_at(&mut h, ok_rect);
        h.step();
        match &h.state().action {
            SysexEditorAction::Confirm { data, .. } => {
                let expected = yinhe_types::roland_expected_checksum(&[0x40, 0x00, 0x7F, 0x00]);
                assert_eq!(data[8], expected);
                assert_eq!(&data[..8], &bad[..8]);
                assert_eq!(data[9], 0xF7);
            }
            other => panic!("expected confirm after checksum fix, got {other:?}"),
        }
    }

    #[test]
    fn draft_validation_locates_exact_bad_character_and_preserves_bytes() {
        assert_eq!(
            validate_draft("480", "7E 7F, 09\n01 F7").unwrap(),
            (480, vec![0x7E, 0x7F, 0x09, 0x01, 0xF7])
        );
        assert_eq!(validate_draft("x", "00"), Err(SysexDraftError::InvalidTick));
        assert_eq!(
            validate_draft("0", "7E 7G"),
            Err(SysexDraftError::InvalidHexChar {
                pos: 5,
                ch: "G".into()
            })
        );
        assert_eq!(
            validate_draft("0", "7E 7"),
            Err(SysexDraftError::OddHexDigits { pos: 4 })
        );
        // 空载荷允许保留（不自动补 F7）。
        assert_eq!(validate_draft("0", "  ").unwrap(), (0, vec![]));
    }
}
