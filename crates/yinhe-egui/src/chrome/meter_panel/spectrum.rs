use eframe::egui;
use rust_i18n::t;
use yinhe_meter::SpectrumAnalyzer;

use super::{MeterModule, grid, plot_bg, small_label};

/// 默认显示列数；列数越多，低音区插值台阶越细。
const DEFAULT_COLUMNS: usize = 512;
/// 频谱默认用更长窗口换取低频分辨率；谱线本身仍由 FFT 分辨率决定。
const FFT_SIZE: usize = 32_768;
const MIN_FREQ: f32 = 20.0;
const MAX_FREQ: f32 = 20_000.0;
const MIN_DB: f32 = -90.0;

pub(super) struct SpectrumModule {
    analyzer: SpectrumAnalyzer,
    smooth: Vec<f32>,
    outline: Vec<egui::Pos2>,
    last_dt: f32,
    /// 左端显示频率：捏合/滚轮放大时下探到更低频段。
    min_freq: f32,
    columns: usize,
}

impl SpectrumModule {
    pub(super) fn new(sample_rate: u32) -> Self {
        Self {
            analyzer: SpectrumAnalyzer::new(sample_rate, FFT_SIZE),
            smooth: vec![MIN_DB; DEFAULT_COLUMNS],
            outline: Vec::with_capacity(DEFAULT_COLUMNS),
            last_dt: 1.0 / 60.0,
            min_freq: MIN_FREQ,
            columns: DEFAULT_COLUMNS,
        }
    }

    fn x_for_freq(&self, rect: egui::Rect, freq: f32) -> f32 {
        let t = (freq.clamp(self.min_freq, MAX_FREQ) / self.min_freq).ln()
            / (MAX_FREQ / self.min_freq).ln();
        rect.min.x + rect.width() * t
    }
}

impl MeterModule for SpectrumModule {
    fn update(&mut self, samples: &[f32], _sample_rate: u32, dt: f32) {
        self.last_dt = dt.max(1e-4);
        if !samples.is_empty() {
            self.analyzer.process(samples);
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        if ui.rect_contains_pointer(rect) {
            let zoom_delta = ui.input(|i| i.zoom_delta());
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            let factor = zoom_delta * (1.0 + scroll * 0.002);
            if (factor - 1.0).abs() > 1e-4 {
                self.min_freq = (self.min_freq / factor).clamp(MIN_FREQ, 2_000.0);
            }
        }
        if ui.rect_contains_pointer(rect)
            && ui.input(|i| {
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
            })
        {
            self.min_freq = MIN_FREQ;
        }

        plot_bg(ui, rect);
        let body = rect.shrink2(egui::vec2(6.0, 4.0));
        if body.width() < 20.0 || body.height() < 16.0 {
            return;
        }
        for f in [100.0, 1_000.0, 10_000.0] {
            if f < self.min_freq {
                continue;
            }
            let x = self.x_for_freq(body, f);
            small_label(
                ui,
                egui::pos2(x + 2.0, body.max.y - 1.0),
                egui::Align2::LEFT_BOTTOM,
                if f >= 1000.0 {
                    format!("{:.0}k", f / 1000.0)
                } else {
                    format!("{f:.0}")
                },
                crate::theme::text_muted(),
            );
        }

        let bins = self.analyzer.magnitudes_db();
        if bins.is_empty() {
            return;
        }
        let alpha = 1.0 - (-self.last_dt / 0.08).exp();
        for i in 0..self.columns {
            // 取每列中心频率，在对数轴/FFT 线性轴之间做插值：
            // 低频列间距常常小于一个 FFT bin，直接取整会画出很长的水平台阶。
            let f = self.min_freq
                * (MAX_FREQ / self.min_freq).powf((i as f32 + 0.5) / self.columns as f32);
            let exact_bin =
                f * self.analyzer.fft_size() as f32 / self.analyzer.sample_rate() as f32;
            let b0 = exact_bin.floor() as usize;
            let target = if b0 + 1 < bins.len() {
                let frac = exact_bin - b0 as f32;
                let a = bins[b0];
                let b = bins[b0 + 1];
                a + (b - a) * frac
            } else {
                bins.get(b0).copied().unwrap_or(MIN_DB)
            };
            self.smooth[i] += (target - self.smooth[i]) * alpha;
        }

        // 逐列画矩形而不是一个凹多边形：egui 对凹多边形填充会从首个顶点
        // 扇形三角化，出现大量从左下角发散的斜线。
        self.outline.clear();
        let col_w = body.width() / self.columns as f32 + 0.5;
        let fill = crate::theme::accent_active().gamma_multiply(0.20);
        for i in 0..self.columns {
            let db = self.smooth[i].clamp(MIN_DB, 0.0);
            let y = body.max.y - body.height() * (db - MIN_DB) / -MIN_DB;
            let x = body.min.x + body.width() * i as f32 / (self.columns - 1) as f32;
            ui.painter().rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x, y),
                    egui::pos2((x + col_w).min(body.max.x), body.max.y),
                ),
                0.0,
                fill,
            );
            self.outline.push(egui::pos2(x, y));
        }
        // 网格画在填充之上：浅色主题下填充会盖住底部网格。
        grid(ui.painter(), body, 6, 4);
        ui.painter().add(egui::Shape::line(
            std::mem::take(&mut self.outline),
            egui::Stroke::new(1.0, crate::theme::accent_active()),
        ));
        self.outline.reserve(self.columns);
    }

    fn reset(&mut self) {
        self.analyzer.reset();
        self.smooth.fill(MIN_DB);
        self.min_freq = MIN_FREQ;
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(t!("meter.fft_size"));
            let size = self.analyzer.fft_size();
            crate::widgets::combo::combo_box(
                ui,
                "meter_spectrum_fft",
                size.to_string(),
                120.0,
                |ui| {
                    for &candidate in yinhe_meter::spectrum::FFT_SIZES {
                        if crate::widgets::combo::combo_item(
                            ui,
                            size == candidate,
                            candidate.to_string(),
                        )
                        .clicked()
                        {
                            self.analyzer =
                                SpectrumAnalyzer::new(self.analyzer.sample_rate(), candidate);
                            self.smooth.fill(MIN_DB);
                        }
                    }
                },
            );
        });
        ui.horizontal(|ui| {
            ui.label(t!("meter.columns"));
            let columns = self.columns;
            crate::widgets::combo::combo_box(
                ui,
                "meter_spectrum_columns",
                columns.to_string(),
                120.0,
                |ui| {
                    for candidate in [256_usize, 512, 1024] {
                        if crate::widgets::combo::combo_item(
                            ui,
                            columns == candidate,
                            candidate.to_string(),
                        )
                        .clicked()
                        {
                            self.columns = candidate;
                            self.smooth = vec![MIN_DB; candidate];
                        }
                    }
                },
            );
        });
    }
}
