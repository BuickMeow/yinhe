//! 固定块长的独立效果器宿主。插件和处理器都只在子进程中创建。
//!
//! 音频、参数、重置与状态回传共用一条带帧类型标记的管道（见
//! [`block_ipc::Packet`]）。工程状态在激活前通过临时文件传入，
//! 这样状态恢复到真实插件时仍早于第一次处理。
use super::{READY_MARKER, block_ipc};
use crate::mix::plugin_instance::{PluginEntry, PluginInstance};
use std::io::{BufReader, BufWriter, Write};
use yinhe_mixer::PluginFormat;

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let [format, path, id, sr, size, rest @ ..] = args else {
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
    // 状态必须在激活前恢复：与工程加载路径一致，避免厂商插件在运行中
    // setState 落入未定义行为。临时文件由宿主在握手后删除。
    if let Some(state_path) = rest.first() {
        let bytes = read_state_file(state_path)?;
        if !bytes.is_empty() {
            plugin.load_state(&bytes)?;
        }
    }
    match &mut plugin {
        PluginInstance::Clap(instance) => {
            let mut p = instance
                .activate(f64::from(rate), frames)
                .map_err(|e| e.to_string())?;
            let result = {
                let mut input = BufReader::new(std::io::stdin().lock());
                let mut output = BufWriter::new(std::io::stdout().lock());
                serve(
                    &mut input,
                    &mut output,
                    frames,
                    |left, right, pos, params, reset| {
                        if reset {
                            p.reset();
                        }
                        for &(id, value) in params {
                            p.set_param(id, value);
                        }
                        p.process_effect(left, right, &[], Some(pos))
                            .map_err(|e| e.to_string())
                    },
                    || {
                        instance
                            .save_state()
                            .map(|state| state.unwrap_or_default())
                            .map_err(|e| e.to_string())
                    },
                )
            };
            instance.deactivate(p);
            result
        }
        PluginInstance::Vst3 { instance, .. } => {
            let mut p = instance
                .activate_audio(f64::from(rate), frames)
                .map_err(|e| e.to_string())?;
            let result = {
                let mut input = BufReader::new(std::io::stdin().lock());
                let mut output = BufWriter::new(std::io::stdout().lock());
                serve(
                    &mut input,
                    &mut output,
                    frames,
                    |left, right, pos, params, _reset| {
                        for &(id, value) in params {
                            p.set_param(id, value);
                        }
                        p.process_block(&[], pos, Some((left, right)))
                            .map_err(|e| e.to_string())?;
                        let (out_l, out_r) = p.output();
                        if out_l.len() != left.len() || out_r.len() != right.len() {
                            return Err("输出块长度异常".into());
                        }
                        left.copy_from_slice(out_l);
                        right.copy_from_slice(out_r);
                        Ok(())
                    },
                    || Ok(instance.save_state()),
                )
            };
            p.stop();
            result
        }
        PluginInstance::Builtin { .. } => Err("内置效果器无需独立宿主".into()),
    }
}

/// 读取并删除临时状态文件。
fn read_state_file(path: &str) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取隔离状态失败: {e}"))?;
    let _ = std::fs::remove_file(path);
    Ok(bytes)
}

/// 子进程服务循环：音频块进、处理后的音频块出；控制帧就地处理。
fn serve(
    input: &mut impl std::io::Read,
    output: &mut impl Write,
    frames: u32,
    mut process: impl FnMut(&mut [f32], &mut [f32], u64, &[(u32, f64)], bool) -> Result<(), String>,
    mut save_state: impl FnMut() -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let mut pos = 0u64;
    let mut pending: Vec<(u32, f64)> = Vec::new();
    let mut reset_pending = false;
    eprintln!("{READY_MARKER}");
    loop {
        let packet = match block_ipc::read_packet(input) {
            Ok(packet) => packet,
            Err(block_ipc::BlockError::Closed) => return Ok(()),
            Err(e) => return Err(format!("读包失败 {e:?}")),
        };
        let mut frame = match packet {
            block_ipc::Packet::Audio(frame) => frame,
            block_ipc::Packet::Control { kind, payload } => {
                match kind {
                    block_ipc::CTRL_PARAM => {
                        if let Some(param) = parse_param(&payload) {
                            // 同 id 覆盖，避免拖动时事件堆积。
                            match pending.iter_mut().find(|(id, _)| *id == param.0) {
                                Some(slot) => slot.1 = param.1,
                                None => pending.push(param),
                            }
                        }
                    }
                    block_ipc::CTRL_RESET => {
                        pending.clear();
                        reset_pending = true;
                    }
                    block_ipc::CTRL_SAVE_STATE => {
                        let state = save_state()?;
                        block_ipc::write_control(output, block_ipc::CTRL_STATE, &state)
                            .map_err(|e| e.to_string())?;
                    }
                    _ => {}
                }
                continue;
            }
        };
        if frame.left.len() != frames as usize {
            return Err("音频块长与激活参数不匹配".into());
        }
        process(
            &mut frame.left,
            &mut frame.right,
            pos,
            &pending,
            reset_pending,
        )?;
        pending.clear();
        reset_pending = false;
        if !frame
            .left
            .iter()
            .chain(&frame.right)
            .all(|sample| sample.is_finite())
        {
            return Err("插件输出非有限采样".into());
        }
        block_ipc::write_frame(output, frame.seq, &frame.left, &frame.right)
            .map_err(|e| e.to_string())?;
        pos = pos.saturating_add(u64::from(frames));
    }
}

