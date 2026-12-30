//! guard 的检查项目录与计划数据结构。
//!
//! 测试名称只在 `test_groups()` 维护一份；本地、hooks、CI 都通过 guard 选测。
//! 生产代码只在这里定义命令参数，执行器按统一方式运行和解析。

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    /// 必需项：失败、超时、零命中、缺样本/设备、执行错误都会导致 guard 不成功。
    Required,
    /// 条件项：设备或本地样本缺失时报告「未测」，不冒充通过。
    Conditional,
}

impl Requirement {
    pub fn label(self) -> &'static str {
        match self {
            Self::Required => "必需",
            Self::Conditional => "条件",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestSpec {
    pub id: String,
    pub title: String,
    pub package: String,
    /// `--lib` / `--bin yinhe-egui` / `--test document_edit`；为空表示整包测试。
    pub cargo_args: Vec<String>,
    pub filters: Vec<String>,
    pub skips: Vec<String>,
    pub requirement: Requirement,
    pub timeout_secs: u64,
}

impl TestSpec {
    pub fn new(id: &str, title: &str, package: &str, requirement: Requirement) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            package: package.to_string(),
            cargo_args: Vec::new(),
            filters: Vec::new(),
            skips: Vec::new(),
            requirement,
            timeout_secs: 120,
        }
    }

