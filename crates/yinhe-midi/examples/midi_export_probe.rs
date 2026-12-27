// 诊断：解析 .mid → 导出 .mid，分别报告解析与导出耗时（导出计时不含解析）。
// 统计口径使用 YinModel::view_note_count（兼容按音高桶存储与区域生成音符）。
use yinhe_midi::MidiExportOptions;

fn main() {
    for path in std::env::args().skip(1) {
        let parse_start = std::time::Instant::now();
        let m = match yinhe_midi::parse_path(&path) {
            Ok(m) => m,
            Err(e) => {
                println!("{path} -> ERR {e}");
                continue;
            }
        };
        let parse_ms = parse_start.elapsed().as_secs_f64() * 1000.0;
        let notes = m.view_note_count();
        let out = std::env::temp_dir().join(format!("yinhe_probe_out_{}.mid", std::process::id()));
        let opts = MidiExportOptions::default();
        let export_start = std::time::Instant::now();
        match yinhe_midi::write_to_file(&m, &out, &opts) {
            Ok(()) => {
                let export_ms = export_start.elapsed().as_secs_f64() * 1000.0;
                let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                println!(
                    "{:54} notes={:>9} 解析={:7.2}ms 导出={:7.2}ms 输出={:7.2}MB",
                    path.rsplit('/').next().unwrap_or(&path),
                    notes,
                    parse_ms,
                    export_ms,
                    size as f64 / 1e6
                );
                let _ = std::fs::remove_file(&out);
            }
            Err(e) => println!("{path} -> write ERR {e}"),
        }
    }
}
