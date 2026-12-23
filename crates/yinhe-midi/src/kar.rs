//! Soft Karaoke (KAR) 识别：FF 01 文本事件中的歌词与元信息。
//!
//! KAR 本质是 SMF：用 `@KMIDI KARAOKE FILE` 标记文件，歌词轨里的
//! `FF 01 Text` 片段以 `/` 表示换行、`\` 表示换段，并用 `@L` / `@T`
//! 提供语言与标题/作者。普通 MIDI 的文本事件（无 KAR 标记）不会被当成歌词。

use std::collections::HashMap;

use yinhe_types::LyricsEvent;

const KAR_MARKER: &str = "@KMIDI KARAOKE FILE";

/// 单条原轨的文本扫描结果（collect_conductor 第一遍收集）。
#[derive(Default)]
pub(crate) struct KarTrackScan {
    pub name: String,
    /// `(tick, 解码后的文本)`，按文件事件顺序。
    pub texts: Vec<(u32, String)>,
    /// 该轨是否有标准 FF 05 Lyric 事件。
    pub has_lyric: bool,
}

/// KAR 提取结果。
pub(crate) struct KarExtraction {
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub language: String,
    /// 原轨下标 → 该轨歌词（仅 KAR 标记存在且文件没有 FF 05 歌词时非空）。
    pub lyrics_by_track: HashMap<usize, Vec<LyricsEvent>>,
}

fn is_marker(text: &str) -> bool {
    let upper = text
        .trim_matches(|c: char| c.is_whitespace() || c == '\0')
        .to_ascii_uppercase();
    upper == KAR_MARKER || upper.starts_with("@KMIDI")
}

fn is_lyric_like(text: &str) -> bool {
    let trimmed = text.trim_start();
    !trimmed.is_empty() && !trimmed.starts_with('@')
}

fn is_lyric_track_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("words") || lower.contains("lyric") || name.contains("歌词")
}

/// 识别 KAR 文件并提取元信息/歌词；没有 KAR 标记时返回 None。
pub(crate) fn extract(tracks: &[KarTrackScan]) -> Option<KarExtraction> {
    let has_marker = tracks
        .iter()
        .any(|t| t.texts.iter().any(|(_, text)| is_marker(text)));
    if !has_marker {
        return None;
    }

    // 选择歌词轨：含 @L/@T 元信息、轨名是 Words/Lyric、或标记轨自身带普通文本。
    let mut candidate: Vec<bool> = vec![false; tracks.len()];
    for (idx, track) in tracks.iter().enumerate() {
        let has_meta = track
            .texts
            .iter()
            .any(|(_, t)| t.starts_with("@L") || t.starts_with("@T"));
        let has_plain_text = track.texts.iter().any(|(_, t)| is_lyric_like(t));
        let track_has_marker = track.texts.iter().any(|(_, t)| is_marker(t));
        candidate[idx] =
            has_meta || is_lyric_track_name(&track.name) || (track_has_marker && has_plain_text);
    }
    // 兜底：格式 1 中标记轨和歌词轨都没有名称/元信息时，取普通文本最多的非标记轨。
    if !candidate.iter().any(|&c| c) {
        let best = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.texts.iter().any(|(_, text)| is_marker(text)))
            .map(|(idx, t)| {
                (
                    idx,
                    t.texts.iter().filter(|(_, x)| is_lyric_like(x)).count(),
                )
            })
            .max_by_key(|&(_, count)| count);
        if let Some((idx, count)) = best
            && count > 0
        {
            candidate[idx] = true;
        }
    }

    let mut title: Option<String> = None;
    let mut artists: Vec<String> = Vec::new();
    let mut language = String::new();
    let mut lyrics_by_track: HashMap<usize, Vec<LyricsEvent>> = HashMap::new();

    // 文件同时含标准 FF 05 歌词时优先标准歌词，避免两份歌词重复显示。
    let has_standard_lyrics = tracks.iter().any(|t| t.has_lyric);

    for (idx, track) in tracks.iter().enumerate() {
        if !candidate[idx] {
            continue;
        }
        let mut lyrics: Vec<LyricsEvent> = Vec::new();
        let mut emitted = false;
        for (tick, raw) in &track.texts {
            if is_marker(raw) {
                continue;
            }
            if let Some(rest) = raw.strip_prefix("@L") {
                let value = rest.trim();
                if !value.is_empty() && language.is_empty() {
                    language = normalize_language(value);
                }
                continue;
            }
            if let Some(rest) = raw.strip_prefix("@T") {
                let value = rest.trim();
                if value.is_empty() {
                    continue;
                }
                if title.is_none() {
                    title = Some(value.to_string());
                } else if !artists.iter().any(|a| a == value) {
                    artists.push(value.to_string());
                }
                continue;
            }
            if raw.trim_start().starts_with('@') {
                continue;
            }
            if has_standard_lyrics {
                continue;
            }

            // 解析换行 `/` 与换段 `\`：首个歌词片段不产生前导空行。
            let mut rest = raw.as_str();
            let mut prefix = String::new();
            while let Some(c) = rest.chars().next() {
                match c {
                    '/' => {
                        if emitted {
                            prefix.push('\n');
                        }
                        rest = &rest[1..];
                    }
                    '\\' => {
                        if emitted {
                            prefix.push_str("\n\n");
                        }
                        rest = &rest[1..];
                    }
                    _ => break,
                }
            }
            if prefix.is_empty() && rest.is_empty() {
                continue;
            }
            lyrics.push(LyricsEvent {
                tick: *tick,
                text: format!("{prefix}{rest}"),
            });
            emitted = true;
        }
        if !lyrics.is_empty() {
            lyrics_by_track.insert(idx, lyrics);
        }
    }

    Some(KarExtraction {
        title,
        artists,
        language,
        lyrics_by_track,
    })
}