    pub fn cargo_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.cargo_args = args.into_iter().map(Into::into).collect();
        self
    }

    pub fn filters<I, S>(mut self, filters: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.filters = filters.into_iter().map(Into::into).collect();
        self
    }

    pub fn skips<I, S>(mut self, skips: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.skips = skips.into_iter().map(Into::into).collect();
        self
    }

    /// cargo 构建测试二进制的参数（不含 --no-run）。
    pub fn build_args(&self) -> Vec<String> {
        let mut args = vec![
            "test".to_string(),
            "--locked".into(),
            "-p".into(),
            self.package.clone(),
        ];
        args.extend(self.cargo_args.iter().cloned());
        args
    }

    /// 实际运行测试的参数。
    pub fn test_args(&self) -> Vec<String> {
        let mut args = self.build_args();
        args.push("--".into());
        args.extend(self.filters.iter().cloned());
        args.push("--nocapture".into());
        for skip in &self.skips {
            args.push("--skip".into());
            args.push(skip.clone());
        }
        args
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckKind {
    Fmt { packages: Vec<String> },
    Clippy { packages: Vec<String> },
    Layers,
    Test(TestSpec),
    BenchQuick,
    BenchEdit,
    DocsDiff,
    DocsLinks,
    FlutterAnalyze,
    FlutterTest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub id: String,
    pub title: String,
    pub kind: CheckKind,
    pub reasons: Vec<String>,
    pub requirement: Requirement,
    pub timeout_secs: u64,
}

impl PlanItem {
    pub fn command_preview(&self) -> String {
        match &self.kind {
            CheckKind::Fmt { packages } => {
                let mut s = "cargo fmt --check".to_string();
                for p in packages {
                    s.push_str(" -p ");
                    s.push_str(p);
                }
                s
            }
            CheckKind::Clippy { packages } => {
                let mut s = "cargo clippy --locked".to_string();
                for p in packages {
                    s.push_str(" -p ");
                    s.push_str(p);
                }
                s
            }
            CheckKind::Layers => "cargo xtask layers --check".into(),
            CheckKind::Test(spec) => {
                let mut s = "cargo".to_string();
                for a in spec.test_args() {
                    s.push(' ');
                    s.push_str(&a);
                }
                s
            }
            CheckKind::BenchQuick => {
                "cargo run --locked --release -p yinhe-bench -- quick --no-history --rounds 3"
                    .into()
            }
            CheckKind::BenchEdit => {
                "cargo run --locked --release -p yinhe-bench -- edit --rounds 3".into()
            }
            CheckKind::DocsDiff => "git diff --check（按当前比较范围）".into(),
            CheckKind::DocsLinks => "内部 Markdown 相对链接/引用检查".into(),
            CheckKind::FlutterAnalyze => "flutter analyze（flutter/ 目录）".into(),
            CheckKind::FlutterTest => "flutter test（flutter/ 目录）".into(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub items: Vec<PlanItem>,
    pub warnings: Vec<String>,
    /// 命中的行为与文件，用于报告"为什么选中"。
    pub hits: Vec<BehaviorHit>,
    pub unknown_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BehaviorHit {
    pub behavior: String,
    pub paths: Vec<String>,
    pub reason: String,
}

pub struct Planner {
    items: BTreeMap<String, PlanItem>,
    fmt_packages: Vec<String>,
    fmt_reasons: Vec<String>,
    clippy_packages: Vec<String>,
    clippy_reasons: Vec<String>,
    warnings: Vec<String>,
    hits: BTreeMap<String, BehaviorHit>,
    unknown_paths: Vec<String>,
}

impl Planner {
    pub fn new() -> Self {
        Self {
            items: BTreeMap::new(),
            fmt_packages: Vec::new(),
            fmt_reasons: Vec::new(),
            clippy_packages: Vec::new(),
            clippy_reasons: Vec::new(),
            warnings: Vec::new(),
            hits: BTreeMap::new(),
            unknown_paths: Vec::new(),
        }
    }

    pub fn add_hit(&mut self, behavior: &str, path: &str, reason: &str) {
        let entry = self
            .hits
            .entry(behavior.to_string())
            .or_insert_with(|| BehaviorHit {
                behavior: behavior.to_string(),
                paths: Vec::new(),
                reason: reason.to_string(),
            });
        if !entry.paths.iter().any(|p| p == path) {
            entry.paths.push(path.to_string());
        }
        if !entry.reason.contains(reason) {
            if !entry.reason.is_empty() {
                entry.reason.push('；');
            }
            entry.reason.push_str(reason);
        }
    }

    pub fn add_warning(&mut self, warning: impl Into<String>) {
        let warning = warning.into();
        if !self.warnings.contains(&warning) {
            self.warnings.push(warning);
        }
    }

    pub fn add_unknown(&mut self, path: &str, reason: &str) {
        if !self.unknown_paths.iter().any(|p| p == path) {
            self.unknown_paths.push(path.to_string());
        }
        self.add_warning(format!(
            "未知生产路径 {path}: {reason}；已扩大到默认回归检查"
        ));
        self.add_hit("未知生产路径", path, reason);
    }

    pub fn add_fmt(&mut self, package: &str, reason: &str) {
        if !self.fmt_packages.iter().any(|p| p == package) {
            self.fmt_packages.push(package.to_string());
        }
        let r = format!("{package}: {reason}");
        if !self.fmt_reasons.contains(&r) {
            self.fmt_reasons.push(r);
        }
    }

    pub fn add_clippy(&mut self, package: &str, reason: &str) {
        if !self.clippy_packages.iter().any(|p| p == package) {
            self.clippy_packages.push(package.to_string());
        }
        let r = format!("{package}: {reason}");
        if !self.clippy_reasons.contains(&r) {
            self.clippy_reasons.push(r);
        }
    }

    fn add_item(&mut self, item: PlanItem) {
        if let Some(existing) = self.items.get_mut(&item.id) {
            for r in item.reasons {
                if !existing.reasons.contains(&r) {
                    existing.reasons.push(r);
                }
            }
            // 同一检查若被条件与必需同时请求，以必需为准。
            if item.requirement == Requirement::Required {
                existing.requirement = Requirement::Required;
            }
            return;
        }
        self.items.insert(item.id.clone(), item);
    }

    pub fn add_layers(&mut self, reason: &str) {
        self.add_simple(
            "layers",
            "crate 分层与 egui 泄漏",
            CheckKind::Layers,
            Requirement::Required,
            120,
            reason,
        );
    }

    pub fn add_docs_diff(&mut self, reason: &str) {
        self.add_simple(
            "docs-diff",
            "差异空白检查",
            CheckKind::DocsDiff,
            Requirement::Required,
            120,
            reason,
        );
    }

    pub fn add_docs_links(&mut self, reason: &str) {
        self.add_simple(
            "docs-links",
            "Markdown 链接与引用检查",
            CheckKind::DocsLinks,
            Requirement::Required,
            120,
            reason,
        );
    }

    pub fn add_bench_quick(&mut self, reason: &str) {
        self.add_simple(
            "bench-quick",
            "quick 性能与工作量不变量",
            CheckKind::BenchQuick,
            Requirement::Required,
            120,
            reason,
        );
    }

    pub fn add_bench_edit(&mut self, reason: &str) {
        self.add_simple(
            "bench-edit",
            "编辑/历史/选区专项基准",
            CheckKind::BenchEdit,
            Requirement::Required,
            120,
            reason,
        );
    }

    pub fn add_flutter(&mut self, reason: &str) {
        self.add_simple(
            "flutter-analyze",
            "Flutter 静态检查",
            CheckKind::FlutterAnalyze,
            Requirement::Required,
            120,
            reason,
        );
        self.add_simple(
            "flutter-test",
            "Flutter 交互测试",
            CheckKind::FlutterTest,
            Requirement::Required,
            120,
            reason,
        );
    }

    fn add_simple(
        &mut self,
        id: &str,
        title: &str,
        kind: CheckKind,
        requirement: Requirement,
        timeout_secs: u64,
        reason: &str,
    ) {
        self.add_item(PlanItem {
            id: id.to_string(),
            title: title.to_string(),
            kind,
            reasons: vec![reason.to_string()],
            requirement,
            timeout_secs,
        });
    }

    pub fn add_test(&mut self, spec: TestSpec, reason: &str) {
        let id = spec.id.clone();
        let requirement = spec.requirement;
        if !self.items.contains_key(&id) {
            self.items.insert(
                id.clone(),
                PlanItem {
                    id: id.clone(),
                    title: spec.title.clone(),
                    kind: CheckKind::Test(spec),
                    reasons: Vec::new(),
                    requirement,
                    timeout_secs: 120,
                },
            );
        }
        let item = self.items.get_mut(&id).expect("inserted");
        if !item.reasons.iter().any(|r| r == reason) {
            item.reasons.push(reason.to_string());
        }
        if requirement == Requirement::Required {
            item.requirement = Requirement::Required;
            if let CheckKind::Test(existing) = &mut item.kind {
                existing.requirement = Requirement::Required;
            }
        }
    }

    pub fn finish(mut self) -> Plan {
        if !self.fmt_packages.is_empty() {
            let mut packages = std::mem::take(&mut self.fmt_packages);
            packages.sort();
            let reasons = std::mem::take(&mut self.fmt_reasons);
            self.add_item(PlanItem {
                id: "fmt".into(),
                title: "rustfmt 格式检查".into(),
                kind: CheckKind::Fmt { packages },
                reasons,
                requirement: Requirement::Required,
                timeout_secs: 120,
            });
        }
        if !self.clippy_packages.is_empty() {
            let mut packages = std::mem::take(&mut self.clippy_packages);
            packages.sort();
            let reasons = std::mem::take(&mut self.clippy_reasons);
            self.add_item(PlanItem {
                id: "clippy".into(),
                title: "Clippy 静态检查".into(),
                kind: CheckKind::Clippy { packages },
                reasons,
                requirement: Requirement::Required,
                timeout_secs: 120,
            });
        }
        // 固定顺序：先轻量格式/差异/静态检查，再测试组，再基准，最后 Flutter。
        let mut items: Vec<PlanItem> = self.items.into_values().collect();
        items.sort_by_key(|item| item_order(&item.kind, &item.id));
        Plan {
            items,
            warnings: self.warnings,
            hits: self.hits.into_values().collect(),
            unknown_paths: self.unknown_paths,
        }
    }
}

fn item_order(kind: &CheckKind, id: &str) -> (u8, String) {
    let rank = match kind {
        CheckKind::DocsDiff => 0,
        CheckKind::DocsLinks => 1,
        CheckKind::Fmt { .. } => 2,
        CheckKind::Clippy { .. } => 3,
        CheckKind::Layers => 4,
        CheckKind::FlutterAnalyze | CheckKind::FlutterTest => 5,
        CheckKind::Test(_) => 6,
        CheckKind::BenchQuick => 7,
        CheckKind::BenchEdit => 8,
    };
    (rank, id.to_string())
}

/// 所有测试组的唯一目录。注意过滤器只在这里维护。
pub fn test_spec(id: &str) -> Option<TestSpec> {
    let spec = match id {
        // ── yinhe-types / yinhe-core / yinhe-editor-core ──
        "types-note-bucket" => TestSpec::new(
            "types-note-bucket",
            "NoteBucket COW/分块/增量回归",
            "yinhe-types",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .filters(["note_bucket::tests"]),
        "types-lib" => TestSpec::new(
            "types-lib",
            "yinhe-types 其余单测",
            "yinhe-types",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .skips(["note_bucket::tests"]),
        "core-selection" => TestSpec::new(
            "core-selection",
            "Selection 身份/筛选/框选回归",
            "yinhe-core",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .filters(["selection::tests"]),
        "core-lib" => TestSpec::new(
            "core-lib",
            "yinhe-core 其余模型/事件/历史基础回归",
            "yinhe-core",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .skips(["selection::tests"]),
        "editor-history" => TestSpec::new(
            "editor-history",
            "编辑历史 Undo/Redo/增量/脏状态回归",
            "yinhe-editor-core",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .filters(["history::tests"]),
        "editor-lib" => TestSpec::new(
            "editor-lib",
            "yinhe-editor-core 其余编辑/文档/保存逻辑回归",
            "yinhe-editor-core",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .skips(["history::tests"]),
        // ── yinhe-wgpu ──
        "wgpu-shader" => TestSpec::new(
            "wgpu-shader",
            "WGSL 解析/校验/GLES3 翻译",
            "yinhe-wgpu",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .filters(["shader_tests::"]),
        "wgpu-pr" => TestSpec::new(
            "wgpu-pr",
            "PR cull/渲染像素/Ghost 设备专项",
            "yinhe-wgpu",
            Requirement::Conditional,
        )
        .cargo_args(["--lib"])
        .filters(["cull::", "render_pixel_tests::"]),
        "wgpu-pianoroll" => TestSpec::new(
            "wgpu-pianoroll",
            "PR 实例构建/摘要投影",
            "yinhe-wgpu",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .filters(["pianoroll::"]),
        "wgpu-arr" => TestSpec::new(
            "wgpu-arr",
            "AR 实例投影/裁剪",
            "yinhe-wgpu",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .filters(["arrangement::"]),
        "wgpu-am" => TestSpec::new(
            "wgpu-am",
            "AM 力度身份/摘要/曲线设备专项",
            "yinhe-wgpu",
            Requirement::Conditional,
        )
        .cargo_args(["--lib"])
        .filters(["automation::"]),
        "wgpu-common" => TestSpec::new(
            "wgpu-common",
            "GPU 顶点/缓存通用状态",
            "yinhe-wgpu",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .filters(["vertex::", "note_cache::"]),
        "wgpu-other" => TestSpec::new(
            "wgpu-other",
            "GPU 其余设备相关回归",
            "yinhe-wgpu",
            Requirement::Conditional,
        )
        .cargo_args(["--lib"])
        .skips([
            "shader_tests::",
            "cull::",
            "render_pixel_tests::",
            "pianoroll::",
            "arrangement::",
            "automation::",
            "vertex::",
            "note_cache::",
        ]),
        // ── yinhe-egui ──
        "egui-actions" => TestSpec::new(
            "egui-actions",
            "桌面编辑动作/剪贴板/拖动/目标回归",
            "yinhe-egui",
            Requirement::Required,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters([
            "app::actions::",
            "app::clipboard_sync::",
            "piano_view::drag::tests::",
        ]),
        "egui-automation" => TestSpec::new(
            "egui-automation",
            "AM 力度/曲线面板与共享投影回归",
            "yinhe-egui",
            Requirement::Conditional,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters(["piano_view::automation_panel::", "velocity::"]),
        "egui-arrange" => TestSpec::new(
            "egui-arrange",
            "AR 缩放/预取/布局回归",
            "yinhe-egui",
            Requirement::Conditional,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters(["arrange::"]),
        "egui-progressive" => TestSpec::new(
            "egui-progressive",
            "PR 渐进任务/旧结果拒收/Ghost/局部刷新设备专项",
            "yinhe-egui",
            Requirement::Conditional,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters(["piano_view::progressive::", "piano_view::gpu_upload::"]),
        "egui-gpu-view" => TestSpec::new(
            "egui-gpu-view",
            "公共 GPU 视图：恒等放置/唤醒/呈现计划",
            "yinhe-egui",
            Requirement::Required,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters(["gpu_view::tests::"]),
        "egui-render-context" => TestSpec::new(
            "egui-render-context",
            "公共 GPU 目标：纹理代次/UV/提交完成信号",
            "yinhe-egui",
            Requirement::Conditional,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters(["render_context::tests::"]),
        "egui-paint-budget" => TestSpec::new(
            "egui-paint-budget",
            "公共绘制预算：跨帧采样/耗时归属",
            "yinhe-egui",
            Requirement::Required,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters(["paint_budget::tests::"]),
        "egui-menu" => TestSpec::new(
            "egui-menu",
            "菜单/快捷键/上下文菜单回归",
            "yinhe-egui",
            Requirement::Required,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters([
            "chrome::menu_actions::",
            "shortcuts::",
            "dialogs::settings::shortcuts::",
            "piano_view::context_menu::",
            "context_menu_target::",
        ]),
        "egui-save" => TestSpec::new(
            "egui-save",
            "桌面自动保存/导入/加载回归",
            "yinhe-egui",
            Requirement::Required,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters([
            "app::pending_action_tests::",
            "app::autosave::",
            "app::midi_import::",
            "file_loader::",
        ]),
        "egui-audio" => TestSpec::new(
            "egui-audio",
            "桌面音频设置/软音源状态回归",
            "yinhe-egui",
            Requirement::Required,
        )
        .cargo_args(["--bin", "yinhe-egui"])
        .filters([
            "app::audio_state::",
            "app::soft_synth::",
            "audio_settings::",
        ]),
        // ── 音频/合成器 ──
        "audio-correctness" => TestSpec::new(
            "audio-correctness",
            "音频正确性（有限输出/确定性/首音/Undo 播放）",
            "yinhe-audio",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .filters(["audio_correctness::"]),
        "audio-lib" => TestSpec::new(
            "audio-lib",
            "音频引擎事件顺序/就绪/生命周期回归",
            "yinhe-audio",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .skips(["audio_correctness::"]),
        "synth-lib" => TestSpec::new(
            "synth-lib",
            "合成器 CPU 声道/事件/包络回归",
            "yinhe-synth",
            Requirement::Required,
        )
        .cargo_args(["--lib"])
        .skips([
            "channel_mask_keeps_voices_that_finish_in_block",
            "track_peak_accumulates_across_segments",
            "note_on_starts_at_event_frame",
            "overlapping_notes_end_precisely",
            "duplicate_note_on_batches_into_one_voice",
            "batched_voice_needs_all_note_offs_to_release",
        ]),
        "synth-tests" => TestSpec::new(
            "synth-tests",
            "SFZ 语义集成测试",
            "yinhe-synth",
            Requirement::Required,
        )
        .cargo_args(["--test", "sfz_semantics"]),
        "synth-sfz-samples" => TestSpec::new(
            "synth-sfz-samples",
            "需要本地 SFZ 音色库的合成器样本用例",
            "yinhe-synth",
            Requirement::Conditional,
        )
        .cargo_args(["--lib"])
        .filters([
            "channel_mask_keeps_voices_that_finish_in_block",
            "track_peak_accumulates_across_segments",
            "note_on_starts_at_event_frame",
            "overlapping_notes_end_precisely",
            "duplicate_note_on_batches_into_one_voice",
            "batched_voice_needs_all_note_offs_to_release",
        ]),
        // ── MIDI / 保存 / 导入导出 ──
        "midi-lib" => TestSpec::new(
            "midi-lib",
            "MIDI 解析/写入单测",
            "yinhe-midi",
            Requirement::Required,
        )
        .cargo_args(["--lib"]),
        "midi-tests" => TestSpec::new(
            "midi-tests",
            "MIDI 往返与差分集成测试",
            "yinhe-midi",
            Requirement::Required,
        )
        .cargo_args(["--tests"]),
        "yin-lib" => TestSpec::new(
            "yin-lib",
            "原生 .yin 容器/保存加载单测",
            "yinhe-yin",
            Requirement::Required,
        )
        .cargo_args(["--lib"]),
        "yin-tests" => TestSpec::new(
            "yin-tests",
            "原生 .yin 往返集成测试",
            "yinhe-yin",
            Requirement::Required,
        )
        .cargo_args(["--tests"]),
        "document-edit" => TestSpec::new(
            "document-edit",
            "文档编辑/重音/旁观对象/撤销重做集成回归",
            "yinhe-tests",
            Requirement::Required,
        )
        .cargo_args(["--test", "document_edit"]),
        "save-reopen" => TestSpec::new(
            "save-reopen",
            "工程保存重开/数据归属回归",
            "yinhe-tests",
            Requirement::Required,
        )
        .cargo_args(["--test", "yin_save_load_repro"])
        .skips(["real_midi_save_and_reopen_roundtrip"]),
        "real-midi-save" => TestSpec::new(
            "real-midi-save",
            "真实 MIDI 样本保存重开（条件样本）",
            "yinhe-tests",
            Requirement::Conditional,
        )
        .cargo_args(["--test", "yin_save_load_repro"])
        .filters(["real_midi_save_and_reopen_roundtrip"]),
        "tests-other" => TestSpec::new(
            "tests-other",
            "实例构建/视图数学集成回归",
            "yinhe-tests",
            Requirement::Required,
        )
        .cargo_args(["--test", "instance_building", "--test", "view_math"]),
        // ── 移动端 / Flutter 桥 ──
        "mobile-lib" => TestSpec::new(
            "mobile-lib",
            "移动端平台无关核心单测",
            "yinhe-mobile-core",
            Requirement::Required,
        )
        .cargo_args(["--lib"]),
        "mobile-tests" => TestSpec::new(
            "mobile-tests",
            "移动端保存恢复/任务竞态/自动化集成测试",
            "yinhe-mobile-core",
            Requirement::Required,
        )
        .cargo_args(["--tests"]),
        "flutter-bridge" => TestSpec::new(
            "flutter-bridge",
            "Flutter 纹理桥/FFI 单测",
            "yinhe-flutter",
            Requirement::Required,
        )
        .cargo_args(["--lib"]),
        // ── guard 自身 / 通用 crate ──
        "architecture-audit" => TestSpec::new(
            "architecture-audit",
            "架构扫描与依赖移除验收自测",
            "yinhe-test-helpers",
            Requirement::Required,
        )
        .cargo_args(["--example", "architecture_audit"]),
        "architecture" => TestSpec::new(
            "architecture",
            "核心依赖方向、通用 UI 与 GPU 模块边界",
            "yinhe-test-helpers",
            Requirement::Required,
        )
        .cargo_args(["--test", "architecture"]),
        "guard-self-test" => TestSpec::new(
            "guard-self-test",
            "guard 选测规则/范围/防假通过自测",
            "xtask",
            Requirement::Required,
        ),
        "cli-tests" => TestSpec::new(
            "cli-tests",
            "yinhe-cli 集成与单元测试",
            "yinhe-cli",
            Requirement::Required,
        ),
        _ => return None,
    };
    Some(spec)
}

/// 动态 crate 全量回归组（仅用于没有专用分组的 crate）。
pub fn crate_test_spec(crate_name: &str) -> Option<TestSpec> {
    if matches!(crate_name, "yinhe-test-helpers" | "yinhe-bench") {
        return None;
    }
    Some(TestSpec::new(
        &format!("crate:{crate_name}"),
        &format!("{crate_name} 测试套件"),
        crate_name,
        Requirement::Required,
    ))
}

/// 某 crate 的完整默认检查组。
pub fn crate_group_ids(crate_name: &str) -> Vec<&'static str> {
    match crate_name {
        "yinhe-types" => vec!["types-note-bucket", "types-lib"],
        "yinhe-core" => vec!["core-selection", "core-lib"],
        "yinhe-editor-core" => vec!["editor-history", "editor-lib"],
        "yinhe-wgpu" => vec![
            "wgpu-shader",
            "wgpu-pr",
            "wgpu-pianoroll",
            "wgpu-arr",
            "wgpu-am",
            "wgpu-common",
            "wgpu-other",
        ],
        "yinhe-egui" => vec![
            "egui-actions",
            "egui-automation",
            "egui-arrange",
            "egui-progressive",
            "egui-gpu-view",
            "egui-render-context",
            "egui-paint-budget",
            "egui-menu",
            "egui-save",
            "egui-audio",
        ],
        "yinhe-audio" => vec!["audio-correctness", "audio-lib"],
        "yinhe-synth" => vec!["synth-lib", "synth-tests", "synth-sfz-samples"],
        "yinhe-midi" => vec!["midi-lib", "midi-tests"],
        "yinhe-yin" => vec!["yin-lib", "yin-tests"],
        "yinhe-tests" => vec![
            "document-edit",
            "save-reopen",
            "real-midi-save",
            "tests-other",
        ],
        "yinhe-mobile-core" => vec!["mobile-lib", "mobile-tests"],
        "yinhe-flutter" => vec!["flutter-bridge"],
        "yinhe-cli" => vec!["cli-tests"],
        "xtask" => vec!["guard-self-test"],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::exec::{Status, TestCounts, classify_test_result};

    #[test]
    fn public_gpu_test_groups_keep_distinct_filters() {
        for (id, filter) in [
            ("egui-gpu-view", "gpu_view::tests::"),
            ("egui-render-context", "render_context::tests::"),
            ("egui-paint-budget", "paint_budget::tests::"),
        ] {
            let spec = test_spec(id).unwrap_or_else(|| panic!("缺少检查目录 {id}"));
            assert_eq!(spec.filters, vec![filter.to_string()]);
            assert_eq!(spec.package, "yinhe-egui");
            assert_eq!(
                spec.cargo_args,
                vec!["--bin".to_string(), "yinhe-egui".to_string()]
            );
        }
        assert!(crate_group_ids("yinhe-egui").contains(&"egui-gpu-view"));
        assert!(crate_group_ids("yinhe-egui").contains(&"egui-render-context"));
        assert!(crate_group_ids("yinhe-egui").contains(&"egui-paint-budget"));
    }

    #[test]
    fn one_typo_filter_group_cannot_be_masked_by_other_groups() {
        // gpu_view 过滤器拼错时这一组零命中，其他公共 GPU 组即使通过也不能掩盖。
        let mut typo = test_spec("egui-gpu-view").expect("gpu-view spec");
        typo.filters = vec!["gpu_veiw::tests::".into()];
        let zero_hit = TestCounts {
            suites: 1,
            filtered_out: 2,
            ..Default::default()
        };
        let (status, reason) = classify_test_result(
            Some(0),
            false,
            None,
            &zero_hit,
            typo.requirement,
            typo.timeout_secs,
        );
        assert_eq!(status, Status::Failed);
        assert!(reason.unwrap().contains("零命中"));
    }
}
