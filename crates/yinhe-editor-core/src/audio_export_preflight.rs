//! 跨来源音频导出预检：在读取/渲染前明确列出无法保持语义的模式。
//!
//! 首版尚未接入多来源共享混音/插件渲染路径，因此预检会显式返回阻止项，
//! 不允许静默混在一起输出。未来接入一致信号路径后，可把对应验证标志置真放开。

use std::collections::HashMap;
use std::fmt;

use yinhe_core::{TrackKind, YinModel};
use yinhe_mixer::MixerParams;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionAudioExportMode {
    /// 整曲总混（所有来源按统一时间轴合成后输出立体声文件）。
    WholeMix,
    /// 分轨/分总线输出。
    Stems,
}

/// 单个来源的音频预检输入。
#[derive(Clone, Copy)]
pub struct SessionAudioSource<'a> {
    pub model: &'a YinModel,
    /// 已按独立工程加载规则修复后的混音参数，用于检查离线路径尚未支持的混音内容。
    pub mixer: &'a MixerParams,
    /// 在统一曲目时间轴上的对齐起点（基准 PPQ tick）。
    pub alignment_origin: u32,
}

/// 受控离线分轨导出的明确边界与效果器位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionAudioStemBoundary {
    /// 按来源输出各来源的主输出分轨：每轨经过来源自身混音台（推子/声像/
    /// 来源内发送与自动化），不含跨来源最终汇总与限幅器；所有分轨等长并
    /// 按对齐起点补静音，原始浮点相加后再应用一次最终限幅等于整曲总混。
    SourceMix,
}

/// 预检选项；除明确验证过的能力外默认关闭。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionAudioExportOptions {
    /// 多来源显式允许共用 MIDI port/channel（由界面另行确认后打开）。
    pub allow_shared_midi_routing: bool,
    /// 多来源显式允许共用音频通道/LC 混音条。
    pub allow_shared_audio_routing: bool,
    /// 已验证当前受控离线整曲路径：独立路由来源各自混音为浮点主输出，
    /// 统一总线相加后只做一次最终限幅。
    pub shared_mixer_verified: bool,
    /// 已接入并验证跨来源后台离线音频渲染器。
    pub renderer_available: bool,
    /// 分轨输出必须显式选择已验证边界；None 继续阻止 Stems。
    pub stems_boundary: Option<SessionAudioStemBoundary>,
}

/// 阻止导出的具体原因；界面逐条展示，不能只给模糊失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionAudioBlocker {
    NoSources,
    TimelineConflict {
        source_index: usize,
        detail: String,
    },
    AudioAlignmentConflict {
        source_index: usize,
        detail: String,
    },
    SharedMidiRouting {
        port: u8,
        channel: u8,
        sources: Vec<usize>,
    },
    SharedAudioRouting {
        audio_channel: u16,
        sources: Vec<usize>,
    },
    SharedLogicalChannel {
        lc: u16,
        sources: Vec<usize>,
    },
    SharedMixerUnverified,
    UnsupportedOfflineMixer {
        source_index: usize,
        features: String,
    },
    StemsUndefined,
    RendererUnavailable,
}