/// 把 KAR `@L` 后缀归一成短语言码；未知格式保留原始小写文本。
fn normalize_language(raw: &str) -> String {
    let upper = raw.trim().to_ascii_uppercase();
    let mapped = if upper.starts_with("EN") {
        "en"
    } else if upper.starts_with("FR") {
        "fr"
    } else if upper.starts_with("GE") || upper.starts_with("DE") {
        "de"
    } else if upper.starts_with("SP") || upper.starts_with("ES") {
        "es"
    } else if upper.starts_with("IT") {
        "it"
    } else if upper.starts_with("PT") {
        "pt"
    } else if upper.starts_with("RU") {
        "ru"
    } else if upper.starts_with("JA") || upper.starts_with("JP") {
        "ja"
    } else if upper.starts_with("KO") || upper.starts_with("KR") {
        "ko"
    } else if upper.starts_with("CH") || upper.starts_with("ZH") || upper.starts_with("CN") {
        "zh"
    } else if upper.starts_with("PL") {
        "pl"
    } else if upper.starts_with("CS") || upper.starts_with("CZ") {
        "cs"
    } else if upper.starts_with("TR") {
        "tr"
    } else {
        return raw.trim().to_ascii_lowercase();
    };
    mapped.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(name: &str, texts: &[(u32, &str)]) -> KarTrackScan {
        KarTrackScan {
            name: name.to_string(),
            texts: texts.iter().map(|&(t, s)| (t, s.to_string())).collect(),
            has_lyric: false,
        }
    }

    #[test]
    fn detects_marker_meta_and_lyrics_with_line_breaks() {
        let tracks = vec![
            scan("Soft karaoke", &[(0, "@KMIDI KARAOKE FILE")]),
            scan(
                "Words",
                &[
                    (0, "@LENGL"),
                    (0, "@TMy Song"),
                    (0, "@TSinger"),
                    (10, "\\Hel"),
                    (20, "lo "),
                    (30, "/Wor"),
                    (40, "ld"),
                ],
            ),
        ];
        let kar = extract(&tracks).expect("应识别 KAR");
        assert_eq!(kar.title.as_deref(), Some("My Song"));
        assert_eq!(kar.artists, vec!["Singer"]);
        assert_eq!(kar.language, "en");
        let lyrics = &kar.lyrics_by_track[&1];
        assert_eq!(lyrics.len(), 4);
        assert_eq!(lyrics[0].tick, 10);
        assert_eq!(lyrics[0].text, "Hel");
        assert_eq!(lyrics[1].text, "lo ");
        assert_eq!(lyrics[2].tick, 30);
        assert_eq!(lyrics[2].text, "\nWor");
        assert_eq!(lyrics[3].text, "ld");
    }

    #[test]
    fn paragraph_break_is_blank_line_and_unknown_meta_is_skipped() {
        let tracks = vec![scan(
            "Words",
            &[
                (0, "@KMIDI KARAOKE FILE"),
                (0, "@XX something"),
                (5, "one"),
                (10, "\\two"),
            ],
        )];
        let kar = extract(&tracks).unwrap();
        let lyrics = &kar.lyrics_by_track[&0];
        assert_eq!(lyrics.len(), 2);
        assert_eq!(lyrics[1].text, "\n\ntwo");
    }

    #[test]
    fn standard_ff05_lyrics_win_over_kar_text() {
        let mut tracks = vec![
            scan("Soft karaoke", &[(0, "@KMIDI KARAOKE FILE")]),
            scan("Words", &[(0, "@LFRENCH"), (5, "bonjour")]),
        ];
        tracks[1].has_lyric = true;
        let kar = extract(&tracks).unwrap();
        assert!(
            kar.lyrics_by_track.is_empty(),
            "已有 FF 05 歌词不得重复导入"
        );
        assert_eq!(kar.language, "fr");
    }

    #[test]
    fn plain_midi_text_without_marker_is_ignored() {
        let tracks = vec![scan("Notes", &[(0, "This is a text note")])];
        assert!(extract(&tracks).is_none());
    }
}
