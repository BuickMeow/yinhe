//! E 工单：为模型输出可定位的离屏 PNG（横向钢琴卷帘、全曲对数密度图、CC、弯音）。

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, Rgba, RgbaImage};
use serde_json::{Value, json};

use crate::args::{OptionDef, ParsedArgs, parse_f64_arg, parse_u32_arg, parse_u64_str};
use crate::error::{CliError, CliResult};
use crate::selection::{
    EventKind, QueryFilter, lane_event_kind, note_matches_clip, resolve_track_mask,
};
use crate::source::LoadedProject;
use crate::util;

const BACKGROUND: [u8; 3] = [16, 16, 20];
const PALETTE: [[u8; 3]; 8] = [
    [59, 130, 246],
    [37, 99, 235],
    [34, 197, 94],
    [22, 163, 74],
    [234, 179, 8],
    [249, 115, 22],
    [239, 68, 68],
    [244, 63, 94],
];

fn palette_hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn fill_rect(img: &mut RgbaImage, x0: i64, y0: i64, x1: i64, y1: i64, color: [u8; 3]) {
    let w = i64::from(img.width());
    let h = i64::from(img.height());
    let xa = x0.max(0).min(w);
    let xb = x1.max(0).min(w);
    let ya = y0.max(0).min(h);
    let yb = y1.max(0).min(h);
    if xa >= xb || ya >= yb {
        return;
    }
    let px = Rgba([color[0], color[1], color[2], 255]);
    for y in ya..yb {
        for x in xa..xb {
            img.put_pixel(x as u32, y as u32, px);
        }
    }
}

fn analyze_png(img: &RgbaImage) -> CliResult<Vec<u8>> {
    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Default, FilterType::Adaptive);
    encoder
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(|e| CliError::render(format!("PNG 编码失败: {e}")))?;
    Ok(out)
}

fn key_center_y(key: u8, height: u32) -> i64 {
    if height <= 1 {
        return 0;
    }
    (((127.0 - f64::from(key)) / 127.0) * f64::from(height - 1)).round() as i64
}

fn tick_to_x(tick: u32, from: u32, to: u32, width: u32) -> i64 {
    let span = f64::from(to.saturating_sub(from)).max(1.0);
    let rel = f64::from(tick.saturating_sub(from)) / span * f64::from(width);
    rel.floor() as i64
}

fn density_color(intensity: f64) -> [u8; 3] {
    let t = intensity.clamp(0.0, 1.0);
    // 五段固定色标：蓝 → 青 → 绿 → 黄 → 红
    const STOPS: [[f64; 3]; 5] = [
        [16.0, 24.0, 48.0],
        [14.0, 116.0, 144.0],
        [34.0, 197.0, 94.0],
        [234.0, 179.0, 8.0],
        [239.0, 68.0, 68.0],
    ];
    let pos = t * 4.0;
    let i = pos.floor().min(3.0) as usize;
    let f = pos - i as f64;
    let a = STOPS[i];
    let b = STOPS[i + 1];
    [
        (a[0] + (b[0] - a[0]) * f).round() as u8,
        (a[1] + (b[1] - a[1]) * f).round() as u8,
        (a[2] + (b[2] - a[2]) * f).round() as u8,
    ]
}

struct SnapOpts {
    view: String,
    from: Option<u32>,
    to: Option<u32>,
    width: u32,
    height: u32,
    output: String,
    data_out: Option<String>,
    density_max: f64,
    controller: Option<u8>,
    filter: QueryFilter,
    encoding: yinhe_midi::MidiImportEncoding,
}

