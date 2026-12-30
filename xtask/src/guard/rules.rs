//! 选测规则：路径 → 受影响行为 → 去重后的检查计划。
//!
//! 这是唯一的规则表：Git hooks、CI 与本地都调用同一套 `build_plan`。
//! 规则输出每项入选原因与命中的行为，未知生产路径不会静默跳过。

use std::path::Path;

use super::checks::{Plan, Planner, crate_group_ids, crate_test_spec, test_spec};
use super::scope::{Scope, is_markdown};
use crate::workspace::WorkspaceModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Docs,
    WorkspaceConfig,
    GuardRules,
    Flutter,
    GpuShared,
    PrRender,
    Arrangement,
    Automation,
    EditHistory,
    Selection,
    NoteBucket,
    EditInteraction,
    AudioSynth,
    SaveIo,
    MenuShortcut,
    Mobile,
    GenericCrate,
}

impl Behavior {
    fn label(self) -> &'static str {
        match self {
            Self::Docs => "文档",
            Self::WorkspaceConfig => "workspace 配置",
            Self::GuardRules => "guard/CI 规则自测",
            Self::Flutter => "Flutter 前端",
            Self::GpuShared => "公共 GPU/呈现（PR/AR/AM）",
            Self::PrRender => "PR 调度/上传/底层绘制/shader",
            Self::Arrangement => "AR 投影/缩放/预取",
            Self::Automation => "AM 力度/曲线/共享投影",
            Self::EditHistory => "编辑历史/Undo/Redo/GPU 增量/Ghost/音频同步",
            Self::Selection => "选区身份/重音/旁观对象/编辑后交互",
            Self::NoteBucket => "NoteBucket COW/增量/编辑后交互",
            Self::EditInteraction => "编辑交互/拖动/预览",
            Self::AudioSynth => "音频/合成器/加载",
            Self::SaveIo => "保存/导入导出",
            Self::MenuShortcut => "菜单/快捷键/工具",
            Self::Mobile => "移动端核心",
            Self::GenericCrate => "crate 回归",
        }
    }
}

