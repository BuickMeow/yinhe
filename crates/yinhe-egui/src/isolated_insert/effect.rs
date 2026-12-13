//! 固定块长的独立效果器宿主。插件和处理器都只在子进程中创建。
use super::{READY_MARKER, block_ipc};
use crate::mix::plugin_instance::{PluginEntry, PluginInstance};
use yinhe_mixer::PluginFormat;

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let [format, path, id, sr, size] = args else {
        return Err("需要格式、路径、插件 ID、采样率和块长".into());
    };
    let format = match format.as_str() {
        "clap" => PluginFormat::Clap,
        "vst3" => PluginFormat::Vst3,
        _ => return Err("未知效果器格式".into()),
    };
    let rate = sr
        .parse::<u32>()
        .ok()
        .filter(|r| *r > 0)
        .ok_or("无效采样率")?;
    let frames = size
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=block_ipc::MAX_FRAMES).contains(n))
        .ok_or("无效块长")?;
    let entry = PluginEntry {
        format,
        path: path.into(),
        id: id.clone(),
        name: id.clone(),
        vendor: String::new(),
        is_instrument: false,
        is_effect: true,
        error: None,
    };
    let mut plugin = PluginInstance::load(&entry)?;
    match &mut plugin {
        PluginInstance::Clap(instance) => {
            let mut p = instance
                .activate(f64::from(rate), frames)
                .map_err(|e| e.to_string())?;
            let result = serve(frames, |l, r, pos| {
                p.process_effect(l, r, &[], Some(pos))
                    .map_err(|e| e.to_string())
            });
            instance.deactivate(p);
            result
        }
        PluginInstance::Vst3 { instance, .. } => {
            let mut p = instance
                .activate_audio(f64::from(rate), frames)
                .map_err(|e| e.to_string())?;
            let result = serve(frames, |l, r, pos| {
                p.process_block(&[], pos, Some((l, r)))
                    .map_err(|e| e.to_string())?;
                let (out_l, out_r) = p.output();
                if out_l.len() != l.len() || out_r.len() != r.len() {
                    return Err("输出块长度异常".into());
                }
                l.copy_from_slice(out_l);
                r.copy_from_slice(out_r);
                Ok(())
            });
            p.stop();
            result
        }
        PluginInstance::Builtin { .. } => Err("内置效果器无需独立宿主".into()),
    }
}

fn serve(
    frames: u32,
    mut process: impl FnMut(&mut [f32], &mut [f32], u64) -> Result<(), String>,
) -> Result<(), String> {
    let mut input = std::io::BufReader::new(std::io::stdin().lock());
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    let mut pos = 0u64;
    eprintln!("{READY_MARKER}");
    loop {
        let mut frame = match block_ipc::read_frame(&mut input) {
            Ok(f) => f,
            Err(block_ipc::BlockError::Closed) => return Ok(()),
            Err(e) => return Err(format!("读块失败 {e:?}")),
        };
        if frame.left.len() != frames as usize {
            return Err("音频块长与激活参数不匹配".into());
        }
        process(&mut frame.left, &mut frame.right, pos)?;
        if !frame
            .left
            .iter()
            .chain(&frame.right)
            .all(|sample| sample.is_finite())
        {
            return Err("插件输出非有限采样".into());
        }
        block_ipc::write_frame(&mut output, frame.seq, &frame.left, &frame.right)
            .map_err(|e| e.to_string())?;
        pos = pos.saturating_add(u64::from(frames));
    }
}
