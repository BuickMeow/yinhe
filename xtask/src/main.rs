//! yinhe 的 xtask：把跨平台打包、验证等重复流程收编为可复用命令。
//!
//! 用法：
//!   cargo xtask bundle-macos              # 打包 macOS .app + .dmg
//!   cargo xtask verify [crate..]          # fmt --check + clippy + test + release
//!   cargo xtask layers                    # crate 分层与 egui 泄漏审计
//!
//! 依赖仅限标准库：xtask 自身编译要快，不应拉入任何第三方 crate。
//!
//! Windows/Linux 的打包各只有一行原生命令（Compress-Archive / tar），
//! 逻辑简单、又无法在 macOS 本地验证，故保留在 CI 的 YAML 里，不进 xtask。

mod android;
mod bench;
mod bundle_macos;
mod cmd;
mod emulator;
mod guard;
mod ios;
mod layers;
mod ohos;
mod quality;
mod tracy;
mod verify;
mod version;
mod workspace;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str);

    match cmd {
        Some("android") => android::run(&args[1..]),
        Some("bench") => bench::run(&args[1..]),
        Some("app") => bundle_macos::run_app(&args[1..]),
        Some("bundle-macos") => bundle_macos::run(),
        Some("tracy") => tracy::run(&args[1..]),
        Some("emulator") => emulator::run(&args[1..]),
        Some("ios") => ios::run(&args[1..]),
        Some("guard") => guard::run(&args[1..]),
        Some("quality") => quality::run(&args[1..]),
        Some("layers") => layers::run(&args[1..]),
        Some("ohos") => ohos::run(&args[1..]),
        Some("verify") => verify::run(&args[1..]),
        Some("help") | Some("-h") | Some("--help") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("未知命令: {other}\n");
            print_help();
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "yinhe xtask\n\n\
         用法:\n  \
         cargo xtask app               构建本地测试用 macOS .app（不签名/不打 dmg）\n  \
         cargo xtask tracy             一条命令启动 Tracy 采集并导出 CSV（--seconds/--out/--keep-app）\n  \
         cargo xtask bundle-macos       打包 macOS .app 并生成 .dmg\n  \
         cargo xtask verify [crate..]   fmt --check + clippy + test + release\n  \
         cargo xtask quality --audit [--base <提交> [--remove-edge 包::来源::目标]]  检查 Rust 对象职责与模块依赖\n  \
         cargo xtask quality --base <提交>  对照基点和 HEAD 的源码规模与实现分布\n  \
         cargo xtask guard [选项]       自动选择并运行受影响回归检查（--plan/--staged/--base）\n  \
         cargo xtask guard hooks ...    可选安装/卸载 pre-commit 与 pre-push（仓库级）\n  \
         cargo xtask bench <name>       release 导出/加载性能基准（--help 看列表）\n  \
         cargo xtask android [选项]      构建 Android APK（--debug/--install）\n  \
         cargo xtask emulator [选项]     启动/连接 Android 模拟器（--help 看选项）\n  \
         cargo xtask ios [选项]          构建 iOS App（--release/--device/--install）\n  \
         cargo xtask ohos [选项]         构建鸿蒙 HAP（--release）\n\n\
         未指定 crate 时 verify 默认检查 default-members（crates/yinhe-egui）。"
    );
}
