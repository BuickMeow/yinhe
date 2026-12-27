//! 进程级音色库缓存：key map 解析结果。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, LazyLock, Mutex};

use crate::sf_parser;

/// 进程级音色库解析缓存：key = (路径, 目标采样率, 插值方式)。
/// 反复打开/切换工程不再重复解析；样本 `Arc` 跨引擎共享，内存只存一份。
type KeyMapCacheKey = (std::path::PathBuf, u32, u32);
type KeyMapCacheValue = Arc<Vec<sf_parser::KeyMapEntry>>;

#[derive(Default)]
struct KeyMapCacheState {
    entries: HashMap<KeyMapCacheKey, KeyMapCacheValue>,
    /// 正在构建的 key：并发未命中只允许一个线程解析，其余等待结果。
    building: HashSet<KeyMapCacheKey>,
}

static KEY_MAP_CACHE: LazyLock<(Mutex<KeyMapCacheState>, Condvar)> =
    LazyLock::new(|| (Mutex::new(KeyMapCacheState::default()), Condvar::new()));

/// 未命中时由单个线程执行 `build` 并写回；其他并发请求等待同一结果。
/// 构建失败不缓存负结果：唤醒等待者后由下一个请求重新尝试。
fn get_or_build(
    key: &KeyMapCacheKey,
    build: impl FnOnce() -> Result<KeyMapCacheValue, String>,
) -> Result<KeyMapCacheValue, String> {
    let (lock, ready) = &*KEY_MAP_CACHE;
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(entries) = state.entries.get(key) {
            return Ok(Arc::clone(entries));
        }
        if state.building.insert(key.clone()) {
            drop(state);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(build));
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.building.remove(key);
            match result {
                Ok(result) => {
                    if let Ok(entries) = &result {
                        state.entries.insert(key.clone(), Arc::clone(entries));
                    }
                    drop(state);
                    ready.notify_all();
                    return result;
                }
                Err(payload) => {
                    drop(state);
                    ready.notify_all();
                    std::panic::resume_unwind(payload);
                }
            }
        }
        state = ready.wait(state).unwrap_or_else(|e| e.into_inner());
    }
}

/// 清理进程级 key map 缓存中**已无引擎引用**的条目（`strong_count == 1`，
/// 仅缓存自己持有）。切换/移除音色库后调用，避免旧库（含整库样本）常驻导致
/// 内存只增不减。正在使用（主引擎/预览持有 Arc）的条目不受影响。
pub fn sweep_key_map_cache() {
    let (lock, _) = &*KEY_MAP_CACHE;
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    // 保留：缓存 Arc 被外部持有（单库直接共享），或任一条目的 `inner` 被外部
    // 持有（多库合并克隆了本库条目）。两者都不满足才说明彻底没人用，可释放。
    state
        .entries
        .retain(|_, v| Arc::strong_count(v) > 1 || v.iter().any(|e| e.is_shared()));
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
    let entries = get_or_build(&key, || {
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
        Ok(built)
    })?;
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
    get_or_build(&key, || {
        let t = std::time::Instant::now();
        let built = Arc::new(sf_parser::build_key_maps(path, sample_rate, interp)?);
        eprintln!(
            "[synth] 音色库解析（未命中缓存）={:?}：{}",
            t.elapsed(),
            path.display()
        );
        Ok(built)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn concurrent_miss_builds_once_and_shares_result() {
        let key = (
            std::path::PathBuf::from("/tmp/yinhe-sf-cache-test-concurrent.sfz"),
            48_000,
            1,
        );
        let builds = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(std::sync::Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let builds = Arc::clone(&builds);
                let barrier = Arc::clone(&barrier);
                let key = key.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    get_or_build(&key, || {
                        builds.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(30));
                        Ok(Arc::new(Vec::new()))
                    })
                })
            })
            .collect();
        let mut results = Vec::new();
        for handle in handles {
            results.push(handle.join().expect("thread").expect("build"));
        }
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        assert!(results.windows(2).all(|w| Arc::ptr_eq(&w[0], &w[1])));
        let (lock, _) = &*KEY_MAP_CACHE;
        lock.lock().unwrap().entries.remove(&key);
    }

    #[test]
    fn failed_build_is_not_cached_and_can_retry() {
        let key = (
            std::path::PathBuf::from("/tmp/yinhe-sf-cache-test-failure.sfz"),
            48_000,
            1,
        );
        let first = get_or_build(&key, || Err("boom".to_string()));
        assert!(first.is_err());
        let second = get_or_build(&key, || Ok(Arc::new(Vec::new())));
        assert!(second.is_ok());
        let (lock, _) = &*KEY_MAP_CACHE;
        lock.lock().unwrap().entries.remove(&key);
    }
}
