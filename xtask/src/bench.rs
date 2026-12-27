//! 统一导出/加载性能基准入口：`cargo xtask bench <name> [args..]`。
//!
//! 直接以 release 运行 `yinhe-bench`，每个场景独立进程，输出单行 JSON 指标。

use std::process::ExitCode;

use crate::cmd::{cargo, status};

const NAMES: &[(&str, &str)] = &[
    ("midi-load", "解析 MIDI 模型（--input <path>）"),
    (
        "midi-export",
        "MIDI 导出（--notes N / --tracks T / --dedup / --input）",
    ),
    ("midi-merge", "多工程合并导出（--projects P / --notes N）"),
    (
        "archive-export",
        "MIDI 压缩包导出（--format 7z|zip / --notes N）",
    ),
    (
        "flp-export",
        "FLP / FLP ZIP 导出（--format flp|zip / --notes N）",
    ),
    ("project-save", "原生 .yin 保存（--notes N）"),
    (
        "audio-load",
        "音频引擎 + 模型/音色库就绪（--input/--notes / --sf path）",
    ),
    (
        "audio-render",
        "WAV 离线渲染（--notes N / --seconds S / --sf path）",
    ),
    (
        "edit",
        "基础编辑 / Undo / Redo 核心基准（--notes N --rounds N）",
    ),
    (
        "audio-correctness",
        "音频正确性回归（自主构造音色/事件；运行 yinhe-audio 回归测试）",
    ),
    ("quick", "快速核心性能回归（合成工程，写入历史 JSON）"),
    ("baseline", "运行 quick 并显式写入 perf/baseline.json"),
    (
        "compare",
        "与基线或历史版本对比（--base <commit|json|baseline>）",
    ),
    ("report", "生成本地性能趋势 HTML 报告"),
];

pub fn run(args: &[String]) -> ExitCode {
    let Some(name) = args.first() else {
        print_usage();
        return ExitCode::from(2);
    };
    if matches!(name.as_str(), "help" | "-h" | "--help") {
        print_usage();
        return ExitCode::SUCCESS;
    }
    if !NAMES.iter().any(|(n, _)| n == name) {
        eprintln!("未知基准: {name}\n");
        print_usage();
        return ExitCode::from(2);
    }
    // 音频正确性回归是测试套件而非性能基准：直接跑 release 测试，不经过
    // yinhe-bench（该进程只服务单场景计时 JSON）。
    if name == "audio-correctness" {
        let mut cmd = cargo();
        cmd.args([
            "test",
            "--release",
            "-p",
            "yinhe-audio",
            "--lib",
            "audio_correctness",
            "--",
            "--nocapture",
        ]);
        return match status(&mut cmd) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => code,
        };
    }
    let mut cmd = cargo();
    cmd.args(["run", "--release", "-p", "yinhe-bench", "--"]);
    cmd.args(args);
    match status(&mut cmd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

fn print_usage() {
    println!("cargo xtask bench <name> [args..]\n\n可用基准:");
    for (name, desc) in NAMES {
        println!("  {name:<15} {desc}");
    }
    println!(
        "\n通用参数: --notes N --tracks T --input <midi>；各命令省略 --notes 时有独立默认值。\n\
         quick/baseline/compare 使用固定合成工程与阶段级计时，结果默认记录到 target/perf/history.jsonl；\n\
         基线文件为 perf/baseline.json，仅通过 `cargo xtask bench baseline` 显式更新。"
    );
}