pub fn run_snapshot(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("view", &[]),
        OptionDef::value("from", &[]),
        OptionDef::value("to", &[]),
        OptionDef::value("width", &[]),
        OptionDef::value("height", &[]),
        OptionDef::value("output", &["-o"]),
        OptionDef::value("data-out", &[]),
        OptionDef::value("density-max", &[]),
        OptionDef::value("controller", &[]),
        OptionDef::value("track", &["-t"]),
        OptionDef::value("port", &[]),
        OptionDef::value("channel", &[]),
        OptionDef::value("key-min", &[]),
        OptionDef::value("key-max", &[]),
        OptionDef::value("velocity-min", &[]),
        OptionDef::value("velocity-max", &[]),
        OptionDef::value("cc", &[]),
        OptionDef::flag("playable-only", &[]),
        OptionDef::value("encoding", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(
            json!({ "usage": "yinhe-cli snapshot <song.yin|song.mid> --view roll|density|cc|pitch_bend --from TICK --to TICK --width 1600 --height 800 -o out.png [--density-max 64] [--controller N] [--track UUID] [--port N] [--channel N] [--key-min 0] [--key-max 127] [--velocity-min 0] [--velocity-max 127] [--data-out bins.json]" }),
        );
    }
    args.expect_positional_count(1)?;
    let input = std::path::Path::new(args.require_positional(0, "input")?);
    let output = args
        .get("output")
        .ok_or_else(|| CliError::argument("snapshot 需要 -o <out.png>"))?;
    let view = args.get("view").unwrap_or("roll").to_ascii_lowercase();
    let view = match view.as_str() {
        "roll" | "pianoroll" | "piano_roll" => "roll".to_string(),
        "density" | "density_map" => "density".to_string(),
        "cc" | "cc_curve" => "cc".to_string(),
        "pitch_bend" | "pitchbend" | "pb" | "bend" => "pitch_bend".to_string(),
        "waterfall" | "vertical" => {
            return Err(CliError::argument(
                "--view waterfall 尚未实现；已支持 roll、density、cc、pitch_bend",
            ));
        }
        other => {
            return Err(CliError::argument(format!(
                "未知 view: {other}（可用: roll, density, cc, pitch_bend）"
            )));
        }
    };
    let width = match args.get("width") {
        Some(v) => parse_u32_arg("width", v)?,
        None => 1600,
    };
    let height = match args.get("height") {
        Some(v) => parse_u32_arg("height", v)?,
        None => 800,
    };
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err(CliError::argument("--width/--height 必须在 1..=8192"));
    }
    let density_max = match args.get("density-max") {
        Some(v) => {
            let d = parse_f64_arg("density-max", v)?;
            if !d.is_finite() || d <= 1.0 {
                return Err(CliError::argument("--density-max 必须大于 1"));
            }
            d
        }
        None => 64.0,
    };
    let controller = match args.get("controller") {
        Some(v) => {
            let n = parse_u64_str("controller", v)?;
            let c = u8::try_from(n).map_err(|_| CliError::argument("--controller 超出 0..127"))?;
            if c > 127 {
                return Err(CliError::argument("--controller 超出 0..127"));
            }
            Some(c)
        }
        None => None,
    };
    let encoding = match args.get("encoding") {
        Some(v) => util::parse_encoding(v)?,
        None => yinhe_midi::MidiImportEncoding::Utf8,
    };
    let mut filter = QueryFilter {
        tracks: args.all("track"),
        ..Default::default()
    };
    for v in args.all("port") {
        let n = parse_u64_str("port", &v)?;
        filter
            .ports
            .push(u8::try_from(n).map_err(|_| CliError::argument("--port 超出范围"))?);
    }
    for v in args.all("channel") {
        let n = parse_u64_str("channel", &v)?;
        filter
            .channels
            .push(u8::try_from(n).map_err(|_| CliError::argument("--channel 超出范围"))?);
    }
    if let Some(v) = args.get("key-min") {
        let n = parse_u64_str("key-min", v)?;
        filter.key_min =
            u8::try_from(n).map_err(|_| CliError::argument("--key-min 超出 0..127"))?;
    }
    if let Some(v) = args.get("key-max") {
        let n = parse_u64_str("key-max", v)?;
        filter.key_max =
            u8::try_from(n).map_err(|_| CliError::argument("--key-max 超出 0..127"))?;
    }
    if let Some(v) = args.get("velocity-min") {
        let n = parse_u64_str("velocity-min", v)?;
        filter.velocity_min =
            u8::try_from(n).map_err(|_| CliError::argument("--velocity-min 超出 0..127"))?;
    }
    if let Some(v) = args.get("velocity-max") {
        let n = parse_u64_str("velocity-max", v)?;
        filter.velocity_max =
            u8::try_from(n).map_err(|_| CliError::argument("--velocity-max 超出 0..127"))?;
    }
    let mut ccs: Vec<u8> = Vec::new();
    for v in args.all("cc") {
        for part in v.split(',') {
            if part.trim().is_empty() {
                continue;
            }
            let n: u64 = part
                .trim()
                .parse()
                .map_err(|_| CliError::argument(format!("无效 CC 编号: {part}")))?;
            let c = u8::try_from(n).map_err(|_| CliError::argument("CC 编号超出 0..127"))?;
            if c > 127 {
                return Err(CliError::argument("CC 编号超出 0..127"));
            }
            ccs.push(c);
        }
    }
    if view == "cc" {
        let c = controller.or_else(|| ccs.first().copied()).ok_or_else(|| {
            CliError::argument("--view cc 需要 --controller N 或 --cc N 指定 CC 编号")
        })?;
        ccs = vec![c];
    }
    if !ccs.is_empty() {
        filter.cc = Some(ccs);
    }
    filter.playable_only = args.flag("playable-only");
    if let Some(v) = args.get("from") {
        filter.from = parse_u32_arg("from", v)?;
    }
    if let Some(v) = args.get("to") {
        filter.to = parse_u32_arg("to", v)?;
    }
    let output_str = output.to_string();
    let data_out = args.get("data-out").map(str::to_string);
    let opts = SnapOpts {
        view,
        from: args
            .get("from")
            .map(|v| parse_u32_arg("from", v))
            .transpose()?,
        to: args.get("to").map(|v| parse_u32_arg("to", v)).transpose()?,
        width,
        height,
        output: output_str,
        data_out,
        density_max,
        controller,
        filter,
        encoding,
    };
    run_snapshot_impl(input, &opts)
}

