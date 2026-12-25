//! 音频架构调查探针：多个 CpuSynth 实例的音色共享、内存与线程增量。
//!
//! 运行：
//!   cargo run --release -p yinhe-audio --example lifecycle_probe -- [sfz]

use std::sync::Arc;
use std::time::Instant;

use yinhe_audio::synth::CpuSynth;
use yinhe_types::Interpolation;

const STARRY_SFZ: &str = "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz";

fn getrusage_stats() -> (f64, f64, f64) {
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) != 0 {
            return (0.0, 0.0, 0.0);
        }
        let user = ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6;
        let sys = ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6;
        let maxrss = if cfg!(target_os = "macos") {
            ru.ru_maxrss as f64 / (1024.0 * 1024.0)
        } else {
            ru.ru_maxrss as f64 / 1024.0
        };
        (user, sys, maxrss)
    }
}

fn current_rss_mb() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|kb| kb / 1024.0)
        .unwrap_or(0.0)
}

fn thread_count() -> usize {
    let out = std::process::Command::new("ps")
        .args(["-M", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| {
            s.lines()
                .filter(|l| !l.trim().is_empty())
                .count()
                .saturating_sub(1)
        })
        .unwrap_or(0)
}

fn new_synth() -> CpuSynth {
    let mut cs = CpuSynth::new(48_000);
    cs.set_interpolation(Interpolation::Linear.code());
    cs
}

fn load(synth: &mut CpuSynth, path: &str) -> Result<(), String> {
    let denses: Vec<u32> = (0..16).collect();
    synth.load_dense_soundfonts_many(&denses, std::slice::from_ref(&path.into()))
}

fn snapshot(label: &str) {
    let (_, _, maxrss) = getrusage_stats();
    println!(
        "{label}: rss_now_mb={:.1} maxrss_mb={:.1} threads={}",
        current_rss_mb(),
        maxrss,
        thread_count()
    );
}

fn main() {
    let sf = std::env::args()
        .nth(1)
        .unwrap_or_else(|| STARRY_SFZ.to_string());
    snapshot("baseline");
    let t0 = Instant::now();
    let mut s1 = new_synth();
    snapshot("after_new_synth_1");
    load(&mut s1, &sf).expect("load soundfont #1");
    let load1_ms = t0.elapsed().as_secs_f64() * 1000.0;
    snapshot("after_load_1");

    let t1 = Instant::now();
    let mut s2 = new_synth();
    load(&mut s2, &sf).expect("load soundfont #2");
    let load2_ms = t1.elapsed().as_secs_f64() * 1000.0;
    snapshot("after_load_2");

    let t2 = Instant::now();
    let mut s3 = new_synth();
    load(&mut s3, &sf).expect("load soundfont #3");
    let load3_ms = t2.elapsed().as_secs_f64() * 1000.0;
    snapshot("after_load_3");

    let m1 = s1.dense_key_map(0).expect("map1");
    let m2 = s2.dense_key_map(0).expect("map2");
    let m3 = s3.dense_key_map(0).expect("map3");
    let shared_12 = Arc::ptr_eq(&m1, &m2);
    let shared_13 = Arc::ptr_eq(&m1, &m3);
    let entries = m1.len();
    let sample_arc_shared = m1
        .iter()
        .find_map(|e| {
            e.map()
                .iter()
                .flatten()
                .next()
                .map(|k| Arc::clone(&k.sample_data))
        })
        .zip(m2.iter().find_map(|e| {
            e.map()
                .iter()
                .flatten()
                .next()
                .map(|k| Arc::clone(&k.sample_data))
        }))
        .is_some_and(|(a, b)| Arc::ptr_eq(&a, &b));
    println!(
        "keymap_loaded_entries={entries} keymap_arc_shared(1,2)={shared_12} (1,3)={shared_13} sample_arc_shared={sample_arc_shared} load_ms=({load1_ms:.1},{load2_ms:.1},{load3_ms:.1})"
    );
    let max_voices = yinhe_types::DEFAULT_MAX_VOICES;
    println!(
        "voice_storage: max_voices={max_voices} CpuVoice≈400B(source comment) => ~{:.1} MB/instance at full polyphony",
        max_voices as f64 * 400.0 / (1024.0 * 1024.0)
    );
    drop(s2);
    drop(s3);
    snapshot("after_drop_2_3");

    // 共享池路径：主引擎的多个 CpuSynth 传入同一个 Arc<ThreadPool>，不新增线程。
    let shared = yinhe_audio::synth::build_render_pool();
    snapshot("after_build_shared_pool");
    let _s4 = CpuSynth::new_with_pool(48_000, shared.clone());
    let _s5 = CpuSynth::new_with_pool(48_000, shared);
    snapshot("after_two_shared_pool_synths");
}
