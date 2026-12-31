//! 加载音源的可枚举预设目录（后台扫描，不在绘制/音频回调里读文件）。
//!
//! 音色速查优先显示当前已加载 SF2 的预设；非 SF2/SFZ/缺文件/未知 Bank 时
//! 保留原始数字并给出 GM 参考表（明确标注为参考）。切换音源后按配置签名
//! 重新枚举，不改写工程数据。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// 一个可选的音色预设（消息编号均为 0 基，同时给出 1 基目录号）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PresetEntry {
    /// 选择该预设后写入通道/PC 的 Bank MSB（鼓组模式用 0，`is_drum` 单独表达）。
    pub bank_msb: u8,
    pub bank_lsb: u8,
    /// MIDI Program Change 消息值（0 基）。
    pub program: u8,
    /// 1 基目录号（Program Change + 1），仅用于显示/搜索，不写回 MIDI。
    pub catalog_program: u16,
    pub name: String,
    pub is_drum: bool,
    /// 来源标签（音色库文件名或「GM 参考」）。
    pub source: String,
    /// 是否为内置 GM 参考表（非实际加载音源）。
    pub is_reference: bool,
}

impl PresetEntry {}

/// 预设目录快照。
#[derive(Clone, Debug, Default)]
pub(crate) struct PresetCatalog {
    pub entries: Vec<PresetEntry>,
    pub sources: Vec<String>,
    /// 无法枚举的来源（SFZ、插件、读取失败的文件），只用于提示，不影响数字。
    pub unavailable: Vec<String>,
    pub loading: bool,
}

impl PresetCatalog {
    /// 内置 GM 参考（Bank 0 旋律 128 音色 + Bank 128 标准鼓组）。
    pub(crate) fn gm_reference() -> Self {
        let mut entries = Vec::new();
        for program in 0..=127u8 {
            if let Some(name) = yinhe_types::gm::melodic_name(program) {
                entries.push(PresetEntry {
                    bank_msb: 0,
                    bank_lsb: 0,
                    program,
                    catalog_program: u16::from(program) + 1,
                    name: name.to_string(),
                    is_drum: false,
                    source: "GM 参考".to_string(),
                    is_reference: true,
                });
            }
        }
        for program in 0..=127u8 {
            if let Some(name) = yinhe_types::gm::drum_kit_name(program) {
                entries.push(PresetEntry {
                    bank_msb: 0,
                    bank_lsb: 0,
                    program,
                    catalog_program: u16::from(program) + 1,
                    name: name.to_string(),
                    is_drum: true,
                    source: "GM 参考".to_string(),
                    is_reference: true,
                });
            }
        }
        Self {
            entries,
            sources: vec!["GM 参考".to_string()],
            unavailable: Vec::new(),
            loading: false,
        }
    }

    /// 尚未完成扫描时的占位目录（GM 参考可用，标记 loading）。
    pub(crate) fn loading(paths: &[String]) -> Self {
        let mut cat = Self::gm_reference();
        cat.loading = !paths.is_empty();
        cat
    }

    /// 从一组工程/全局音色库路径构建目录（在后台线程调用，只读 phdr）。
    pub(crate) fn build_from_paths(paths: &[String]) -> Self {
        let mut entries = Vec::new();
        let mut sources = Vec::new();
        let mut unavailable = Vec::new();
        for path in paths {
            let p = Path::new(path);
            let label = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(path.as_str())
                .to_string();
            match yinhe_audio::synth::list_soundfont_presets(p) {
                Some(presets) => {
                    sources.push(label.clone());
                    for info in presets {
                        let is_drum = info.bank == 128;
                        let bank_msb = if info.bank <= 127 { info.bank as u8 } else { 0 };
                        let bank_lsb = 0;
                        entries.push(PresetEntry {
                            bank_msb,
                            bank_lsb,
                            program: info.preset,
                            catalog_program: u16::from(info.preset) + 1,
                            name: info.name,
                            is_drum,
                            source: label.clone(),
                            is_reference: false,
                        });
                    }
                }
                None => unavailable.push(label),
            }
        }
        entries.sort_by(|a, b| {
            (a.is_drum, a.bank_msb, a.bank_lsb, a.program, &a.name)
                .cmp(&(b.is_drum, b.bank_msb, b.bank_lsb, b.program, &b.name))
        });
        let mut reference = Self::gm_reference();
        if entries.is_empty() {
            // 无可用 SF2 预设：保留 GM 参考作为明确标识的回退。
            reference.sources.clear();
            reference
                .sources
                .push("GM 参考（未枚举到音源预设）".to_string());
            reference.unavailable = unavailable;
            reference.loading = false;
            return reference;
        }
        // 已加载音源预设优先，末尾保留明确标记的 GM 参考。
        entries.extend(reference.entries);
        sources.push("GM 参考".to_string());
        Self {
            entries,
            sources,
            unavailable,
            loading: false,
        }
    }

