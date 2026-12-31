//! 合成器兼容性审计基准（本地手动运行，不进 CI）：
//! 用完整 `AudioEngine` 链路（含 dispatch、通道 DSP 与混音台）渲染 `YINHE_AUDIT_DIR`
//! 下 `cases.json` 列出的 MIDI 文件，输出 `<name>.raw`（f32le 立体声）到 `yinhe_pcm/`。
//! 配合 `docs/2026-12/synth-audit/` 的生成与分析脚本与 FluidSynth 离线渲染做客观对照。
//! 不依赖任何特定 MIDI 的硬编码路径：目录与音色库均由环境变量指定。

use super::*;
use std::io::Write;

#[test]
#[ignore = "合成器审计基准：需要 MSGS.sf2 与测试 MIDI 目录"]
fn synth_audit_render_cases() {
    let dir = std::env::var("YINHE_AUDIT_DIR").unwrap_or_else(|_| "/tmp/yinhe-synth-audit".into());
    let sf2 = std::env::var("YINHE_AUDIT_SF2")
        .unwrap_or_else(|_| "/Users/jieneng/Music/Soundfonts/MSGS.sf2".into());
    let Ok(manifest) = std::fs::read_to_string(format!("{dir}/cases.json")) else {
        eprintln!("缺少 {dir}/cases.json，跳过审计渲染");
        return;
    };
    let cases: Vec<String> = serde_json::from_str(&manifest).expect("parse cases.json");
    let meta: serde_json::Value = std::fs::read_to_string(format!("{dir}/meta.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    let sr = 48_000u32;
    let out_dir = std::path::Path::new(&dir)
        .join(std::env::var("YINHE_AUDIT_PCM_SUBDIR").unwrap_or_else(|_| "yinhe_pcm".to_string()));
    std::fs::create_dir_all(&out_dir).unwrap();

    for name in &cases {
        let case_meta = meta.get(name);
        let case_sf2 = case_meta
            .and_then(|m| m.get("sf2"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| sf2.clone());
        let path = format!("{dir}/{name}.mid");
        let model = std::sync::Arc::new(yinhe_midi::parse_path(&path).expect("parse midi"));
        let layout = crate::spawn::channels_for_model(&model);
        let mut engine = AudioEngine::new(sr, layout.clone());
        engine.handle_command(AudioCommand::LoadModel {
            model: std::sync::Arc::clone(&model),
        });
        let mut cs = yinhe_synth::CpuSynth::new(sr);
        let mut loaded_dense = std::collections::HashSet::new();
        let used_channels: std::collections::BTreeSet<u8> =
            model.tracks.iter().map(|t| t.channel).collect();
        for ch in used_channels.into_iter().map(usize::from) {
            let dense = layout.dense_for(ch);
            if dense != u32::MAX && loaded_dense.insert(dense) {
                cs.load_dense_soundfonts(dense, &[std::path::PathBuf::from(&case_sf2)])
                    .expect("load audit sf2");
            }
        }
        engine.synth.cpu_synth = cs;
        engine.sync_track_lc_routing();
        engine.mix.mixer_params.ensure_ap(0);
        let params = engine.mix.mixer_params.clone();
        engine.set_mixer_params(params);
        engine.handle_command(AudioCommand::Play { from_sample: 0 });

        // 渲染 duration + 0.5s tail（禁用 lookahead limiter 干扰：直接读 master 后 engine 内部 guard 仍在，幅度低时不触发）
        let total = case_meta
            .and_then(|m| m.get("duration_s"))
            .and_then(|v| v.as_f64())
            .map(|s| (s * f64::from(sr)).round() as usize)
            .unwrap_or_else(|| engine.duration_samples() as usize + sr as usize);
        let mut pcm: Vec<f32> = Vec::with_capacity(total * 2);
        let mut block = vec![0.0f32; 512 * 2];
        while pcm.len() < total * 2 {
            engine.render(&mut block);
            pcm.extend_from_slice(&block);
        }
        let mut f = std::fs::File::create(out_dir.join(format!("{name}.raw"))).unwrap();
        for s in &pcm[..total * 2] {
            f.write_all(&s.to_le_bytes()).unwrap();
        }
    }
}