pub fn build_plan(root: &Path, ws: &WorkspaceModel, scope: &Scope) -> Plan {
    let mut planner = Planner::new();
    if scope.is_empty() {
        return planner.finish();
    }
    planner.add_docs_diff("比较范围的差异/空白检查");

    let touched = scope.touched_paths();
    if let Some(path) = touched.keys().find(|p| {
        p.ends_with("Cargo.toml")
            || *p == "Cargo.lock"
            || p.starts_with("crates/yinhe-egui/src/")
            || p.starts_with("crates/yinhe-test-helpers/tests/")
            || p.starts_with("xtask/src/guard")
            || p.starts_with(".github/workflows/")
    }) {
        add_group(
            &mut planner,
            "architecture",
            &format!("{path}：检查依赖方向与桌面共享层"),
        );
    }
    if touched.keys().any(|p| {
        p.starts_with("crates/yinhe-test-helpers/")
            || p.starts_with("xtask/src/guard")
            || p == "xtask/src/quality.rs"
    }) {
        add_group(
            &mut planner,
            "architecture-audit",
            "架构扫描器或选测规则变化",
        );
    }
    let mut saw_docs = false;
    let mut saw_production_code = false;
    let mut saw_unknown = false;

    for (path, triggers) in &touched {
        let reason = triggers.join("；");
        if is_markdown(path) {
            saw_docs = true;
            planner.add_hit(Behavior::Docs.label(), path, &reason);
            continue;
        }
        if path.starts_with("docs/") {
            saw_docs = true;
            planner.add_hit(Behavior::Docs.label(), path, &reason);
            continue;
        }
        if path.starts_with(".github/workflows/") {
            add_group(
                &mut planner,
                "guard-self-test",
                &format!("{path}: {reason}"),
            );
            planner.add_hit(
                Behavior::GuardRules.label(),
                path,
                "CI 工作流变化，运行 guard 自测",
            );
            continue;
        }
        if path.starts_with("xtask/") {
            let rel = path.strip_prefix("xtask/").unwrap_or(path);
            add_crate_fmt_clippy(&mut planner, ws, "xtask", path, &reason);
            add_crate_groups(&mut planner, "xtask", &format!("{path}: {reason}"));
            planner.add_hit(
                Behavior::GuardRules.label(),
                path,
                &format!("{reason}；xtask/规则变化运行选测逻辑自测"),
            );
            let _ = rel;
            continue;
        }
        if path == "Cargo.toml"
            || path == "Cargo.lock"
            || path == ".cargo/config.toml"
            || path.starts_with(".cargo/")
        {
            add_default_regression(&mut planner, &format!("{path}: {reason}"));
            planner.add_hit(
                Behavior::WorkspaceConfig.label(),
                path,
                "workspace 依赖/构建配置变化",
            );
            saw_production_code = true;
            continue;
        }
        if path.starts_with("perf/") {
            planner.add_hit("基准数据", path, &reason);
            continue;
        }
        if path.starts_with("assets/")
            || path == ".gitignore"
            || path.starts_with("LICENSE")
            || path == "TODOS.md"
        {
            planner.add_hit("资源/元数据", path, &reason);
            continue;
        }
        if path.starts_with("flutter/") {
            planner.add_flutter(&format!("{path}: {reason}"));
            add_group(&mut planner, "mobile-lib", &format!("{path}: {reason}"));
            add_group(&mut planner, "mobile-tests", &format!("{path}: {reason}"));
            planner.add_hit(Behavior::Flutter.label(), path, &reason);
            continue;
        }
        if let Some(rest) = path.strip_prefix("crates/") {
            let mut parts = rest.splitn(2, '/');
            let crate_name = parts.next().unwrap_or("");
            let rel = parts.next().unwrap_or("");
            if ws.is_member(crate_name) {
                let test_only = is_test_only_path(rel);
                if !test_only && is_production_code(rel) {
                    saw_production_code = true;
                }
                add_crate_path(&mut planner, ws, crate_name, rel, path, &reason, test_only);
                continue;
            }
        }
        // 其他未识别的生产路径：显式警告并扩大检查。
        saw_unknown = true;
        planner.add_unknown(path, &reason);
        add_default_regression(
            &mut planner,
            &format!("{path}: 未知生产路径，扩大到默认回归检查"),
        );
    }

    if saw_docs && !scope.existing_doc_paths(root).is_empty() {
        let docs = scope.existing_doc_paths(root).join(", ");
        planner.add_docs_links(&format!("文档相对链接/引用：{docs}"));
    }
    if saw_production_code || saw_unknown {
        // 生产改动默认保留 quick 基准；未知路径也通过默认回归覆盖。
        planner.add_bench_quick("生产改动默认保留 bench quick");
        // 架构扫描自测覆盖新增循环/循环扩大/已消除关键边回归，避免只在改扫描器时才运行。
        add_group(
            &mut planner,
            "architecture-audit",
            "生产改动检查循环结构与已消除依赖回归",
        );
    }
    planner.finish()
}

fn is_production_code(rel: &str) -> bool {
    rel.starts_with("src/")
        || rel == "Cargo.toml"
        || rel == "build.rs"
        || rel.ends_with(".rs")
        || rel.ends_with(".wgsl")
}

fn is_test_only_path(rel: &str) -> bool {
    rel.starts_with("tests/")
        || rel.contains("/tests/")
        || rel.ends_with("_tests.rs")
        || rel.ends_with("/tests.rs")
        || rel == "src/tests.rs"
        || rel.contains("test_support")
}

fn add_group(planner: &mut Planner, id: &str, reason: &str) {
    if let Some(spec) = test_spec(id) {
        planner.add_test(spec, reason);
    }
}

fn add_crate_groups(planner: &mut Planner, crate_name: &str, reason: &str) {
    let ids = crate_group_ids(crate_name);
    if !ids.is_empty() {
        for id in ids {
            add_group(planner, id, reason);
        }
        return;
    }
    if let Some(spec) = crate_test_spec(crate_name) {
        planner.add_test(spec, reason);
    }
}

fn add_crate_fmt_clippy(
    planner: &mut Planner,
    ws: &WorkspaceModel,
    crate_name: &str,
    path: &str,
    reason: &str,
) {
    if !ws.is_member(crate_name) {
        return;
    }
    let why = format!("{path}: {reason}");
    planner.add_fmt(crate_name, &why);
    planner.add_clippy(crate_name, &why);
}

fn add_default_regression(planner: &mut Planner, reason: &str) {
    planner.add_layers(reason);
    for pkg in ["yinhe-core", "yinhe-editor-core", "yinhe-egui"] {
        planner.add_fmt(pkg, reason);
        planner.add_clippy(pkg, reason);
    }
    add_crate_groups(planner, "yinhe-core", reason);
    add_crate_groups(planner, "yinhe-editor-core", reason);
    add_crate_groups(planner, "yinhe-egui", reason);
    add_group(planner, "document-edit", reason);
    add_group(planner, "save-reopen", reason);
    add_group(planner, "real-midi-save", reason);
    add_crate_groups(planner, "yinhe-mobile-core", reason);
    planner.add_bench_quick(reason);
}