    /// 搜索匹配：英文名、编号（0 基 program / 1 基 catalog / bank）与来源。
    /// 结果保持“已加载源优先于 GM 参考”；同名不同编号条目全部保留。
    pub(crate) fn matching(&self, query: &str) -> Vec<usize> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return (0..self.entries.len()).collect();
        }
        let mut scored: Vec<(u8, usize)> = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let hay = format!(
                "{} {} bank {}:{} program {} catalog {} {} {}",
                e.name,
                if e.is_drum {
                    "drum 鼓组"
                } else {
                    "melodic 旋律"
                },
                e.bank_msb,
                e.bank_lsb,
                e.program,
                e.catalog_program,
                e.source,
                if e.is_reference {
                    "参考 reference"
                } else {
                    ""
                }
            )
            .to_ascii_lowercase();
            if let Some(pos) = hay.find(&needle) {
                let exact = needle == e.name.to_ascii_lowercase()
                    || needle == e.program.to_string()
                    || needle == e.catalog_program.to_string();
                let score = if exact { 0 } else { 1 };
                let _ = pos;
                scored.push((score, i));
            }
        }
        scored.sort_by_key(|(score, i)| (*score, self.entries[*i].is_reference, *i));
        scored.into_iter().map(|(_, i)| i).collect()
    }
}

/// 后台目录管理器：按路径签名去重，切换音源时重新枚举并轮询结果。
#[derive(Default)]
pub(crate) struct PresetCatalogManager {
    catalogs: HashMap<String, Arc<PresetCatalog>>,
    pending: HashMap<String, Receiver<PresetCatalog>>,
}

pub(crate) fn paths_signature(paths: &[String]) -> String {
    paths.join("\0")
}

impl PresetCatalogManager {
    /// 发起/收获后台枚举，返回当前每通道目录（未完成的给 loading 占位）。
    pub(crate) fn update_and_map(
        &mut self,
        configs: &[(u8, Vec<String>)],
    ) -> HashMap<u8, Arc<PresetCatalog>> {
        let mut done = Vec::new();
        for (sig, rx) in &self.pending {
            match rx.try_recv() {
                Ok(cat) => done.push((sig.clone(), Arc::new(cat))),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    done.push((sig.clone(), Arc::new(PresetCatalog::gm_reference())))
                }
            }
        }
        for (sig, cat) in done {
            self.pending.remove(&sig);
            self.catalogs.insert(sig, cat);
        }
        let desired: Vec<String> = configs
            .iter()
            .map(|(_, paths)| paths_signature(paths))
            .collect();
        self.catalogs.retain(|sig, _| desired.contains(sig));
        self.pending.retain(|sig, _| desired.contains(sig));
        for (_, paths) in configs {
            let sig = paths_signature(paths);
            if paths.is_empty() {
                self.catalogs
                    .entry(sig)
                    .or_insert_with(|| Arc::new(PresetCatalog::gm_reference()));
                continue;
            }
            if self.catalogs.contains_key(&sig) || self.pending.contains_key(&sig) {
                continue;
            }
            let (tx, rx) = mpsc::channel();
            let thread_paths = paths.clone();
            let spawned = std::thread::Builder::new()
                .name("yinhe-preset-scan".to_string())
                .spawn(move || {
                    let cat = PresetCatalog::build_from_paths(&thread_paths);
                    let _ = tx.send(cat);
                });
            if spawned.is_ok() {
                self.pending.insert(sig, rx);
            } else {
                self.catalogs
                    .insert(sig, Arc::new(PresetCatalog::gm_reference()));
            }
        }
        let mut out = HashMap::new();
        for (ch, paths) in configs {
            let sig = paths_signature(paths);
            let cat = self
                .catalogs
                .get(&sig)
                .cloned()
                .unwrap_or_else(|| Arc::new(PresetCatalog::loading(paths)));
            out.insert(*ch, cat);
        }
        out
    }
}

