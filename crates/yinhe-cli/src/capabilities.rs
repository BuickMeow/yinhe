//! 能力发现：只报告实际已实现的命令、参数、默认值与限制。

use serde_json::{Value, json};

use crate::error::CliResult;

fn command(name: &str, summary: &str, args: Value, examples: Value) -> Value {
    json!({
        "name": name,
        "available": true,
        "summary": summary,
        "args": args,
        "examples": examples,
    })
}

pub fn run_capabilities() -> CliResult<Value> {
    let commands = vec![
        command(
            "capabilities",
            "返回协议版本、程序版本、可用命令、参数单位、构建特性、渲染后端与任务格式说明",
            json!([]),
            json!(["yinhe-cli capabilities"]),
        ),
        command(
            "summary",
            "返回工程/MIDI 概览：PPQ、结束 tick、时长、速度/拍号变化、轨道/片段/端口、音符与控制事件数",
            json!([
                {"name":"input","type":"path","required":true,"description":".yin/.mid/.midi 路径，支持空格/中文/方括号"},
                {"name":"--encoding","type":"string","default":"utf8","description":"MIDI 文本解码编码"}
            ]),
            json!(["yinhe-cli summary song.yin", "yinhe-cli summary song.mid"]),
        ),
        command(
            "query",
            "按轨道/端口/通道/时间/音高/力度/事件种类/CC 过滤工程或 MIDI，返回统计、分页详情与区间起点前控制状态",
            json!([
                {"name":"input","type":"path","required":true},
                {"name":"--from","type":"u32 tick","default":0,"description":"绝对 tick，区间 [from,to)"},
                {"name":"--to","type":"u32 tick","default":"工程结束 tick+1","description":"绝对 tick，右开"},
                {"name":"--track","type":"uuid","repeatable":true,"description":"轨道 UUID"},
                {"name":"--port","type":"u8","repeatable":true,"default":"全部","description":"端口（0 起）"},
                {"name":"--channel","type":"u8","repeatable":true,"default":"全部","description":"源通道（0 起）"},
                {"name":"--key-min/--key-max","type":"u8","default":"0..127","description":"音高上下界均包含"},
                {"name":"--velocity-min/--velocity-max","type":"u8","default":"0..127","description":"力度上下界均包含；只作用于音符"},
                {"name":"--kind/--event-kind","type":"comma list","values":["note","cc","pitch_bend","program_change","rpn","nrpn","tempo","time_sig","controls","all"],"default":"notes + track controls"},
                {"name":"--cc","type":"u8 comma list","repeatable":true,"description":"CC 编号筛选，独立于力度筛选"},
                {"name":"--overlap","type":"flag","default":false,"description":"包含跨左边界持续音"},
                {"name":"--playable-only","type":"flag","default":false,"description":"只查询按静音状态解析后的可播放 MIDI 轨"},
                {"name":"--limit","type":"u64","default":0,"description":"详情条数，0 只返回统计；分页不影响统计"},
                {"name":"--offset","type":"u64","default":0},
                {"name":"--bin/--time-bin","type":"u32 tick","description":"可选时间分箱摘要宽度"},
                {"name":"--no-control-state","type":"flag","default":false,"description":"跳过 from 前控制状态"},
                {"name":"--encoding","type":"string","default":"utf8"}
            ]),
            json!([
                "yinhe-cli query song.mid --from 958080 --to 965760 --limit 12",
                "yinhe-cli query song.yin --from 958080 --to 965760 --velocity-max 10 --limit 0",
                "yinhe-cli query song.yin --from 480 --to 960 --overlap --kind notes,cc --cc 64 --bin 120"
            ]),
        ),
        command(
            "import-midi",
            "导入 SMF 为 .yin 工程，报告选项默认值、跳过/近似内容与同音重叠配对策略",
            json!([
                {"name":"input","type":"path","required":true},
                {"name":"-o/--output","type":"path","required":true,"description":"输出 .yin；拒绝覆盖输入或已存在文件"},
                {"name":"--encoding","type":"string","default":"utf8"},
                {"name":"--channel-mode","type":"keep|allocate-free","default":"keep","description":"保留源路由或为每条导入轨分配唯一全局通道"},
                {"name":"--merge-tracks","type":"flag","default":false,"description":"按 port/channel 合并同组 MIDI 轨（音符/自动化/PC/歌词/和弦）"}
            ]),
            json!(["yinhe-cli import-midi song.mid -o song.yin"]),
        ),
        command(
            "export-midi",
            "导出 .yin/.mid 为 SMF，公开导出选项默认值并做语义往返校验",
            json!([
                {"name":"input","type":"path","required":true},
                {"name":"-o/--output","type":"path","required":true},
                {"name":"--encoding","type":"string","default":"utf8"},
                {"name":"--rpn-mode","type":"compact|full","default":"compact","description":"compact 在 RPN LSB=0 时省略 CC38，更适合原始 MIDI 往返保真；full 兼容桌面默认"},
                {"name":"--curve-interpolate","type":"flag","default":false},
                {"name":"--curve-density","type":"u32 tick","default":1},
                {"name":"--strip-empty-tracks","type":"flag","default":false,"description":"显式丢弃空轨（默认 false，无损保留全部源轨）"},{"name":"--keep-empty-tracks","type":"flag","default":false,"description":"兼容旧参数，默认已无损保留空轨"},
                {"name":"--dedup-overlaps","type":"flag","default":false,"description":"默认保留同音叠加"},
                {"name":"--midi-only-automation","type":"flag","default":false},
                {"name":"--skip-muted","type":"flag","default":false},
                {"name":"--merge-tracks","type":"flag","default":false,"description":"先按 port/channel 合并 MIDI 轨再导出"},
                {"name":"--no-verify","type":"flag","default":false}
            ]),
            json!(["yinhe-cli export-midi song.yin -o roundtrip.mid"]),
        ),
        command(
            "export-flp",
            "导出 FL Studio 12.3+ 工程：每 Yinhe MIDI 轨一个 Pattern、每个活跃全局通道一个 MIDI Out 通道机架槽；.zip 输出为标准 Deflate ZIP 工程",
            json!([
                {"name":"input","type":"path","required":true,"description":".yin/.mid/.midi"},
                {"name":"-o/--output","type":"path","required":true,"description":"输出 .flp；扩展名为 .zip 时输出含 .flp 的 ZIP 工程；拒绝覆盖输入或已存在文件"}
            ]),
            json!([
                "yinhe-cli export-flp song.yin -o song.flp",
                "yinhe-cli export-flp song.yin -o song.zip"
            ]),
        ),
        command(
            "render",
            "纯 CPU 离线渲染 WAV（不启动窗口、不依赖默认音频输出设备）；缺失音色库明确失败",
            json!([
                {"name":"input","type":"path","required":true},
                {"name":"-o/--output","type":"path","required":true},
                {"name":"--soundfont","type":"path","repeatable":true,"description":"显式覆盖所有活跃通道的音色库（.sf2/.sfz）"},
                {"name":"--from/--to","type":"u32 tick","default":"0..结束 tick","description":"[from,to) 区间；首版从曲首预滚后丢弃前段"},
                {"name":"--tail-ms","type":"u64 ms","default":2000},
                {"name":"--sample-rate","type":"u32 Hz","default":48000,"range":"8000..192000"},
                {"name":"--bit-depth","type":"16|24|32f","default":"16"},
                {"name":"--max-voices","type":"usize","default":512},
                {"name":"--key-voice-limit","type":"usize|unlimited","default":4},
                {"name":"--ignore-velocity","type":"u8","default":1},
                {"name":"--automation-density","type":"u32 tick","default":1},
                {"name":"--interpolation","type":"nearest|linear|cubic","default":"linear"},
                {"name":"--include-muted","type":"flag","default":false,"description":"默认遵守静音状态"},
                {"name":"--timeout-ms","type":"u64 ms","description":"渲染超时；超时取消并返回 render_error(kind=timeout)，清理临时文件"},
                {"name":"--cancel-file","type":"path","description":"取消标志文件；出现后取消并返回 render_error(kind=cancelled)"},
                {"name":"--approx","type":"flag","default":false,"description":"显式快速近似：跳过插件/insert/发送链/混音参数/音频轨/插件自动化并在 approximation.skipped_resources 列出；默认严格模式报 missing_resource"},
                {"name":"--gain-db","type":"f64 dB","default":0,"description":"渲染前线性增益（10^(dB/20)），在削波/归一化前应用"},
                {"name":"--normalize","type":"flag","default":false,"description":"峰值归一化到约 0 dBFS（目标 0.999999，避免 16/24-bit 削波）"}
            ]),
            json!([
                "yinhe-cli render song.mid --soundfont piano.sf2 -o full.wav",
                "yinhe-cli render song.yin --from 958080 --to 965760 --tail-ms 500 -o preview.wav",
                "yinhe-cli render song.yin --timeout-ms 30000 --cancel-file /tmp/cancel -o out.wav",
                "yinhe-cli render song.mid --soundfont piano.sfz --gain-db -6 --bit-depth 32f -o headroom.wav"
            ]),
        ),
        command(
            "create",
            "创建空白 .yin 工程（默认含 Master 轨，可指定初始 MIDI 轨）",
            json!([
                {"name":"-o/--output","type":"path","required":true},
                {"name":"--ppq","type":"u32","default":480},
                {"name":"--bpm","type":"f32","default":120},
                {"name":"--time-sig","type":"n/d","default":"4/4"},
                {"name":"--name","type":"string","default":""},
                {"name":"--initial-tracks","type":"u8","default":0}
            ]),
            json!(["yinhe-cli create --ppq 1920 --bpm 120 -o blank.yin"]),
        ),
        command(
            "apply",
            "按 version 1 任务文件顺序执行批量编辑；整批全成或全败；默认另存，--dry-run 不写工程",
            json!([
                {"name":"input","type":"path","required":true},
                {"name":"--job","type":"path","required":true,"description":"任务文件相对路径以任务文件目录为准"},
                {"name":"--dry-run","type":"flag","default":false},
                {"name":"-o/--output","type":"path","required":"非 dry-run"},
                {"name":"--expected-revision","type":"string","description":"校验输入修订标识，不一致返回 version_conflict"},
                {"name":"--encoding","type":"string","default":"utf8"}
            ]),
            json!([
                "yinhe-cli apply song.yin --job edit.json --dry-run",
                "yinhe-cli apply song.yin --job edit.json -o variant.yin"
            ]),
        ),
        command(
            "snapshot",
            "输出可定位 PNG：roll 钢琴卷帘、density 对数密度图、cc 曲线、pitch_bend 曲线；无需 GPU",
            json!([
                {"name":"input","type":"path","required":true},
                {"name":"--view","type":"roll|density|cc|pitch_bend","default":"roll"},
                {"name":"--from/--to","type":"u32 tick","default":"全曲","description":"视口 [from,to)"},
                {"name":"--width/--height","type":"u32 px","default":"1600x800"},
                {"name":"--density-max","type":"f64 >1","default":64,"description":"固定对数密度标尺上限"},
                {"name":"--controller","type":"u8","description":"--view cc 的 CC 编号"},
                {"name":"-o/--output","type":"path","required":true},
                {"name":"--data-out","type":"path","description":"可选输出分箱/点数据 JSON 供 Python 绘图"},
                {"name":"--track/--port/--channel/--key-min/--key-max/--velocity-min/--velocity-max/--cc/--playable-only","description":"复用 query 过滤条件"}
            ]),
            json!([
                "yinhe-cli snapshot song.yin --view roll --from 958080 --to 965760 --width 1600 --height 800 -o roll.png"
            ]),
        ),
        command(
            "session",
            "stdin/stdout NDJSON 常驻会话：一次加载，多次 open/query/apply/render/save/close，回显 id 与 revision",
            json!([]),
            json!(["yinhe-cli session  # 每行一个 JSON 请求"]),
        ),
    ];

    let task_format = json!({
        "format": "yinhe-cli job",
        "version": 1,
        "encoding": "UTF-8 JSON",
        "relative_paths": "任务文件内的相对路径（insert_notes.file 等）以任务文件所在目录为准",
        "top_level_fields": {
            "version": "必须为 1",
            "expected_revision": "可选；来自 apply --dry-run 的 input_revision，或从文件内容哈希获得",
            "operations": "顺序执行的操作数组；整批全成或全败"
        },
        "where_filter": {
            "from": "起始 tick，[from,to)",
            "to": "结束 tick，右开（缺省为工程结束）",
            "mode": "onset（默认，按起音）| overlap（包含跨左边界持续音）",
            "velocity_min/velocity_max": "包含上下界；只作用于音符",
            "key_min/key_max": "包含上下界",
            "track": "UUID 或同一任务 create_track 指定的 alias/ref",
            "tracks": "UUID/别名数组",
            "port/ports": "端口（0 起）",
            "channel/channels": "源通道（0 起）",
            "clip_id": "限制在指定 MIDI Clip 区间内的音符（按起音归属，不修改复用片段其他位置）"
        },
        "operations": {
            "create_track": {"fields":["name","port","channel","muted","ref/as/alias"],"note":"新增轨 UUID 可由 alias/ref 在同一任务后续操作引用"},
            "rename_track/update_track": {"fields":["track","name","muted","port","channel"]},
            "add_clip": {"fields":["track","start_tick/from","end_tick/to","name"]},
            "insert_notes": {"fields":["track","notes:[{tick,key,gate,velocity}] 或 [tick,key,gate,velocity]","file","track_mapping","source_ppq/ppq","encoding"],"note":"file 支持 .mid/.midi/.jsonl/.ndjson，按 source_ppq 换算到工程 PPQ，目标轨由 target track 或 track_mapping 明确"},
            "delete_notes": {"fields":["where"],"example":{"where":{"from":958080,"to":965760,"mode":"onset","velocity_max":10}}},
            "anti_black/remove_black_notes": {"fields":["where","velocity_max/threshold"],"note":"分析副本；必须显式指定力度阈值，不假定力度 1 无声；控制器与速度表保留；不自动去重同音叠加"},
            "transpose": {"fields":["where","semitones/delta"],"note":"移调越界报错，不产生半成品"},
            "set_velocity": {"fields":["where","mode:set|add|scale","value/velocity 或 delta 或 factor"]},
            "set_gate": {"fields":["where","mode:set|add|scale","gate/value 或 delta 或 factor"]},
            "write_cc": {"fields":["track","controller/cc","events:[{tick,value}] 或 [[tick,value]]","from/to","restore_after","restore_at","normalized"],"note":"值域 0..127（normalized=true 时 0..1）；同 tick 后到覆盖先到；from/to 定义替换区间，restore_after 在右边界写回原状态"},
            "write_pitch_bend": {"fields":["track","events","from/to","restore_after"],"note":"原始值 0..16383 或 normalized 0..1"},
            "write_automation": {"fields":["track","target:cc|pitch_bend|rpn|nrpn","controller/parameter","events","from/to","restore_after"]}
        },
        "unknown_operation": "返回结构化参数错误并带 operation_index；整批不落盘",
    });

    Ok(json!({
        "protocol": crate::PROTOCOL,
        "program_version": env!("CARGO_PKG_VERSION"),
        "yin_format_version": yinhe_yin::VERSION,
        "commands": commands,
        "implemented_commands": ["capabilities","summary","query","import-midi","export-midi","export-flp","render","create","apply","snapshot","session"],
        "build_features": {
            "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
            "memtrace": cfg!(feature = "memtrace"),
            "platform": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
        },
        "render_backend": {
            "name": "yinhe-cpu-cpusynth",
            "available": true,
            "offline": true,
            "requires_window": false,
            "requires_audio_output_device": false,
            "formats": ["wav"],
            "sample_formats": ["pcm_s16le","pcm_s24le","pcm_f32le"],
            "soundfonts": ["sf2","sfz"],
            "max_voices_default": yinhe_types::DEFAULT_MAX_VOICES,
            "key_voice_limit_default": yinhe_types::DEFAULT_KEY_VOICE_LIMIT,
            "default_sample_rate": 48000,
            "default_bit_depth": "16",
            "preroll_default": "render_from_tick_0_discard_before_from",
            "strict_unsupported_policy": "默认严格模式：插件/insert/发送链/混音条参数/混音自动化/音频轨/插件参数自动化返回 missing_resource 并列出具体资源",
            "approx_mode": "必须显式 --approx；跳过内容在 approximation.skipped_resources 与 warnings 中列出",
            "timeout_cancel": "render 支持 --timeout-ms 与 --cancel-file；session render 透传 timeout_ms/cancel_file/approx/gain_db/normalize，失败不污染后续请求",
            "gain_normalize": "--gain-db 默认 0；--normalize 可选峰值归一化；32f 不削波保留 >1.0 浮点样本；结果报告 pre_clip_peak_abs/dbfs、clipped_samples、full_scale_samples、output_peak_abs",
            "plugins_loaded": false,
            "mixer_effects_applied": false,
            "audio_clips_rendered": false,
        },
        "limits": {
            "tick_unit": "project absolute tick",
            "range": "[from, to)",
            "gate": "raw note key duration ticks; sustain pedal not folded into gate",
            "tracks": "UUID；port/channel 0 起；global_channel = port*16 + channel",
            "velocity_filter": "inclusive; notes only; controls independent",
            "pitch_filter": "inclusive MIDI key 0..127",
            "default_query_limit": 0,
            "full_load": true,
            "large_projects": "首版完整加载后单次扫描统计，不物化全曲音符副本；不保证按小节随机访问压缩帧",
            "unsupported": ["strict_audio_track_render","strict_vst3_clap_plugin_render","strict_mixer_insert_render","waterfall_snapshot","clip_loop_expansion"],
        },
        "task_format": task_format,
        "examples": {
            "inspect": "yinhe-cli summary song.yin",
            "query": "yinhe-cli query song.mid --from 958080 --to 965760 --limit 12",
            "preview_render": "yinhe-cli render song.mid --soundfont piano.sf2 --from 958080 --to 965760 --tail-ms 500 -o preview.wav",
            "job_example": {
                "version": 1,
                "operations": [
                    {
                        "op": "delete_notes",
                        "where": {"from": 958080, "to": 965760, "mode": "onset", "velocity_max": 10}
                    }
                ]
            },
            "snapshot": "yinhe-cli snapshot song.yin --view roll --from 958080 --to 965760 --width 1600 --height 800 -o roll.png",
            "merge_tracks": "yinhe-cli import-midi song.mid --merge-tracks -o merged.yin",
            "render_approx": "yinhe-cli render song.yin --soundfont piano.sf2 --approx -o approx.wav",
        },
        "protocol_output": {
            "success": {"protocol":"yinhe-cli/1","ok":true,"result":"object","warnings":["string"]},
            "failure": {"protocol":"yinhe-cli/1","ok":false,"result":null,"error":{"code":"argument_error|read_error|unsupported_format|missing_resource|version_conflict|output_exists|render_error","message":"...","details":"optional"},"warnings":[]},
            "stdout": "恰好一个 UTF-8 JSON 对象",
            "logs_stderr": true,
        },
    }))
}