fn run_snapshot_impl(input: &std::path::Path, opts: &SnapOpts) -> CliResult<Value> {
    let out_path = std::path::Path::new(&opts.output);
    util::ensure_new_output(out_path, Some(input))?;
    if let Some(data_out) = &opts.data_out {
        let p = std::path::Path::new(data_out);
        util::ensure_new_output(p, Some(input))?;
    }
    let loaded = LoadedProject::load(input, opts.encoding)?;
    let model = &loaded.model;
    let end_tick = util::content_end_tick(model);
    let from = opts.from.unwrap_or(0);
    let to = opts.to.unwrap_or(end_tick.max(1));
    if from >= to {
        return Err(CliError::argument_with(
            format!("无效快照视口: from={from} 必须小于 to={to}"),
            json!({ "kind": "invalid_range", "from": from, "to": to }),
        ));
    }
    let mut filter = opts.filter.clone();
    filter.from = from;
    filter.to = to;
    filter.validate()?;
    let track_mask = resolve_track_mask(model, &filter)?;
    let mut img = RgbaImage::from_pixel(
        opts.width,
        opts.height,
        Rgba([BACKGROUND[0], BACKGROUND[1], BACKGROUND[2], 255]),
    );

    let mut data_doc = json!({
        "protocol": crate::PROTOCOL,
        "view": opts.view,
        "width": opts.width,
        "height": opts.height,
    });

    let mut notes_drawn = 0u64;
    let mut notes_considered = 0u64;
    let mut clipped_left = 0u64;
    let mut clipped_right = 0u64;
    let mut max_bin_count = 0u64;
    let mut nonzero_bins = 0usize;

    if opts.view == "roll" {
        let thickness = (f64::from(opts.height) / 128.0).max(1.0);
        let half = (thickness / 2.0).max(0.5);
        if filter.includes_kind(EventKind::Note) {
            for key in filter.key_min..=filter.key_max {
                let bucket = &model.notes[key as usize];
                for n in bucket.range_including_long(from, to) {
                    if !(n.start_tick < to && (n.end_tick > from || n.start_tick >= from)) {
                        continue;
                    }
                    let track_idx = n.track as usize;
                    if track_idx >= model.tracks.len()
                        || !track_mask.get(track_idx).copied().unwrap_or(false)
                    {
                        continue;
                    }
                    if n.velocity < filter.velocity_min || n.velocity > filter.velocity_max {
                        continue;
                    }
                    if !note_matches_clip(&model.tracks[track_idx], filter.clip_id, n.start_tick) {
                        continue;
                    }
                    notes_considered += 1;
                    if n.start_tick < from {
                        clipped_left += 1;
                    }
                    if n.end_tick > to {
                        clipped_right += 1;
                    }
                    let x0 = if n.start_tick < from {
                        0
                    } else {
                        tick_to_x(n.start_tick, from, to, opts.width)
                    };
                    let x1 = if n.end_tick >= to {
                        i64::from(opts.width)
                    } else {
                        tick_to_x(n.end_tick, from, to, opts.width)
                    };
                    let x1 = x1.max(x0 + 1);
                    let yc = key_center_y(key, opts.height);
                    let y0 = (yc as f64 - half).round() as i64;
                    let y1 = ((yc as f64 + half).round() as i64).max(y0 + 1);
                    let bucket_idx = ((u32::from(n.velocity) * 8) / 128).min(7) as usize;
                    let color = PALETTE[bucket_idx];
                    fill_rect(&mut img, x0, y0, x1, y1, color);
                    notes_drawn += 1;
                }
            }
        }
        data_doc["notes_drawn"] = json!(notes_drawn);
    } else if opts.view == "density" {
        let mut counts = vec![0u64; (opts.width as usize) * (opts.height as usize)];
        if filter.includes_kind(EventKind::Note) {
            for key in filter.key_min..=filter.key_max {
                let bucket = &model.notes[key as usize];
                for n in bucket.range(from, to) {
                    let track_idx = n.track as usize;
                    if track_idx >= model.tracks.len()
                        || !track_mask.get(track_idx).copied().unwrap_or(false)
                    {
                        continue;
                    }
                    if n.velocity < filter.velocity_min || n.velocity > filter.velocity_max {
                        continue;
                    }
                    if !note_matches_clip(&model.tracks[track_idx], filter.clip_id, n.start_tick) {
                        continue;
                    }
                    notes_considered += 1;
                    let x = (((n.start_tick - from) as f64 / f64::from(to - from))
                        * f64::from(opts.width))
                    .floor()
                    .clamp(0.0, f64::from(opts.width - 1)) as usize;
                    let y0 = (usize::from(127 - key) * opts.height as usize) / 128;
                    let y1 = ((usize::from(128 - key) * opts.height as usize) / 128)
                        .max(y0 + 1)
                        .min(opts.height as usize);
                    for y in y0..y1 {
                        let idx = y * opts.width as usize + x;
                        counts[idx] += 1;
                        max_bin_count = max_bin_count.max(counts[idx]);
                    }
                }
            }
        }
        let ln_max = (1.0 + opts.density_max).ln();
        let mut nonzero_list = Vec::new();
        for y in 0..opts.height as usize {
            for x in 0..opts.width as usize {
                let c = counts[y * opts.width as usize + x];
                if c == 0 {
                    continue;
                }
                nonzero_bins += 1;
                let intensity = ((1.0 + c as f64).ln() / ln_max).clamp(0.0, 1.0);
                let color = density_color(intensity);
                img.put_pixel(
                    x as u32,
                    y as u32,
                    Rgba([color[0], color[1], color[2], 255]),
                );
                if opts.data_out.is_some() {
                    let tick_from =
                        from + ((x as f64 * f64::from(to - from)) / f64::from(opts.width)) as u32;
                    nonzero_list.push(json!({
                        "x": x, "y": y,
                        "key": 127usize.saturating_sub((y * 128) / opts.height as usize) as u8,
                        "tick_from": tick_from,
                        "tick_to": tick_from.saturating_add(((to - from) as f64 / f64::from(opts.width)).ceil() as u32),
                        "count": c,
                        "intensity": intensity,
                        "color": palette_hex(color),
                    }));
                }
            }
        }
        data_doc["nonzero_bins"] = json!(nonzero_list);
        data_doc["density_scale"] = json!({
            "type": "log1p_fixed_max",
            "max_count": opts.density_max,
            "formula": "intensity = clamp(ln(1+count) / ln(1+density_max), 0, 1)",
            "stops": [
                {"intensity": 0.0, "color": palette_hex(density_color(0.0))},
                {"intensity": 0.25, "color": palette_hex(density_color(0.25))},
                {"intensity": 0.5, "color": palette_hex(density_color(0.5))},
                {"intensity": 0.75, "color": palette_hex(density_color(0.75))},
                {"intensity": 1.0, "color": palette_hex(density_color(1.0))},
            ],
        });
    } else if opts.view == "cc" || opts.view == "pitch_bend" {
        let controller = opts
            .controller
            .or_else(|| filter.cc.as_ref().and_then(|v| v.first().copied()));
        let target_kind = if opts.view == "cc" {
            EventKind::Cc
        } else {
            EventKind::PitchBend
        };
        let mut points: Vec<(u32, f32, u8)> = Vec::new(); // tick, normalized, color index
        for (track_idx, track) in model.tracks.iter().enumerate() {
            if !track_mask.get(track_idx).copied().unwrap_or(false) {
                continue;
            }
            for lane in &track.automation_lanes {
                let Some((kind, cc)) = lane_event_kind(lane) else {
                    continue;
                };
                if kind != target_kind {
                    continue;
                }
                if opts.view == "cc" && cc != controller {
                    continue;
                }
                if opts.view == "cc"
                    && let Some(c) = cc
                    && filter.cc.as_ref().is_some_and(|list| !list.contains(&c))
                {
                    continue;
                }
                for ev in lane.events_in_range(from, to) {
                    let color_idx = (track_idx % PALETTE.len()) as u8;
                    let val = if opts.view == "pitch_bend" {
                        util::raw_pb_value(ev.value) as f32 / 16383.0
                    } else {
                        util::raw_cc_value(ev.value) as f32 / 127.0
                    };
                    points.push((ev.tick, val, color_idx));
                }
            }
        }
        points.sort_by_key(|p| (p.0, p.2));
        // 绘制阶梯/折线
        for pair in points.windows(2) {
            let (x0, y0) = (
                tick_to_x(pair[0].0, from, to, opts.width),
                ((1.0 - f64::from(pair[0].1)) * f64::from(opts.height - 1)).round() as i64,
            );
            let (x1, y1) = (
                tick_to_x(pair[1].0, from, to, opts.width),
                ((1.0 - f64::from(pair[1].1)) * f64::from(opts.height - 1)).round() as i64,
            );
            let color = PALETTE[pair[1].2 as usize % PALETTE.len()];
            // 水平阶梯到下一个 tick，再竖直到新值
            fill_rect(&mut img, x0, y0, x1.max(x0 + 1), y0 + 1, color);
            fill_rect(&mut img, x1, y0.min(y1), x1 + 1, y0.max(y1) + 1, color);
        }
        notes_considered = points.len() as u64;
        data_doc["points"] = json!(
            points
                .iter()
                .map(|(t, v, _)| json!({"tick": t, "value_normalized": v}))
                .collect::<Vec<_>>()
        );
    }

    let png = analyze_png(&img)?;
    util::write_bytes_atomic(out_path, &png)?;
    if let Some(data_out) = &opts.data_out {
        let bytes = serde_json::to_vec_pretty(&data_doc)
            .map_err(|e| CliError::render(format!("序列化分箱数据失败: {e}")))?;
        util::write_bytes_atomic(std::path::Path::new(data_out), &bytes)?;
    }
    let span = f64::from(to - from);
    let pixels_per_tick = f64::from(opts.width) / span;
    let palette_json: Vec<Value> = PALETTE
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let lo = (i as u32 * 128) / 8;
            let hi = ((i as u32 + 1) * 128) / 8 - 1;
            json!({
                "velocity_min": lo,
                "velocity_max": hi,
                "color": palette_hex(*c),
            })
        })
        .collect();
    let mut mapping_obj = serde_json::Map::new();
    mapping_obj.insert(
        "tick_to_x".into(),
        json!("(tick - from_tick) * width / (to_tick - from_tick)"),
    );
    mapping_obj.insert(
        "x_to_tick".into(),
        json!("from_tick + x * (to_tick - from_tick) / width"),
    );
    if opts.view == "density" {
        mapping_obj.insert("y_axis".into(), json!("key_127_top_key_0_bottom"));
        mapping_obj.insert(
            "key_to_row_range".into(),
            json!("[floor((127 - key) * height / 128), max(floor((128 - key) * height / 128), y0 + 1))"),
        );
        mapping_obj.insert(
            "row_to_key".into(),
            json!("127 - min(floor(row * 128 / height), 127)"),
        );
    } else {
        mapping_obj.insert("y_axis".into(), json!("key_127_top_key_0_bottom"));
        mapping_obj.insert(
            "key_to_y".into(),
            json!("round((127 - key) / 127 * (height - 1))"),
        );
        mapping_obj.insert(
            "y_to_key".into(),
            json!("round(127 - y * 127 / (height - 1))"),
        );
    }
    Ok(json!({
        "input": loaded.load_json(),
        "output": {
            "path": out_path.display().to_string(),
            "format": "png",
            "bytes": png.len(),
            "width": opts.width,
            "height": opts.height,
            "mode": "RGBA8",
            "rendered_on": "cpu_no_gpu_required",
        },
        "view": opts.view,
        "viewport": {
            "from_tick": from,
            "to_tick": to,
            "interval": "[from, to)",
            "from_seconds": util::tick_seconds(model, from),
            "to_seconds": util::tick_seconds(model, to),
            "width": opts.width,
            "height": opts.height,
            "key_range": [0, 127],
            "x_direction": "left_to_right",
            "x_axis": "project_absolute_tick",
            "pixels_per_tick": pixels_per_tick,
            "tick_per_pixel": span / f64::from(opts.width),
            "mapping": Value::Object(mapping_obj),
        },
        "filters": filter.filter_json(),
        "palette": {
            "name": "yinhe-headless-fixed-8",
            "background": palette_hex(BACKGROUND),
            "velocity_buckets": palette_json,
            "density_stops": if opts.view == "density" {
                json!([
                    {"intensity": 0.0, "color": palette_hex(density_color(0.0))},
                    {"intensity": 0.25, "color": palette_hex(density_color(0.25))},
                    {"intensity": 0.5, "color": palette_hex(density_color(0.5))},
                    {"intensity": 0.75, "color": palette_hex(density_color(0.75))},
                    {"intensity": 1.0, "color": palette_hex(density_color(1.0))},
                ])
            } else { Value::Null },
        },
        "density_scale": if opts.view == "density" {
            json!({
                "type": "log1p_fixed_max",
                "max_count": opts.density_max,
                "formula": "intensity = clamp(ln(1+count) / ln(1+density_max), 0, 1)",
                "fixed_for_versions": true,
                "note": "同一 viewport 与 --density-max 下原版与反黑版使用相同色标",
            })
        } else { Value::Null },
        "stats": {
            "notes_considered": notes_considered,
            "notes_drawn": notes_drawn,
            "clipped_left_boundary": clipped_left,
            "clipped_right_boundary": clipped_right,
            "max_bin_count": max_bin_count,
            "nonzero_bins": nonzero_bins,
            "coordinate_check": "像素坐标按 mapping 公式回查应落在对应 query 结果区间内；密度图按 note.start_tick 与 key 计数，卷帘图包含跨边界长音",
        },
        "data_out": opts.data_out.as_ref().map(|p| json!({ "path": p, "format": "json" })),
    }))
}