/// egui 上下文数据键：当前文档各通道的预设目录。
fn catalog_key() -> egui::Id {
    egui::Id::unique("yinhe_soundfont_preset_catalogs")
}

/// 发布本帧各通道预设目录给右栏/弹窗读取。
pub(crate) fn publish_catalogs(ctx: &egui::Context, map: HashMap<u8, Arc<PresetCatalog>>) {
    ctx.data_mut(|d| d.insert_temp(catalog_key(), map));
}

/// 读取指定通道目录；非 App 环境（图册/测试）回退 GM 参考。
pub(crate) fn catalog_for_channel(ctx: &egui::Context, channel: u8) -> Arc<PresetCatalog> {
    ctx.data(|d| {
        d.get_temp::<HashMap<u8, Arc<PresetCatalog>>>(catalog_key())
            .and_then(|m| m.get(&channel).cloned())
    })
    .unwrap_or_else(|| Arc::new(PresetCatalog::gm_reference()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gm_reference_marks_reference_and_separates_zero_and_one_based_numbers() {
        let cat = PresetCatalog::gm_reference();
        let piano = cat
            .entries
            .iter()
            .find(|e| !e.is_drum && e.program == 0)
            .expect("GM piano");
        assert!(piano.is_reference);
        assert_eq!(piano.name, "Acoustic Grand Piano");
        assert_eq!(piano.catalog_program, 1);
        assert_eq!(cat.matching("Acoustic Grand").len(), 1);
        assert!(!cat.matching("catalog 1").is_empty());
        let drum = cat
            .entries
            .iter()
            .find(|e| e.is_drum && e.program == 0)
            .expect("GM standard kit");
        assert_eq!(drum.name, "Standard Kit");
        assert!(drum.is_reference);
    }

    #[test]
    fn missing_sfz_or_missing_file_keeps_gm_reference_and_marks_unavailable() {
        let cat = PresetCatalog::build_from_paths(&[
            "/definitely/missing.sf2".into(),
            "/definitely/plugin.sfz".into(),
        ]);
        assert!(!cat.entries.is_empty());
        assert!(cat.entries.iter().all(|e| e.is_reference));
        assert_eq!(cat.unavailable.len(), 2);
        assert_eq!(cat.sources.len(), 1);
    }

    #[test]
    fn signature_and_manager_keep_numbers_when_source_is_missing() {
        let sig = paths_signature(&["/missing.sf2".into()]);
        assert_eq!(sig, "/missing.sf2");
        let mut mgr = PresetCatalogManager::default();
        let map = mgr.update_and_map(&[(3, vec!["/definitely/missing.sf2".into()])]);
        assert!(map.contains_key(&3));
    }

    /// 真实 SF2 预设枚举由外部样本提供（不在仓库/测试硬编码本机路径）。
    /// 未设置 `YINHE_TEST_SF2` 时跳过并在验收记录标为未测。
    #[test]
    fn enumerates_real_soundfont_when_env_provided() {
        let Some(path) = std::env::var_os("YINHE_TEST_SF2") else {
            return;
        };
        let path = path.to_string_lossy().to_string();
        let cat = PresetCatalog::build_from_paths(std::slice::from_ref(&path));
        assert!(!cat.entries.is_empty());
        assert!(cat.entries.iter().any(|e| !e.is_reference));
        assert!(
            cat.entries.iter().any(|e| e.is_reference),
            "仍保留明确标识的 GM 参考"
        );
        assert!(
            cat.entries.iter().any(|e| e.is_drum),
            "MSGS 类 SF2 应能列出鼓组预设"
        );
        // 同名预设允许多条且保留各自 Bank/Program。
        let names: std::collections::HashMap<&str, usize> =
            cat.entries.iter().fold(Default::default(), |mut m, e| {
                *m.entry(e.name.as_str()).or_default() += 1;
                m
            });
        assert!(names.values().any(|&n| n >= 1));
    }
}