impl fmt::Display for SessionAudioBlocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSources => write!(f, "没有可导出的会话来源"),
            Self::TimelineConflict {
                source_index,
                detail,
            } => write!(f, "来源 {} 时间基准冲突：{detail}", source_index + 1),
            Self::AudioAlignmentConflict {
                source_index,
                detail,
            } => write!(
                f,
                "来源 {} 音频绝对时间对齐冲突：{detail}",
                source_index + 1
            ),
            Self::SharedMidiRouting {
                port,
                channel,
                sources,
            } => write!(
                f,
                "来源 {:?} 共享 MIDI 路由 {}{}（需显式确认或隔离路由）",
                sources.iter().map(|i| i + 1).collect::<Vec<_>>(),
                char::from(b'A' + (port & 0x0F)),
                channel + 1
            ),
            Self::SharedAudioRouting {
                audio_channel,
                sources,
            } => write!(
                f,
                "来源 {:?} 共享音频通道 {}（需显式确认或隔离路由）",
                sources.iter().map(|i| i + 1).collect::<Vec<_>>(),
                audio_channel + 1
            ),
            Self::SharedLogicalChannel { lc, sources } => write!(
                f,
                "来源 {:?} 共用混音逻辑通道 {}（需显式确认或隔离路由）",
                sources.iter().map(|i| i + 1).collect::<Vec<_>>(),
                lc
            ),
            Self::SharedMixerUnverified => {
                write!(
                    f,
                    "多来源共享混音台/插件/侧链/总线语义尚未验证，已阻止总混输出"
                )
            }
            Self::UnsupportedOfflineMixer {
                source_index,
                features,
            } => write!(
                f,
                "来源 {} 含后台离线混音尚不支持的内容：{}",
                source_index + 1,
                features
            ),
            Self::StemsUndefined => {
                write!(
                    f,
                    "跨来源分轨输出的轨道/分区边界与效果器位置尚未明确，已阻止分轨输出"
                )
            }
            Self::RendererUnavailable => {
                write!(f, "跨来源后台音频渲染尚未接入，已阻止本次音频导出")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionAudioExportPreflight {
    pub mode: SessionAudioExportMode,
    pub blockers: Vec<SessionAudioBlocker>,
}

impl SessionAudioExportPreflight {
    pub fn passes(&self) -> bool {
        self.blockers.is_empty()
    }

    /// 逐行阻止原因，供错误弹窗使用。
    pub fn blocker_text(&self) -> String {
        self.blockers
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn is_blocked_by(&self, target: &SessionAudioBlocker) -> bool {
        self.blockers.iter().any(|b| b == target)
    }
}

fn conductor_fingerprint(model: &YinModel) -> String {
    format!("{:?}", *model.conductor)
}

fn push_source(map: &mut HashMap<u16, Vec<usize>>, key: u16, source_index: usize) {
    let entry = map.entry(key).or_default();
    if !entry.contains(&source_index) {
        entry.push(source_index);
    }
}

fn push_midi_source(map: &mut HashMap<(u8, u8), Vec<usize>>, key: (u8, u8), source_index: usize) {
    let entry = map.entry(key).or_default();
    if !entry.contains(&source_index) {
        entry.push(source_index);
    }
}

/// 离线引擎未复现的混音内容：有效 insert 插件链、乐器插件、冻结音频。
/// 旁通槽位不参与处理，不阻止。
fn unsupported_offline_mixer_features(mixer: &MixerParams) -> Vec<&'static str> {
    let mut features = Vec::new();
    if mixer.master.inserts.iter().any(|i| !i.bypassed) {
        features.push("主输出 insert（总线处理）");
    }
    if mixer.nodes().any(|n| n.inserts.iter().any(|i| !i.bypassed)) {
        features.push("通道 insert（含侧链处理）");
    }
    if mixer
        .racks
        .iter()
        .any(|r| r.instruments.iter().any(|i| !i.bypassed))
    {
        features.push("乐器插件");
    }
    if mixer.nodes().any(|n| n.freeze.is_some()) {
        features.push("冻结音频");
    }
    features
}

/// 预检跨来源音频导出；只读模型，不读盘、不写盘。
pub fn preflight_session_audio_export(
    mode: SessionAudioExportMode,
    sources: &[SessionAudioSource<'_>],
    options: &SessionAudioExportOptions,
) -> SessionAudioExportPreflight {
    let mut blockers = Vec::new();
    if sources.is_empty() {
        blockers.push(SessionAudioBlocker::NoSources);
        return SessionAudioExportPreflight { mode, blockers };
    }

    let base_ppq = sources[0].model.meta.ppq.max(1);
    let base_conductor = conductor_fingerprint(sources[0].model);
    let mut midi_routes: HashMap<(u8, u8), Vec<usize>> = HashMap::new();
    let mut audio_routes: HashMap<u16, Vec<usize>> = HashMap::new();
    let mut logical_channels: HashMap<u16, Vec<usize>> = HashMap::new();

    for (source_index, source) in sources.iter().enumerate() {
        let model = source.model;
        let ppq = model.meta.ppq.max(1);
        let has_audio_clips = model
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Audio && !t.audio_clips.is_empty());
        let unsupported_features = unsupported_offline_mixer_features(source.mixer);
        if !unsupported_features.is_empty() {
            blockers.push(SessionAudioBlocker::UnsupportedOfflineMixer {
                source_index,
                features: unsupported_features.join("、"),
            });
        }

        if source_index > 0 && ppq != base_ppq {
            blockers.push(SessionAudioBlocker::TimelineConflict {
                source_index,
                detail: format!("PPQ {ppq} 与基准 {base_ppq} 不一致"),
            });
        }
        if source_index > 0 && conductor_fingerprint(model) != base_conductor {
            blockers.push(SessionAudioBlocker::TimelineConflict {
                source_index,
                detail: "速度/拍号/指挥事件与基准不一致".to_string(),
            });
        }
        if has_audio_clips && source.alignment_origin != 0 {
            blockers.push(SessionAudioBlocker::AudioAlignmentConflict {
                source_index,
                detail: format!(
                    "含音频片段但对齐起点为 {} tick，首版不移动音频绝对时间",
                    source.alignment_origin
                ),
            });
        }
        if has_audio_clips && ppq != base_ppq {
            blockers.push(SessionAudioBlocker::AudioAlignmentConflict {
                source_index,
                detail: format!("含音频片段且 PPQ {ppq} 与基准 {base_ppq} 不一致"),
            });
        }

        for track in &model.tracks {
            match track.kind {
                TrackKind::Midi => {
                    push_midi_source(&mut midi_routes, (track.port, track.channel), source_index);
                }
                TrackKind::Audio => {
                    if let Some(ch) = track.audio_target_channel() {
                        push_source(&mut audio_routes, ch, source_index);
                    }
                }
                TrackKind::Folder | TrackKind::Master => {}
            }
            let lc = track.lc.map(|l| l.0).or_else(|| {
                track
                    .effective_audio_target()
                    .and_then(|target| match target {
                        yinhe_core::TrackAudioTarget::OwnLc { lc, .. } => Some(lc.0),
                        _ => None,
                    })
            });
            if let Some(lc) = lc {
                push_source(&mut logical_channels, lc, source_index);
            }
        }
    }

    if !options.allow_shared_midi_routing {
        for ((port, channel), owners) in &midi_routes {
            if owners.len() > 1 {
                blockers.push(SessionAudioBlocker::SharedMidiRouting {
                    port: *port,
                    channel: *channel,
                    sources: owners.clone(),
                });
            }
        }
    }
    if !options.allow_shared_audio_routing {
        for (audio_channel, owners) in &audio_routes {
            if owners.len() > 1 {
                blockers.push(SessionAudioBlocker::SharedAudioRouting {
                    audio_channel: *audio_channel,
                    sources: owners.clone(),
                });
            }
        }
        for (lc, owners) in &logical_channels {
            if owners.len() > 1 {
                blockers.push(SessionAudioBlocker::SharedLogicalChannel {
                    lc: *lc,
                    sources: owners.clone(),
                });
            }
        }
    }

    if sources.len() > 1 && !options.shared_mixer_verified {
        blockers.push(SessionAudioBlocker::SharedMixerUnverified);
    }
    if mode == SessionAudioExportMode::Stems && options.stems_boundary.is_none() {
        blockers.push(SessionAudioBlocker::StemsUndefined);
    }
    if !options.renderer_available {
        blockers.push(SessionAudioBlocker::RendererUnavailable);
    }

    // 保持稳定输出顺序，便于界面比较和测试断言。
    blockers.sort_by_key(|b| format!("{b:?}"));
    blockers.dedup();
    SessionAudioExportPreflight { mode, blockers }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use yinhe_core::{AudioClip, TrackData, YinModel};
    use yinhe_types::LogicalChannelId;

    fn base_model() -> YinModel {
        let mut master = TrackData::new(0, 0);
        master.kind = TrackKind::Master;
        master.name = "Master".into();
        YinModel {
            tracks: vec![Arc::new(master)],
            ..Default::default()
        }
    }

    fn push_track(model: &mut YinModel, track: TrackData) {
        model.tracks.push(Arc::new(track));
    }

    fn midi_track(port: u8, channel: u8) -> TrackData {
        TrackData::new(port, channel)
    }

    fn audio_track(channel: u16) -> TrackData {
        let mut t = TrackData::new(0, 0);
        t.kind = TrackKind::Audio;
        t.audio_channel = Some(channel);
        t.audio_target = Some(yinhe_core::TrackAudioTarget::OwnLc {
            lc: LogicalChannelId::new(100 + channel),
            rack: None,
        });
        t
    }

    fn clip() -> AudioClip {
        AudioClip {
            id: 1,
            source: "s".into(),
            start_seconds: 0.0,
            offset_seconds: 0.0,
            duration_seconds: 1.0,
            gain: 1.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.0,
            reversed: false,
            start_beat: None,
            warp: None,
        }
    }

    fn opts_all_verified() -> SessionAudioExportOptions {
        SessionAudioExportOptions {
            allow_shared_midi_routing: false,
            allow_shared_audio_routing: false,
            shared_mixer_verified: true,
            renderer_available: true,
            stems_boundary: Some(SessionAudioStemBoundary::SourceMix),
        }
    }

    #[test]
    fn empty_sources_blocks() {
        let p = preflight_session_audio_export(
            SessionAudioExportMode::WholeMix,
            &[],
            &opts_all_verified(),
        );
        assert_eq!(p.blockers, vec![SessionAudioBlocker::NoSources]);
        assert!(!p.passes());
    }

    #[test]
    fn shared_routes_audio_channels_and_lc_collisions_block_until_explicit() {
        let default_mixer = MixerParams::default();
        let mut a = base_model();
        let mut b = base_model();
        let mut ta = midi_track(0, 3);
        ta.lc = Some(LogicalChannelId::new(5));
        let mut tb = midi_track(0, 3);
        tb.lc = Some(LogicalChannelId::new(5));
        push_track(&mut a, ta);
        push_track(&mut b, tb);
        push_track(&mut a, audio_track(2));
        push_track(&mut b, audio_track(2));
        let refs = [
            SessionAudioSource {
                model: &a,
                mixer: &default_mixer,
                alignment_origin: 0,
            },
            SessionAudioSource {
                model: &b,
                mixer: &default_mixer,
                alignment_origin: 0,
            },
        ];
        let p = preflight_session_audio_export(
            SessionAudioExportMode::WholeMix,
            &refs,
            &opts_all_verified(),
        );
        assert!(p.is_blocked_by(&SessionAudioBlocker::SharedMidiRouting {
            port: 0,
            channel: 3,
            sources: vec![0, 1]
        }));
        assert!(p.is_blocked_by(&SessionAudioBlocker::SharedAudioRouting {
            audio_channel: 2,
            sources: vec![0, 1]
        }));
        assert!(p.is_blocked_by(&SessionAudioBlocker::SharedLogicalChannel {
            lc: 102,
            sources: vec![0, 1]
        }));
        assert!(!p.passes());

        let explicit = SessionAudioExportOptions {
            allow_shared_midi_routing: true,
            allow_shared_audio_routing: true,
            ..opts_all_verified()
        };
        let p = preflight_session_audio_export(SessionAudioExportMode::WholeMix, &refs, &explicit);
        assert!(p.passes(), "显式允许共享路由后不阻止：{}", p.blocker_text());
    }

    #[test]
    fn distinct_routing_passes_only_when_mixer_and_renderer_verified() {
        let default_mixer = MixerParams::default();
        let mut a = base_model();
        let mut b = base_model();
        push_track(&mut a, midi_track(0, 0));
        push_track(&mut b, midi_track(0, 1));
        let refs = [
            SessionAudioSource {
                model: &a,
                mixer: &default_mixer,
                alignment_origin: 0,
            },
            SessionAudioSource {
                model: &b,
                mixer: &default_mixer,
                alignment_origin: 0,
            },
        ];
        let p = preflight_session_audio_export(
            SessionAudioExportMode::WholeMix,
            &refs,
            &SessionAudioExportOptions::default(),
        );
        assert!(p.is_blocked_by(&SessionAudioBlocker::SharedMixerUnverified));
        assert!(p.is_blocked_by(&SessionAudioBlocker::RendererUnavailable));
        assert!(!p.passes());

        let p = preflight_session_audio_export(
            SessionAudioExportMode::WholeMix,
            &refs,
            &opts_all_verified(),
        );
        assert!(p.passes());
    }

    #[test]
    fn timeline_and_audio_alignment_conflicts_are_never_bypassed_by_options() {
        let default_mixer = MixerParams::default();
        let mut a = base_model();
        let mut t = audio_track(0);
        t.audio_clips.push(clip());
        push_track(&mut a, t);

        let mut b = base_model();
        b.meta.ppq = 960;
        let mut bt = audio_track(1);
        bt.audio_clips.push(clip());
        push_track(&mut b, bt);

        let refs = [
            SessionAudioSource {
                model: &a,
                mixer: &default_mixer,
                alignment_origin: 0,
            },
            SessionAudioSource {
                model: &b,
                mixer: &default_mixer,
                alignment_origin: 480,
            },
        ];
        let p = preflight_session_audio_export(
            SessionAudioExportMode::WholeMix,
            &refs,
            &opts_all_verified(),
        );
        assert!(p.is_blocked_by(&SessionAudioBlocker::TimelineConflict {
            source_index: 1,
            detail: "PPQ 960 与基准 480 不一致".to_string()
        }));
        assert!(p.blockers.iter().any(|b| matches!(
            b,
            SessionAudioBlocker::AudioAlignmentConflict {
                source_index: 1,
                ..
            }
        )));
        assert!(!p.passes());

        let mut c = base_model();
        let mut st = audio_track(2);
        st.audio_clips.push(clip());
        push_track(&mut c, st);
        let same_ppq = [
            SessionAudioSource {
                model: &a,
                mixer: &default_mixer,
                alignment_origin: 0,
            },
            SessionAudioSource {
                model: &c,
                mixer: &default_mixer,
                alignment_origin: 240,
            },
        ];
        let p = preflight_session_audio_export(
            SessionAudioExportMode::WholeMix,
            &same_ppq,
            &SessionAudioExportOptions {
                allow_shared_audio_routing: true,
                ..opts_all_verified()
            },
        );
        assert!(p.blockers.iter().any(|b| matches!(
            b,
            SessionAudioBlocker::AudioAlignmentConflict {
                source_index: 1,
                ..
            }
        )));
    }

    #[test]
    fn stems_mode_requires_explicit_boundary_and_passes_when_defined() {
        let default_mixer = MixerParams::default();
        let mut a = base_model();
        push_track(&mut a, midi_track(0, 0));
        let refs = [SessionAudioSource {
            model: &a,
            mixer: &default_mixer,
            alignment_origin: 0,
        }];
        let p = preflight_session_audio_export(
            SessionAudioExportMode::Stems,
            &refs,
            &SessionAudioExportOptions {
                shared_mixer_verified: true,
                renderer_available: true,
                stems_boundary: None,
                ..Default::default()
            },
        );
        assert_eq!(p.blockers, vec![SessionAudioBlocker::StemsUndefined]);

        let p = preflight_session_audio_export(
            SessionAudioExportMode::Stems,
            &refs,
            &SessionAudioExportOptions {
                shared_mixer_verified: true,
                renderer_available: true,
                stems_boundary: Some(SessionAudioStemBoundary::SourceMix),
                ..Default::default()
            },
        );
        assert!(p.passes(), "显式按来源分轨边界应通过：{}", p.blocker_text());
    }

    #[test]
    fn active_mixer_plugins_inserts_and_freeze_block_offline_export() {
        use yinhe_mixer::{FrozenAudio, InsertRef};

        let mut a = base_model();
        push_track(&mut a, midi_track(0, 0));
        let mut mixer = MixerParams::default();
        mixer.ensure_len();
        mixer.master.inserts.push(InsertRef {
            plugin_id: "insert".into(),
            ..Default::default()
        });
        mixer.racks[0].instruments.push(InsertRef {
            plugin_id: "instrument".into(),
            ..Default::default()
        });
        mixer.ensure_ap(0);
        let ap = mixer.ap_channel_id(0).expect("ap node");
        mixer.node_mut(ap).expect("ap node").freeze = Some(FrozenAudio {
            source: "frozen".into(),
            source_revision: 0,
            sample_rate: 48_000,
            frames: 8,
        });
        {
            let refs = [SessionAudioSource {
                model: &a,
                mixer: &mixer,
                alignment_origin: 0,
            }];
            let p = preflight_session_audio_export(
                SessionAudioExportMode::WholeMix,
                &refs,
                &opts_all_verified(),
            );
            assert!(p.blockers.iter().any(|b| matches!(
                b,
                SessionAudioBlocker::UnsupportedOfflineMixer { source_index: 0, features }
                    if features.contains("主输出 insert") && features.contains("乐器插件") && features.contains("冻结音频")
            )));
            assert!(!p.passes());
        }

        // 旁通插件不参与处理；无冻结时不应阻止。
        mixer.master.inserts[0].bypassed = true;
        mixer.racks[0].instruments[0].bypassed = true;
        mixer.node_mut(ap).expect("ap node").freeze = None;
        let refs = [SessionAudioSource {
            model: &a,
            mixer: &mixer,
            alignment_origin: 0,
        }];
        let p = preflight_session_audio_export(
            SessionAudioExportMode::WholeMix,
            &refs,
            &opts_all_verified(),
        );
        assert!(p.passes(), "旁通插件不应阻止：{}", p.blocker_text());
    }

    #[test]
    fn shared_mixer_sidechain_bus_compressor_and_unverified_mixer_stay_blocked() {
        use yinhe_mixer::{InsertRef, PluginFormat};

        let mut a = base_model();
        let mut b = base_model();
        push_track(&mut a, midi_track(0, 0));
        push_track(&mut b, midi_track(0, 1));
        let mut mixer_a = MixerParams::default();
        let mut mixer_b = MixerParams::default();
        mixer_a.ensure_len();
        mixer_b.ensure_len();
        // 总线压缩（Master insert）与非 Master 节点侧链处理（AP 节点 insert），即使显式允许共享路由也不能绕过。
        mixer_a.master.inserts.push(InsertRef {
            plugin_id: "bus-compressor".into(),
            name: "Bus Compressor".into(),
            format: PluginFormat::Builtin,
            ..Default::default()
        });
        mixer_b.ensure_ap(1);
        let ap_b = mixer_b.ap_channel_id(1).expect("ap node B");
        mixer_b
            .node_mut(ap_b)
            .expect("ap node B")
            .inserts
            .push(InsertRef {
                plugin_id: "sidechain-compressor".into(),
                name: "Sidechain Compressor".into(),
                format: PluginFormat::Clap,
                ..Default::default()
            });
        let refs = [
            SessionAudioSource {
                model: &a,
                mixer: &mixer_a,
                alignment_origin: 0,
            },
            SessionAudioSource {
                model: &b,
                mixer: &mixer_b,
                alignment_origin: 0,
            },
        ];
        let explicit = SessionAudioExportOptions {
            allow_shared_midi_routing: true,
            allow_shared_audio_routing: true,
            ..opts_all_verified()
        };
        for mode in [
            SessionAudioExportMode::WholeMix,
            SessionAudioExportMode::Stems,
        ] {
            let p = preflight_session_audio_export(mode, &refs, &explicit);
            assert!(!p.passes(), "{mode:?} 仍须阻止未验证插件/侧链/总线处理");
            assert!(p.blockers.iter().any(|b| matches!(
                b,
                SessionAudioBlocker::UnsupportedOfflineMixer { source_index: 0, features }
                    if features.contains("主输出 insert（总线处理）")
            )));
            assert!(p.blockers.iter().any(|b| matches!(
                b,
                SessionAudioBlocker::UnsupportedOfflineMixer { source_index: 1, features }
                    if features.contains("通道 insert（含侧链处理）")
            )));
        }

        // 未声明共享混音台已验证时，孤立路由的多来源也阻止（整曲/分轨）。
        let mut clean_a = MixerParams::default();
        let mut clean_b = MixerParams::default();
        clean_a.ensure_len();
        clean_b.ensure_len();
        let clean_refs = [
            SessionAudioSource {
                model: &a,
                mixer: &clean_a,
                alignment_origin: 0,
            },
            SessionAudioSource {
                model: &b,
                mixer: &clean_b,
                alignment_origin: 0,
            },
        ];
        let unverified = SessionAudioExportOptions {
            shared_mixer_verified: false,
            renderer_available: true,
            stems_boundary: Some(SessionAudioStemBoundary::SourceMix),
            ..Default::default()
        };
        for mode in [
            SessionAudioExportMode::WholeMix,
            SessionAudioExportMode::Stems,
        ] {
            let p = preflight_session_audio_export(mode, &clean_refs, &unverified);
            assert!(p.is_blocked_by(&SessionAudioBlocker::SharedMixerUnverified));
        }

        // 旁通总线/侧链 insert 后，相同配置可回到已验证隔离路径。
        mixer_a.master.inserts[0].bypassed = true;
        mixer_b.node_mut(ap_b).expect("ap node B").inserts[0].bypassed = true;
        let refs = [
            SessionAudioSource {
                model: &a,
                mixer: &mixer_a,
                alignment_origin: 0,
            },
            SessionAudioSource {
                model: &b,
                mixer: &mixer_b,
                alignment_origin: 0,
            },
        ];
        for mode in [
            SessionAudioExportMode::WholeMix,
            SessionAudioExportMode::Stems,
        ] {
            let p = preflight_session_audio_export(mode, &refs, &explicit);
            assert!(
                p.passes(),
                "{mode:?} 旁通插槽不应阻止：{}",
                p.blocker_text()
            );
        }
    }
}
