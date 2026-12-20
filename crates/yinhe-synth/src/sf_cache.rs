//! 进程级音色库缓存：key map 解析结果。

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use crate::sf_parser;

/// 进程级音色库解析缓存：key = (路径, 目标采样率)。
/// 反复打开/切换工程不再重复解析（每次约 3-4s）；样本 `Arc` 跨引擎共享，
/// 内存只存一份。缓存常驻（音色库条目数量有限）。
type KeyMapCacheKey = (std::path::PathBuf, u32, u32);
type KeyMapCacheValue = Arc<Vec<sf_parser::KeyMapEntry>>;
static KEY_MAP_CACHE: LazyLock<Mutex<HashMap<KeyMapCacheKey, KeyMapCacheValue>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 清理进程级 key map 缓存中**已无引擎引用**的条目（`strong_count == 1`，
/// 仅缓存自己持有）。切换/移除音色库后调用，避免旧库（含整库样本）常驻导致
/// 内存只增不减。正在使用（主引擎/预览持有 Arc）的条目不受影响。
pub fn sweep_key_map_cache() {
    let mut cache = KEY_MAP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    // 保留：缓存 Arc 被外部持有（单库直接共享），或任一条目的 `inner` 被外部
    // 持有（多库合并克隆了本库条目）。两者都不满足才说明彻底没人用，可释放。
    cache.retain(|_, v| Arc::strong_count(v) > 1 || v.iter().any(|e| e.is_shared()));
}

/// 预热进程级解析缓存（worker 线程调用）：未命中才解析，并展开 `programs`
/// 命中、会被播放用到的 SF2 preset。
pub fn prefetch_key_maps(
    path: &std::path::Path,
    sample_rate: u32,
    interp: u32,
    programs: &[(u8, u8, u8)],
) -> Result<(), String> {
    prefetch_key_maps_with_progress(path, sample_rate, interp, programs, &mut |_| {})
}

/// 同 [`prefetch_key_maps`]，但把解析进度（0..1）透传给调用方。
///
/// `programs` 为 `(bank_msb, bank_lsb, program)`；命中的惰性 preset 在这里
/// 同步展开（含采样解码），把首次播放时的展开开销前移到加载等待期。
pub fn prefetch_key_maps_with_progress(
    path: &std::path::Path,
    sample_rate: u32,
    interp: u32,
    programs: &[(u8, u8, u8)],
    on_progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    let key = (path.to_path_buf(), sample_rate, interp);
    let cached = {
        let cache = KEY_MAP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.get(&key).cloned()
    };
    let entries = match cached {
        Some(entries) => entries,
        None => {
            let t = std::time::Instant::now();
            let built = Arc::new(sf_parser::build_key_maps_with_progress(
                path,
                sample_rate,
                interp,
                on_progress,
            )?);
            eprintln!(
                "[synth] worker 预解析音色库={:?}：{}",
                t.elapsed(),
                path.display()
            );
            KEY_MAP_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_insert(built)
                .clone()
        }
    };
    if !programs.is_empty() {
        let expanded_before = entries.iter().filter(|e| e.is_expanded()).count();
        let t = std::time::Instant::now();
        sf_parser::expand_layers_for_programs(&entries, programs);
        let expanded_after = entries.iter().filter(|e| e.is_expanded()).count();
        if expanded_after > expanded_before {
            eprintln!(
                "[synth] worker 预展开 preset={} 耗时={:?}：{}",
                expanded_after - expanded_before,
                t.elapsed(),
                path.display()
            );
        }
    }
    on_progress(1.0);
    Ok(())
}

/// 加载一组音色库的 key map 并合并为一份（Arc 共享）：单库直接复用缓存
/// Arc（零克隆），多库拼接一次。供 CPU/GPU 后端按通道登记。
pub(crate) fn load_key_maps_merged(
    paths: &[std::path::PathBuf],
    sample_rate: u32,
    interp: u32,
) -> Result<Arc<Vec<sf_parser::KeyMapEntry>>, String> {
    if paths.len() == 1 {
        return load_key_maps(&paths[0], sample_rate, interp);
    }
    let mut merged: Vec<sf_parser::KeyMapEntry> = Vec::new();
    for path in paths {
        merged.extend(load_key_maps(path, sample_rate, interp)?.iter().cloned());
    }
    // 各库内部已按 (bank, preset) 排序，拼接后需再整体排序：`select_key_info_multi`
    // 依赖有序做二分。稳定排序保留各库间的先后（同键时先加载的库胜出）。
    merged.sort_by_key(|e| (e.bank, e.preset));
    Ok(Arc::new(merged))
}

/// 加载（未命中则解析并缓存）一个音色库的 key map。
/// GPU 与 yinhe CPU 的 `load_dense_soundfonts` 共用（音频线程只查缓存）。
pub(crate) fn load_key_maps(
    path: &std::path::Path,
    sample_rate: u32,
    interp: u32,
) -> Result<Arc<Vec<sf_parser::KeyMapEntry>>, String> {
    let key = (path.to_path_buf(), sample_rate, interp);
    let cached = {
        let cache = KEY_MAP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.get(&key).cloned()
    };
    if let Some(arc) = cached {
        // 命中不打印：启动时按通道逐个查询会刷屏几十行（命中本身零成本）。
        return Ok(arc);
    }
    let t = std::time::Instant::now();
    let built = Arc::new(sf_parser::build_key_maps(path, sample_rate, interp)?);
    eprintln!(
        "[synth] 音色库解析（未命中缓存）={:?}：{}",
        t.elapsed(),
        path.display()
    );
    // 并发下可能有别的线程先插入：取缓存内实际条目（or_insert），
    // 保证所有实例共享同一份样本指针（拼接缓存的 offsets 依赖指针）。
    Ok(KEY_MAP_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key)
        .or_insert(built)
        .clone())
}
