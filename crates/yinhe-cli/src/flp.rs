//! 导出 FL Studio 12.3+ 工程（.flp，或 .zip 压缩工程）。

use std::path::Path;

use serde_json::{Value, json};

use crate::args::{OptionDef, ParsedArgs};
use crate::error::{CliError, CliResult};
use crate::source::LoadedProject;

pub fn run_export_flp(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("output", &["-o"]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(json!({
            "usage": "yinhe-cli export-flp <song.yin|song.mid> -o <out.flp|out.zip>"
        }));
    }
    args.expect_positional_count(1)?;
    let input = Path::new(args.require_positional(0, "input")?);
    let output_str = args
        .get("output")
        .ok_or_else(|| CliError::argument("export-flp 需要 -o <out.flp|out.zip>"))?;
    let output = Path::new(output_str);
    crate::util::ensure_new_output(output, Some(input))?;
    if !input.exists() {
        return Err(CliError::read(format!(
            "输入文件不存在: {}",
            input.display()
        )));
    }
    let loaded = LoadedProject::load(input, yinhe_midi::MidiImportEncoding::Utf8)?;
    let zip = output
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    let start = std::time::Instant::now();
    let result = if zip {
        yinhe_flp::write_zip_to_file(&loaded.model, output)
    } else {
        yinhe_flp::write_to_file(&loaded.model, output)
    };
    let stats = result.map_err(|err| CliError::read(format!("导出 FLP 失败: {err}")))?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let output_bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    Ok(json!({
        "input": {
            "path": input.display().to_string(),
            "format": loaded.format.as_str(),
            "bytes": loaded.bytes_len,
        },
        "output": {
            "path": output.display().to_string(),
            "format": if zip { "flp_zip" } else { "flp" },
            "bytes": output_bytes,
            "elapsed_ms": elapsed_ms,
        },
        "options": {
            "min_version": "12.3",
            "pattern_layout": "per_track",
            "channel_rack": "global_channel_midi_out",
            "playlist_tracks": 199,
            "compression": if zip { "zip_deflate" } else { "none" },
        },
        "stats": {
            "notes": stats.notes,
            "patterns": stats.patterns,
            "channels": stats.channels,
            "playlist_tracks": stats.playlist_tracks,
            "bytes": stats.bytes,
        },
        "excluded": [
            "速度/拍号自动化",
            "CC / Pitch Bend / RPN / NRPN / Program Change",
            "混音台与插件状态",
            "音频轨与内嵌素材",
            "FL 钢琴卷帘音域外的音高仍按原始 u16 写入，需目标版本实测"
        ],
    }))
}