fn add_pr_checks(planner: &mut Planner, reason: &str) {
    for id in [
        "egui-progressive",
        "wgpu-pr",
        "wgpu-pianoroll",
        "wgpu-shader",
        "wgpu-common",
    ] {
        add_group(planner, id, reason);
    }
}

fn add_ar_am_checks(planner: &mut Planner, reason: &str) {
    for id in [
        "egui-arrange",
        "egui-automation",
        "wgpu-arr",
        "wgpu-pianoroll",
        "wgpu-am",
        "wgpu-common",
    ] {
        add_group(planner, id, reason);
    }
}

fn add_gpu_shared(planner: &mut Planner, reason: &str) {
    for id in ["egui-gpu-view", "egui-render-context", "egui-paint-budget"] {
        add_group(planner, id, reason);
    }
    add_pr_checks(planner, reason);
    add_ar_am_checks(planner, reason);
}

fn add_edit_history(planner: &mut Planner, reason: &str) {
    for id in [
        "editor-history",
        "editor-lib",
        "egui-actions",
        "egui-progressive",
        "audio-correctness",
        "document-edit",
    ] {
        add_group(planner, id, reason);
    }
    planner.add_bench_edit(reason);
}

fn add_selection(planner: &mut Planner, reason: &str) {
    for id in [
        "core-selection",
        "core-lib",
        "editor-history",
        "editor-lib",
        "document-edit",
        "egui-actions",
        "egui-progressive",
        "audio-correctness",
    ] {
        add_group(planner, id, reason);
    }
    planner.add_bench_edit(reason);
}

fn add_note_bucket(planner: &mut Planner, reason: &str) {
    for id in [
        "types-note-bucket",
        "editor-history",
        "document-edit",
        "egui-actions",
        "egui-progressive",
        "audio-correctness",
    ] {
        add_group(planner, id, reason);
    }
    planner.add_bench_edit(reason);
}

fn add_edit_interaction(planner: &mut Planner, reason: &str) {
    for id in ["egui-actions", "egui-progressive", "document-edit"] {
        add_group(planner, id, reason);
    }
}

fn add_audio(planner: &mut Planner, reason: &str) {
    for id in [
        "audio-correctness",
        "audio-lib",
        "synth-lib",
        "synth-tests",
        "synth-sfz-samples",
        "egui-audio",
    ] {
        add_group(planner, id, reason);
    }
}

fn add_save_io(planner: &mut Planner, reason: &str) {
    for id in [
        "document-edit",
        "save-reopen",
        "real-midi-save",
        "egui-actions",
        "egui-save",
        "mobile-tests",
        "midi-lib",
        "midi-tests",
        "yin-lib",
        "yin-tests",
        "cli-tests",
    ] {
        add_group(planner, id, reason);
    }
}

fn add_menu(planner: &mut Planner, reason: &str) {
    for id in ["egui-menu", "egui-actions"] {
        add_group(planner, id, reason);
    }
}

fn add_mobile(planner: &mut Planner, reason: &str) {
    for id in ["mobile-lib", "mobile-tests"] {
        add_group(planner, id, reason);
    }
}

fn add_behavior(planner: &mut Planner, behavior: Behavior, path: &str, reason: &str) {
    let combined = format!("{path}: {reason}");
    planner.add_hit(behavior.label(), path, reason);
    match behavior {
        Behavior::Docs => {}
        Behavior::WorkspaceConfig => add_default_regression(planner, &combined),
        Behavior::GuardRules => add_group(planner, "guard-self-test", &combined),
        Behavior::Flutter => {
            planner.add_flutter(&combined);
            add_mobile(planner, &combined);
        }
        Behavior::GpuShared => add_gpu_shared(planner, &combined),
        Behavior::PrRender => add_pr_checks(planner, &combined),
        Behavior::Arrangement | Behavior::Automation => add_ar_am_checks(planner, &combined),
        Behavior::EditHistory => add_edit_history(planner, &combined),
        Behavior::Selection => add_selection(planner, &combined),
        Behavior::NoteBucket => add_note_bucket(planner, &combined),
        Behavior::EditInteraction => add_edit_interaction(planner, &combined),
        Behavior::AudioSynth => add_audio(planner, &combined),
        Behavior::SaveIo => add_save_io(planner, &combined),
        Behavior::MenuShortcut => add_menu(planner, &combined),
        Behavior::Mobile => add_mobile(planner, &combined),
        Behavior::GenericCrate => add_default_regression(planner, &combined),
    }
}