fn parse_param(payload: &[u8]) -> Option<(u32, f64)> {
    let bytes: [u8; 12] = payload.try_into().ok()?;
    let id = u32::from_le_bytes(bytes[..4].try_into().ok()?);
    let value = f64::from_le_bytes(bytes[4..].try_into().ok()?);
    Some((id, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 子进程循环：音频顺序、参数按块首生效、状态回传和 EOF 退出。
    #[test]
    fn serve_applies_params_and_answers_state_request() {
        let mut input = Vec::new();
        block_ipc::write_frame(&mut input, 0, &[1.0, -2.0], &[0.5, 0.0]).unwrap();
        let mut param = [0u8; 12];
        param[..4].copy_from_slice(&1u32.to_le_bytes());
        param[4..].copy_from_slice(&0.25f64.to_le_bytes());
        block_ipc::write_control(&mut input, block_ipc::CTRL_PARAM, &param).unwrap();
        block_ipc::write_frame(&mut input, 1, &[2.0, 4.0], &[1.0, 1.0]).unwrap();
        block_ipc::write_control(&mut input, block_ipc::CTRL_SAVE_STATE, &[]).unwrap();

        let mut output = Vec::new();
        let mut gain = 1.0f64;
        let result = serve(
            &mut std::io::Cursor::new(input),
            &mut output,
            2,
            |left, right, _pos, params, _reset| {
                for &(_, value) in params {
                    gain = value;
                }
                for sample in left.iter_mut().chain(right) {
                    *sample = (*sample as f64 * gain) as f32;
                }
                Ok(())
            },
            || Ok(b"state".to_vec()),
        );
        assert!(result.is_ok(), "{result:?}");

        let mut cursor = std::io::Cursor::new(output);
        let first = match block_ipc::read_packet(&mut cursor).unwrap() {
            block_ipc::Packet::Audio(frame) => frame,
            _ => panic!("应先回第一块音频"),
        };
        assert_eq!(first.seq, 0);
        assert_eq!(first.left, vec![1.0, -2.0], "参数在下一块才生效");
        let second = match block_ipc::read_packet(&mut cursor).unwrap() {
            block_ipc::Packet::Audio(frame) => frame,
            _ => panic!("第二块音频"),
        };
        assert_eq!(second.left, vec![0.5, 1.0], "参数按块首生效");
        assert_eq!(second.right, vec![0.25, 0.25]);
        let state = match block_ipc::read_packet(&mut cursor).unwrap() {
            block_ipc::Packet::Control { kind, payload } => {
                assert_eq!(kind, block_ipc::CTRL_STATE);
                payload
            }
            _ => panic!("应回状态"),
        };
        assert_eq!(state, b"state");
    }

    /// EOF 视为宿主正常收工，不报错。
    #[test]
    fn serve_returns_ok_on_eof() {
        let mut input = Vec::new();
        block_ipc::write_frame(&mut input, 0, &[1.0], &[1.0]).unwrap();
        let mut output = Vec::new();
        assert!(
            serve(
                &mut std::io::Cursor::new(input),
                &mut output,
                1,
                |_, _, _, _, _| Ok(()),
                || Ok(Vec::new()),
            )
            .is_ok()
        );
    }
}