fn add_crate_path(
    planner: &mut Planner,
    ws: &WorkspaceModel,
    crate_name: &str,
    rel: &str,
    path: &str,
    reason: &str,
    test_only: bool,
) {
    add_crate_fmt_clippy(planner, ws, crate_name, path, reason);
    let crate_reason = format!("{path}: {reason}");

    match crate_name {
        "yinhe-types" => {
            if rel.contains("note_bucket") || rel.contains("note_bitset") {
                add_behavior(planner, Behavior::NoteBucket, path, reason);
            } else if rel.contains("hidden_notes") {
                add_behavior(planner, Behavior::Selection, path, reason);
            } else if rel.contains("automation") {
                add_behavior(planner, Behavior::Automation, path, reason);
            } else if rel.contains("arrangement") || rel.contains("arr_row_layout") {
                add_behavior(planner, Behavior::Arrangement, path, reason);
            } else if rel.contains("piano_roll_view") || rel.contains("view_base") {
                add_behavior(planner, Behavior::PrRender, path, reason);
            } else {
                planner.add_hit(Behavior::GenericCrate.label(), path, reason);
                add_crate_groups(planner, crate_name, &crate_reason);
            }
        }
        "yinhe-core" => {
            if rel.contains("selection") {
                add_behavior(planner, Behavior::Selection, path, reason);
            } else if rel.contains("automation") {
                add_behavior(planner, Behavior::Automation, path, reason);
            } else {
                planner.add_hit(Behavior::GenericCrate.label(), path, reason);
                add_crate_groups(planner, crate_name, &crate_reason);
            }
        }
        "yinhe-editor-core" => {
            if rel.contains("history") || rel.contains("document/undo") || rel.contains("/undo") {
                add_behavior(planner, Behavior::EditHistory, path, reason);
            } else if rel.contains("selection_handle")
                || rel.contains("edit_state")
                || rel.contains("batch_ops")
            {
                add_behavior(planner, Behavior::Selection, path, reason);
            } else if rel.contains("document/note_edit") {
                add_behavior(planner, Behavior::EditHistory, path, reason);
            } else if rel.contains("clipboard") {
                add_behavior(planner, Behavior::EditHistory, path, reason);
                add_behavior(planner, Behavior::Selection, path, reason);
            } else if rel.contains("shortcuts") {
                add_behavior(planner, Behavior::MenuShortcut, path, reason);
                add_crate_groups(planner, crate_name, &crate_reason);
            } else if rel.contains("midi_import")
                || rel.contains("midi_7z")
                || rel.contains("project_data")
                || rel.contains("file_loading")
                || rel.contains("multi_project_midi")
            {
                add_behavior(planner, Behavior::SaveIo, path, reason);
            } else if rel.contains("audio_settings") {
                add_behavior(planner, Behavior::AudioSynth, path, reason);
            } else if rel.contains("automation_edit") {
                add_crate_groups(planner, crate_name, &crate_reason);
                add_behavior(planner, Behavior::Automation, path, reason);
            } else {
                planner.add_hit(Behavior::GenericCrate.label(), path, reason);
                add_crate_groups(planner, crate_name, &crate_reason);
            }
        }
        "yinhe-egui" => {
            // 异步完成既改变文档状态，又可能触发关闭与切页，保留桌面通用组。
            if matches!(
                rel,
                "src/app/poll_save.rs" | "src/app/poll_load.rs" | "src/app/poll.rs" | "src/app.rs"
            ) {
                add_behavior(planner, Behavior::SaveIo, path, reason);
            }
            if rel.contains("gpu_view")
                || rel.contains("render_context")
                || rel.contains("paint_budget")
                || rel.contains("immediate_overlay")
                || rel.contains("piano_view/gpu.rs")
                || rel.contains("piano_view/ghost_handoff")
                || rel.contains("piano_view/progressive")
                || rel.contains("piano_view/gpu_upload")
            {
                add_behavior(planner, Behavior::GpuShared, path, reason);
            } else if rel.contains("piano_view/automation_panel") {
                add_behavior(planner, Behavior::Automation, path, reason);
            } else if rel.contains("arrange") {
                add_behavior(planner, Behavior::Arrangement, path, reason);
            } else if rel.contains("piano_view/drag")
                || rel.contains("piano_view/interaction")
                || rel.contains("piano_view/pencil")
                || rel.contains("piano_view/marquee")
                || rel.contains("piano_view/overlay")
                || rel.contains("piano_view/keyboard")
            {
                add_behavior(planner, Behavior::EditInteraction, path, reason);
            } else if rel.starts_with("src/selection") {
                add_behavior(planner, Behavior::Selection, path, reason);
            } else if rel.contains("app/actions/history")
                || rel.contains("app/actions/note_edit")
                || rel.contains("app/clipboard_sync")
            {
                add_behavior(planner, Behavior::EditHistory, path, reason);
            } else if rel.contains("app/actions/clipboard") {
                add_behavior(planner, Behavior::EditHistory, path, reason);
                add_behavior(planner, Behavior::Selection, path, reason);
            } else if rel.contains("app/actions/selection") {
                add_behavior(planner, Behavior::Selection, path, reason);
            } else if rel.contains("app/actions/target") {
                add_behavior(planner, Behavior::Selection, path, reason);
                add_behavior(planner, Behavior::MenuShortcut, path, reason);
            } else if rel.contains("app/actions/save")
                || rel.contains("app/actions/file")
                || rel.contains("app/autosave")
                || rel.contains("file_loader")
                || rel.contains("app/midi_import")
                || rel.contains("app/midi7z")
            {
                add_behavior(planner, Behavior::SaveIo, path, reason);
            } else if rel.contains("app/actions/dispatch")
                || rel.contains("app/actions/timeline_menu")
                || rel.contains("chrome/")
                || rel.contains("shortcuts")
                || rel.contains("context_menu_target")
                || rel.contains("dialogs/settings/shortcuts")
                || rel.contains("platform/macos/accelerator")
                || rel.contains("piano_view/tool")
            {
                add_behavior(planner, Behavior::MenuShortcut, path, reason);
            } else if rel.contains("app/audio")
                || rel.contains("audio_settings")
                || rel.contains("app/soft_synth")
                || rel.contains("isolated_insert")
                || rel.starts_with("src/mix/")
            {
                add_behavior(planner, Behavior::AudioSynth, path, reason);
            } else if rel.starts_with("src/app/actions/") {
                add_behavior(planner, Behavior::EditInteraction, path, reason);
            } else if rel.contains("piano_view/") {
                add_behavior(planner, Behavior::PrRender, path, reason);
                add_behavior(planner, Behavior::EditInteraction, path, reason);
            } else {
                planner.add_hit(Behavior::GenericCrate.label(), path, reason);
                add_crate_groups(planner, crate_name, &crate_reason);
            }
        }
        "yinhe-wgpu" => {
            if rel.ends_with(".wgsl") {
                add_behavior(planner, Behavior::GpuShared, path, reason);
            } else if rel.contains("automation") {
                add_behavior(planner, Behavior::Automation, path, reason);
            } else if rel.contains("arrangement") {
                add_behavior(planner, Behavior::Arrangement, path, reason);
            } else if rel.contains("cull")
                || rel.contains("pianoroll")
                || rel.contains("render_pixel_tests")
                || rel.contains("shader_tests")
            {
                add_behavior(planner, Behavior::PrRender, path, reason);
            } else {
                // renderer/pipeline/render_thread/vertex/resource/note_cache 等公共 GPU。
                add_behavior(planner, Behavior::GpuShared, path, reason);
            }
        }
        "yinhe-audio" => {
            add_behavior(planner, Behavior::AudioSynth, path, reason);
            if rel.contains("export") {
                add_behavior(planner, Behavior::SaveIo, path, reason);
            }
        }
        "yinhe-synth" => {
            add_behavior(planner, Behavior::AudioSynth, path, reason);
        }
        "yinhe-midi" | "yinhe-midi-io" | "yinhe-yin" | "yinhe-flp" | "yinhe-archive" => {
            add_behavior(planner, Behavior::SaveIo, path, reason);
            if crate_group_ids(crate_name).is_empty()
                && let Some(spec) = crate_test_spec(crate_name)
            {
                planner.add_test(spec, &crate_reason);
            }
        }
        "yinhe-mobile-core" => {
            if rel.starts_with("src/edit/") || rel.contains("selection_materializer") {
                add_behavior(planner, Behavior::Selection, path, reason);
                add_behavior(planner, Behavior::Mobile, path, reason);
            } else if rel.contains("audio") {
                add_behavior(planner, Behavior::AudioSynth, path, reason);
                add_behavior(planner, Behavior::Mobile, path, reason);
            } else if rel.contains("autosave")
                || rel.contains("midi_import")
                || rel.contains("midi_export")
                || rel.contains("soundfont_archive")
                || rel.contains("library")
                || rel.contains("scene/recent")
                || rel.contains("scene/settings")
                || rel.contains("doc_job")
            {
                add_behavior(planner, Behavior::SaveIo, path, reason);
                add_behavior(planner, Behavior::Mobile, path, reason);
            } else {
                add_behavior(planner, Behavior::Mobile, path, reason);
            }
        }
        "yinhe-tests" => {
            let crate_reason = format!("{path}: {reason}");
            if rel.contains("document_edit") {
                add_group(planner, "document-edit", &crate_reason);
                planner.add_hit("yinhe-tests 编辑集成", path, reason);
            } else if rel.contains("yin_save_load_repro") {
                add_group(planner, "save-reopen", &crate_reason);
                add_group(planner, "real-midi-save", &crate_reason);
                planner.add_hit("yinhe-tests 保存重开集成", path, reason);
            } else if rel.contains("instance_building") || rel.contains("view_math") {
                add_group(planner, "tests-other", &crate_reason);
                planner.add_hit("yinhe-tests 视图/实例集成", path, reason);
            } else {
                for id in crate_group_ids(crate_name) {
                    add_group(planner, id, &crate_reason);
                }
                planner.add_hit("yinhe-tests 集成测试", path, reason);
            }
        }
        "yinhe-bench" => {
            planner.add_bench_quick(&crate_reason);
            planner.add_bench_edit(&crate_reason);
            planner.add_hit("基准设施", path, reason);
        }
        "xtask" => {
            add_behavior(planner, Behavior::GuardRules, path, reason);
        }
        "yinhe-cli" => {
            if rel.contains("flp")
                || rel.contains("midi")
                || rel.contains("session")
                || rel.contains("render")
                || rel.contains("source")
            {
                add_behavior(planner, Behavior::SaveIo, path, reason);
            }
            add_crate_groups(planner, crate_name, &crate_reason);
            planner.add_hit(Behavior::GenericCrate.label(), path, reason);
        }
        "yinhe-mixer" | "yinhe-dsp" | "yinhe-meter" | "yinhe-clap" | "yinhe-vst3" => {
            add_behavior(planner, Behavior::AudioSynth, path, reason);
            if let Some(spec) = crate_test_spec(crate_name) {
                planner.add_test(spec, &crate_reason);
            }
        }
        "yinhe-test-helpers" => {
            planner.add_hit(Behavior::GenericCrate.label(), path, reason);
        }
        "yinhe-flutter" => {
            add_crate_groups(planner, crate_name, &crate_reason);
            planner.add_hit(Behavior::GenericCrate.label(), path, reason);
        }
        _ => {
            planner.add_hit(Behavior::GenericCrate.label(), path, reason);
            add_crate_groups(planner, crate_name, &crate_reason);
        }
    }

    // 公共接口变化：把直接/传递下游 crate 的测试与编译覆盖加入计划。
    if !test_only && ws.is_public_module(crate_name, rel) {
        let downstream = ws.downstream(crate_name);
        if !downstream.is_empty() {
            let ds_reason = format!(
                "{path}: 公共接口模块变化（{} 个下游 crate）",
                downstream.len()
            );
            planner.add_hit("公共接口下游", path, &ds_reason);
            for ds in downstream {
                if ds == "xtask" || ds == "yinhe-test-helpers" {
                    if ds == "yinhe-test-helpers" {
                        planner.add_clippy(&ds, &ds_reason);
                    }
                    continue;
                }
                add_crate_groups(&mut *planner, &ds, &ds_reason);
                if ds == "yinhe-bench" {
                    planner.add_bench_quick(&ds_reason);
                }
                if crate_group_ids(&ds).is_empty() && crate_test_spec(&ds).is_none() {
                    // 没有测试的下游 crate 至少编译检查，避免接口破坏被漏掉。
                    planner.add_clippy(&ds, &ds_reason);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::ScopeMode;
    use crate::guard::scope::{Change, ChangeStatus, EMPTY_TREE, Origin, SnapshotInfo};
    use std::collections::BTreeSet;

    fn ws() -> WorkspaceModel {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        WorkspaceModel::load(root).expect("workspace")
    }

    fn scope_for(changes: Vec<Change>) -> Scope {
        Scope {
            mode: ScopeMode::Worktree,
            base_sha: None,
            head_sha: None,
            merge_base: None,
            base_endpoint: EMPTY_TREE.into(),
            head_endpoint: "工作树".into(),
            changes,
            snapshot: SnapshotInfo::default(),
            diff_check_args: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn modified(path: &str) -> Change {
        Change {
            path: path.into(),
            old_path: None,
            status: ChangeStatus::Modified,
            raw_status: "M".into(),
            origins: BTreeSet::from([Origin::Unstaged]),
        }
    }

    fn ids(plan: &Plan) -> Vec<&str> {
        plan.items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn pure_docs_only_run_doc_checks() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let plan = build_plan(root, &ws(), &scope_for(vec![modified("docs/README.md")]));
        assert_eq!(ids(&plan), vec!["docs-diff", "docs-links"]);
        assert!(
            plan.items
                .iter()
                .all(|i| i.command_preview().find("cargo").is_none())
        );
    }

    #[test]
    fn save_completion_covers_pending_close_and_reopen() {
        for rel in ["poll_save.rs", "actions/save.rs", "actions/file.rs"] {
            let path = format!("crates/yinhe-egui/src/app/{rel}");
            let plan = build_plan(
                &crate::cmd::workspace_root(),
                &ws(),
                &scope_for(vec![modified(&path)]),
            );
            assert!(ids(&plan).contains(&"save-reopen"), "{path}");
            assert!(
                plan.items.iter().any(|i| i.id == "egui-save"
                    && i.command_preview().contains("app::pending_action_tests::")),
                "{path}"
            );
        }
    }

    #[test]
    fn architecture_runs_for_boundaries_and_its_own_rules() {
        let root = crate::cmd::workspace_root();
        for path in [
            "crates/yinhe-core/Cargo.toml",
            "crates/yinhe-egui/src/ui_kit/layout.rs",
            "crates/yinhe-egui/src/arrange/scheduler.rs",
            "crates/yinhe-test-helpers/tests/architecture.rs",
            "xtask/src/guard/rules.rs",
        ] {
            let plan = build_plan(&root, &ws(), &scope_for(vec![modified(path)]));
            assert!(ids(&plan).contains(&"architecture"), "{path}");
        }
    }

    #[test]
    fn production_changes_cover_architecture_audit_redlines() {
        let root = crate::cmd::workspace_root();
        for path in [
            "crates/yinhe-audio/src/live_synth.rs",
            "crates/yinhe-editor-core/src/history.rs",
            "crates/yinhe-theme/src/color.rs",
            "crates/yinhe-egui/src/widgets/toast/state/render.rs",
        ] {
            let plan = build_plan(&root, &ws(), &scope_for(vec![modified(path)]));
            assert!(
                ids(&plan).contains(&"architecture-audit"),
                "{path} 缺少 architecture-audit: {:?}",
                ids(&plan)
            );
        }
    }

    #[test]
    fn selection_change_covers_history_gpu_audio_and_bench() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let plan = build_plan(
            root,
            &ws(),
            &scope_for(vec![modified("crates/yinhe-core/src/selection.rs")]),
        );
        let ids = ids(&plan);
        for required in [
            "core-selection",
            "editor-history",
            "egui-actions",
            "egui-progressive",
            "audio-correctness",
            "document-edit",
            "bench-edit",
            "bench-quick",
            "editor-lib",
        ] {
            assert!(ids.contains(&required), "缺少 {required}: {ids:?}");
        }
        assert!(plan.items.iter().all(|i| !i.reasons.is_empty()));
        assert!(plan.hits.iter().any(|h| h.behavior.contains("选区")));
    }

    #[test]
    fn edit_history_undo_module_selects_history_gpu_audio_and_bench() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let plan = build_plan(
            root,
            &ws(),
            &scope_for(vec![modified(
                "crates/yinhe-editor-core/src/document/undo.rs",
            )]),
        );
        let ids = ids(&plan);
        for required in [
            "editor-history",
            "editor-lib",
            "egui-actions",
            "egui-progressive",
            "audio-correctness",
            "document-edit",
            "bench-edit",
            "bench-quick",
        ] {
            assert!(ids.contains(&required), "缺少 {required}: {ids:?}");
        }
    }

    #[test]
    fn note_bucket_change_selects_bucket_and_undo_gpu_audio() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let plan = build_plan(
            root,
            &ws(),
            &scope_for(vec![modified("crates/yinhe-types/src/note_bucket.rs")]),
        );
        let ids = ids(&plan);
        for required in [
            "types-note-bucket",
            "editor-history",
            "egui-progressive",
            "audio-correctness",
            "bench-edit",
        ] {
            assert!(ids.contains(&required), "缺少 {required}: {ids:?}");
        }
    }

    #[test]
    fn shared_gpu_change_covers_pr_ar_and_am() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let plan = build_plan(
            root,
            &ws(),
            &scope_for(vec![modified("crates/yinhe-egui/src/render_context.rs")]),
        );
        let ids = ids(&plan);
        for required in [
            "egui-progressive",
            "egui-arrange",
            "egui-automation",
            "wgpu-pr",
            "wgpu-arr",
            "wgpu-am",
            "wgpu-shader",
        ] {
            assert!(ids.contains(&required), "缺少 {required}: {ids:?}");
        }
    }

    #[test]
    fn public_gpu_layer_changes_select_own_tests_and_wgpu_downstream() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for path in [
            "crates/yinhe-egui/src/gpu_view.rs",
            "crates/yinhe-egui/src/render_context.rs",
            "crates/yinhe-egui/src/paint_budget.rs",
            "crates/yinhe-egui/src/immediate_overlay.rs",
        ] {
            let plan = build_plan(root, &ws(), &scope_for(vec![modified(path)]));
            let ids = ids(&plan);
            for required in [
                "egui-gpu-view",
                "egui-render-context",
                "egui-paint-budget",
                "egui-progressive",
                "egui-arrange",
                "egui-automation",
                "wgpu-pr",
                "wgpu-arr",
                "wgpu-am",
                "wgpu-shader",
                "bench-quick",
            ] {
                assert!(
                    ids.contains(&required),
                    "{path} 计划缺少 {required}: {ids:?}"
                );
            }
            assert!(
                plan.hits
                    .iter()
                    .any(|h| h.behavior.contains("公共 GPU") && h.paths.contains(&path.to_string())),
                "{path} 应命中公共 GPU 行为: {:?}",
                plan.hits
            );
        }
    }

    #[test]
    fn public_core_lib_change_selects_downstream_crates() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let plan = build_plan(
            root,
            &ws(),
            &scope_for(vec![modified("crates/yinhe-core/src/lib.rs")]),
        );
        let ids = ids(&plan);
        for required in [
            "editor-history",
            "egui-actions",
            "wgpu-shader",
            "audio-correctness",
        ] {
            assert!(
                ids.contains(&required),
                "公共接口下游缺少 {required}: {ids:?}"
            );
        }
    }

    #[test]
    fn unknown_production_path_warns_and_expands() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let plan = build_plan(root, &ws(), &scope_for(vec![modified("scripts/新脚本.rs")]));
        assert!(
            plan.unknown_paths
                .contains(&"scripts/新脚本.rs".to_string())
        );
        assert!(plan.warnings.iter().any(|w| w.contains("未知生产路径")));
        let ids = ids(&plan);
        assert!(ids.contains(&"layers"));
        assert!(ids.contains(&"bench-quick"));
        assert!(ids.contains(&"document-edit"));
    }

    #[test]
    fn workflow_change_runs_guard_self_test() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let plan = build_plan(
            root,
            &ws(),
            &scope_for(vec![modified(".github/workflows/editor-check.yml")]),
        );
        let ids = ids(&plan);
        assert!(ids.contains(&"guard-self-test"));
        assert!(!ids.contains(&"bench-quick"));
    }

    #[test]
    fn rename_considers_old_and_new_paths_and_delete_uses_original() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let rename = Change {
            path: "docs/README.md".into(),
            old_path: Some("crates/yinhe-core/src/selection.rs".into()),
            status: ChangeStatus::Renamed,
            raw_status: "R100".into(),
            origins: BTreeSet::from([Origin::Staged]),
        };
        let plan = build_plan(root, &ws(), &scope_for(vec![rename]));
        let rename_ids = ids(&plan);
        assert!(rename_ids.contains(&"core-selection"), "{rename_ids:?}");
        assert!(rename_ids.contains(&"docs-links"), "{rename_ids:?}");

        let deleted = Change {
            path: "crates/yinhe-core/src/selection.rs".into(),
            old_path: None,
            status: ChangeStatus::Deleted,
            raw_status: "D".into(),
            origins: BTreeSet::from([Origin::Staged]),
        };
        let plan = build_plan(root, &ws(), &scope_for(vec![deleted]));
        assert!(ids(&plan).contains(&"core-selection"));
    }
}
