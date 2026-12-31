#!/usr/bin/env python3
"""M4 对照分析：比较 BASSMIDI / Yinhe / FluidSynth 渲染结果。

读取 YINHE_AUDIT_DIR/meta.json、bass_wav/、yinhe_pcm/*.raw（及可选 fs_wav/）。
误差口径在脚本中固定：
- 时间（t10/t50/t90、release -20/-40/-60dB）：BASS 与 Yinhe 的绝对差
  <= max(5 ms, 8% 基准时间)，且双方都达到阈值才记 matched；未达到记 missing。
- 曲线相对 dB：最大差 <= 0.5 dB；声像 L/R 差 <= 0.5 dB。
- 活跃 Voice 归一化包络（按自身稳态峰值）：逐探针点最大差 <= 0.03。
- 调制/滤波/发送只比较方向与相对变化，差值超出阈值记 diff。
"""
import argparse
import json
import math
import os
import wave

import numpy as np

SR = 48000


def load_wav(path):
    with wave.open(path, "rb") as w:
        ch = w.getnchannels()
        raw = np.frombuffer(w.readframes(w.getnframes()), dtype="<i2").astype(np.float32) / 32768.0
        a = raw.reshape(-1, ch)
        if ch == 1:
            a = np.repeat(a, 2, axis=1)
        return a[:, :2]


def load_raw(path):
    a = np.fromfile(path, dtype="<f4")
    return a.reshape(-1, 2)


def rms_db(x, t0, t1):
    i0, i1 = max(0, int(t0 * SR)), min(len(x), int(t1 * SR))
    if i1 <= i0:
        return -150.0
    s = float(np.mean(x[i0:i1].astype(np.float64) ** 2))
    return round(10 * math.log10(max(s, 1e-15)), 2)


def lr_diff_db(x, t0, t1):
    i0, i1 = max(0, int(t0 * SR)), min(len(x), int(t1 * SR))
    if i1 <= i0:
        return 0.0
    l = float(np.mean(x[i0:i1, 0].astype(np.float64) ** 2))
    r = float(np.mean(x[i0:i1, 1].astype(np.float64) ** 2))
    return round(10 * math.log10(max(l, 1e-15) / max(r, 1e-15)), 2)


def envelope(x, win_ms=1.0):
    mono = (x[:, 0].astype(np.float64) + x[:, 1].astype(np.float64)) * 0.5
    win = max(1, int(SR * win_ms / 1000))
    n = len(mono) // win
    if n == 0:
        return np.zeros(1), win_ms
    rms = np.sqrt(np.mean(mono[: n * win].reshape(n, win) ** 2, axis=1))
    return rms, win_ms


def first_ms(env, win_ms, th):
    idx = np.where(env >= th)[0]
    return None if len(idx) == 0 else round((int(idx[0]) + 1) * win_ms, 2)


def attack_metrics(x, probe_ms=None):
    env, w = envelope(x, 1.0)
    peak = float(env.max()) if len(env) else 0.0
    peak_db = round(20 * math.log10(max(peak, 1e-9)), 2)
    out = {
        "peak_dbfs": peak_db,
        "silent": peak < 1e-7,
    }
    if peak < 1e-7:
        return out
    norm = env / peak
    out["t10_ms"] = first_ms(norm, w, 0.1)
    out["t50_ms"] = first_ms(norm, w, 0.5)
    out["t90_ms"] = first_ms(norm, w, 0.9)
    out["t99_ms"] = first_ms(norm, w, 0.99)
    out["reached_90"] = out["t90_ms"] is not None
    out["peak_time_ms"] = round((int(np.argmax(norm)) + 1) * w, 2)
    if probe_ms:
        vals = {}
        for ms in probe_ms:
            i = min(len(norm) - 1, max(0, int(ms / w) - 1))
            vals[str(ms)] = round(float(norm[i]), 4)
        out["probe_norm"] = vals
    return out


def release_metrics(x, off_ms=200.0):
    env, w = envelope(x, 2.0)
    peak = float(env[: int(off_ms / w)].max()) if len(env) else 0.0
    if peak < 1e-7:
        return {"silent": True, "peak_dbfs": -150}
    base_idx = int(off_ms / w)
    post = env[base_idx:]
    db = 20 * np.log10(np.maximum(post, 1e-12) / peak)
    out = {"peak_dbfs": round(20 * math.log10(peak), 2), "silent": False}
    for th in (-20, -40, -60):
        idx = np.where(db <= th)[0]
        out[f"t_minus_{abs(th)}db_ms"] = None if len(idx) == 0 else round((int(idx[0]) + 1) * w, 2)
    return out


def decay_metrics(x):
    env, w = envelope(x, 2.0)
    peak = float(env.max()) if len(env) else 0.0
    if peak < 1e-7:
        return {"silent": True, "peak_dbfs": -150}
    sustain = float(env[-500:].mean()) if len(env) > 500 else float(env[-1])
    peak_db = 20 * math.log10(peak)
    sus_db_rel = 20 * math.log10(max(sustain / peak, 1e-12))
    db = 20 * np.log10(np.maximum(env, 1e-12) / peak)
    idx = np.where(db <= sus_db_rel + 1.0)[0]
    out = {
        "peak_dbfs": round(peak_db, 2),
        "sustain_rel_db": round(sus_db_rel, 2),
        "t_sustain_plus1_ms": None if len(idx) == 0 else round((int(idx[0]) + 1) * w, 2),
        "silent": False,
    }
    for th in (-10, -19.5):
        idx = np.where(db <= th)[0]
        out[f"t_{abs(th)}db_ms"] = None if len(idx) == 0 else round((int(idx[0]) + 1) * w, 2)
    return out


def pitch_hz(x, t0, t1, fmin=80.0, fmax=2000.0):
    i0, i1 = int(t0 * SR), int(t1 * SR)
    seg = (x[i0:i1, 0] + x[i0:i1, 1]).astype(np.float64) * 0.5
    if len(seg) < 512 or np.sum(seg * seg) < 1e-8:
        return 0.0
    nfft = 1 << int(math.ceil(math.log2(len(seg) * 4)))
    spec = np.abs(np.fft.rfft(seg * np.hanning(len(seg)), nfft))
    freqs = np.fft.rfftfreq(nfft, 1.0 / SR)
    band = (freqs >= fmin) & (freqs <= fmax)
    if not np.any(band):
        return 0.0
    k = np.argmax(spec[band])
    freqs_b = freqs[band]
    if 0 < k < len(spec[band]) - 1:
        a, b, c = np.log(spec[band][k - 1] + 1e-12), np.log(spec[band][k] + 1e-12), np.log(spec[band][k + 1] + 1e-12)
        den = a - 2 * b + c
        delta = 0.5 * (a - c) / den if abs(den) > 1e-12 else 0.0
        delta = max(-0.5, min(0.5, delta))
        return float(freqs_b[k] + delta * (freqs_b[1] - freqs_b[0]))
    return float(freqs_b[k])


def spectral_stats(x, t0, t1):
    i0, i1 = int(t0 * SR), int(t1 * SR)
    seg = (x[i0:i1, 0] + x[i0:i1, 1]).astype(np.float64) * 0.5
    if len(seg) < 512:
        return {"centroid_hz": 0.0, "hf_ratio_db": -150.0, "rms_db": -150.0}
    seg = seg * np.hanning(len(seg))
    spec = np.abs(np.fft.rfft(seg)) ** 2
    freqs = np.fft.rfftfreq(len(seg), 1.0 / SR)
    tot = float(spec.sum()) + 1e-20
    centroid = float((freqs * spec).sum() / tot)
    hf = float(spec[freqs >= 1000].sum()) / tot
    return {
        "centroid_hz": round(centroid, 1),
        "hf_ratio_db": round(10 * math.log10(max(hf, 1e-15)), 2),
        "rms_db": rms_db(x, t0, t1),
    }


def load_case(d, name):
    res = {}
    bp = os.path.join(d, "bass_wav", f"{name}.wav")
    if os.path.exists(bp):
        res["bass"] = load_wav(bp)
    yp = os.path.join(d, "yinhe_pcm", f"{name}.raw")
    if os.path.exists(yp):
        res["yinhe"] = load_raw(yp)
    fp = os.path.join(d, "fs_wav", f"{name}.wav")
    if os.path.exists(fp):
        res["fs"] = load_wav(fp)
    return res


def close_time(a, b, rel=0.08, floor=5.0):
    if a is None or b is None:
        return "missing"
    return "matched" if abs(a - b) <= max(floor, rel * max(a, b)) else "diff"


def analyze_case(name, m, d):
    data = load_case(d, name)
    kind = m.get("kind", "")
    eng = [k for k in ("bass", "yinhe", "fs") if k in data]
    out = {"kind": kind, "engines": eng, "value": m.get("value")}
    if kind in ("attack_sweep", "msgs_attack"):
        metrics = {k: attack_metrics(data[k]) for k in eng}
        out["metrics"] = metrics
        b, y = metrics.get("bass"), metrics.get("yinhe")
        if b and y and not b.get("silent") and not y.get("silent"):
            st_t50 = close_time(y.get("t50_ms"), b.get("t50_ms"))
            st_t90 = close_time(y.get("t90_ms"), b.get("t90_ms"))
            out["status"] = "matched" if st_t50 == "matched" and st_t90 == "matched" else (
                "missing" if "missing" in (st_t50, st_t90) else "diff"
            )
            out["delta"] = {
                "t50_ms": None if y.get("t50_ms") is None or b.get("t50_ms") is None else round(y["t50_ms"] - b["t50_ms"], 2),
                "t90_ms": None if y.get("t90_ms") is None or b.get("t90_ms") is None else round(y["t90_ms"] - b["t90_ms"], 2),
            }
        else:
            out["status"] = "missing_or_silent"
    elif kind == "active":
        probe = m.get("probe_ms")
        metrics = {k: attack_metrics(data[k], probe) for k in eng}
        out["metrics"] = metrics
        b, y = metrics.get("bass"), metrics.get("yinhe")
        if b and y and "probe_norm" in b and "probe_norm" in y:
            diffs = {k: round(abs(b["probe_norm"][k] - y["probe_norm"][k]), 4) for k in b["probe_norm"]}
            maxd = max(diffs.values()) if diffs else 0.0
            out["probe_diffs"] = diffs
            out["max_diff"] = maxd
            out["status"] = "matched" if maxd <= 0.03 else "diff"
        else:
            out["status"] = "missing_or_silent"
    elif kind == "release_sweep":
        metrics = {k: release_metrics(data[k], 200.0) for k in eng}
        out["metrics"] = metrics
        b, y = metrics.get("bass"), metrics.get("yinhe")
        if b and y and not b.get("silent") and not y.get("silent"):
            sts = [close_time(y.get(f"t_minus_{n}db_ms"), b.get(f"t_minus_{n}db_ms")) for n in (20, 40, 60)]
            out["status"] = "matched" if all(s == "matched" for s in sts) else (
                "missing" if "missing" in sts else "diff"
            )
            out["delta"] = {n: None if y.get(f"t_minus_{n}db_ms") is None or b.get(f"t_minus_{n}db_ms") is None
                            else round(y[f"t_minus_{n}db_ms"] - b[f"t_minus_{n}db_ms"], 2)
                            for n in (20, 40, 60)}
        else:
            out["status"] = "missing_or_silent"
    elif kind == "decay_sweep":
        metrics = {k: decay_metrics(data[k]) for k in eng}
        out["metrics"] = metrics
        b, y = metrics.get("bass"), metrics.get("yinhe")
        if b and y and not b.get("silent") and not y.get("silent"):
            st = close_time(y.get("t_sustain_plus1_ms"), b.get("t_sustain_plus1_ms"))
            out["status"] = st
            out["delta_ms"] = None if y.get("t_sustain_plus1_ms") is None or b.get("t_sustain_plus1_ms") is None \
                else round(y["t_sustain_plus1_ms"] - b["t_sustain_plus1_ms"], 2)
        else:
            out["status"] = "missing_or_silent"
    elif kind == "gain_curve":
        metrics = {}
        for k in eng:
            metrics[k] = rms_db(data[k], 0.25, 0.55)
        out["rms_dbfs"] = metrics
        out["status"] = "group"  # 按组比较相对曲线
    elif kind == "pan_curve":
        out["lr_db"] = {k: lr_diff_db(data[k], 0.25, 0.55) for k in eng}
        out["rms_dbfs"] = {k: rms_db(data[k], 0.25, 0.55) for k in eng}
        out["status"] = "group"
    elif kind == "rms_windows":
        wins = m["wins"]
        metrics = {k: {lbl: rms_db(data[k], a, b) for lbl, (a, b) in wins.items()} for k in eng}
        out["metrics"] = metrics
        b, y = metrics.get("bass"), metrics.get("yinhe")
        if b and y:
            # 固定增益基准差通过相对第一个窗口归一化比较；不抹掉窗口间相对变化。
            labels = list(wins.keys())
            first = labels[0]
            rel = {}
            for eng_name, mm in (("bass", b), ("yinhe", y)):
                rel[eng_name] = {
                    lbl: 0.0 if mm[lbl] <= -90 else round(mm[lbl] - mm[first], 2)
                    for lbl in labels
                }
            diffs = {}
            for lbl in labels[1:]:
                bv, yv = rel["bass"][lbl], rel["yinhe"][lbl]
                if b[lbl] <= -90 and y[lbl] <= -90:
                    diffs[lbl] = 0.0
                else:
                    diffs[lbl] = round(abs(bv - yv), 2)
            out["rel_db_vs_first"] = rel
            out["window_diffs_db"] = diffs
            out["status"] = "matched" if diffs and max(diffs.values()) <= 1.0 else "diff"
        else:
            out["status"] = "missing"
    elif kind == "pitch_windows":
        wins = m["wins"]
        metrics = {}
        for k in eng:
            f = {lbl: round(pitch_hz(data[k], a, b), 2) for lbl, (a, b) in wins.items()}
            cents = None
            if f.get("pre", 0) > 0 and f.get("post", 0) > 0:
                cents = round(1200 * math.log2(f["post"] / f["pre"]), 1)
            metrics[k] = {"hz": f, "post_vs_pre_cents": cents}
        out["metrics"] = metrics
        b, y = metrics.get("bass"), metrics.get("yinhe")
        if b and y and b.get("post_vs_pre_cents") is not None and y.get("post_vs_pre_cents") is not None:
            out["status"] = "matched" if abs(b["post_vs_pre_cents"] - y["post_vs_pre_cents"]) <= 20 else "diff"
        else:
            out["status"] = "missing"
    elif kind == "filter_spectrum":
        stats = {k: spectral_stats(data[k], 0.25, 0.6) for k in eng}
        out["metrics"] = stats
        out["status"] = "group"
    elif kind == "modulation":
        # 统计调制深度：基频附近的谱展开宽度与主要频偏范围
        res = {}
        for k in eng:
            x = data[k]
            # 25ms 窗主频序列的 min/max
            fs = []
            for t in np.arange(0.15, 0.55, 0.025):
                f = pitch_hz(x, float(t), float(t + 0.025), fmin=200, fmax=1200)
                if f > 0:
                    fs.append(f)
            res[k] = {
                "freq_min": round(min(fs), 1) if fs else 0,
                "freq_max": round(max(fs), 1) if fs else 0,
                "extent_hz": round(max(fs) - min(fs), 1) if fs else 0,
                "spectral_centroid": spectral_stats(x, 0.15, 0.55)["centroid_hz"],
            }
        out["metrics"] = res
        out["status"] = "group"
    elif kind == "fx_tail":
        metrics = {}
        for k in eng:
            x = data[k]
            metrics[k] = {
                "body_dbfs": rms_db(x, 0.05, 0.25),
                "tail_300_1000ms_dbfs": rms_db(x, 0.55, 1.25),
            }
        out["metrics"] = metrics
        out["status"] = "group"
    else:
        out["status"] = "unknown_kind"
    return out


def summarize_group(name, items, key_path, tol):
    """对扫档组比较组内相对曲线（不要逐档归一化）。"""
    vals = []
    for it in items:
        vals.append((it.get("value"), it["metrics"][key_path] if key_path else it.get("rms_dbfs")))
    return vals


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", default=os.environ.get("YINHE_AUDIT_DIR", "/tmp/yinhe-m4-audit"))
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    d = os.path.abspath(args.dir)
    meta = json.load(open(os.path.join(d, "meta.json")))
    results = {}
    for name, m in sorted(meta.items()):
        if not m.get("kind"):
            continue
        results[name] = analyze_case(name, m, d)

    # 组级比较：增益/声像相对曲线、滤波扫档、调制、发送
    groups = {}
    for ccno in (7, 11):
        key = "cc7" if ccno == 7 else "cc11"
        names = [f"{key}_{v}" for v in (127, 100, 64, 40, 20, 0) if f"{key}_{v}" in results]
        if names:
            rel = {}
            for eng in ("bass", "yinhe", "fs"):
                if all(eng in results[n]["rms_dbfs"] for n in names):
                    base = results[names[0]]["rms_dbfs"][eng]
                    rel[eng] = [round(results[n]["rms_dbfs"][eng] - base, 2) for n in names]
            diffs = []
            if "bass" in rel and "yinhe" in rel:
                diffs = [round(abs(a - b), 2) for a, b in zip(rel["bass"], rel["yinhe"]) if a > -90 or b > -90]
            groups[key] = {"rel_db_127_to_0": rel, "diffs_db": diffs,
                           "status": "matched" if diffs and max(diffs) <= 0.5 else "diff"}
    pan_names = [f"pan_{v}" for v in (0, 32, 64, 96, 127) if f"pan_{v}" in results]
    if pan_names:
        lr = {}
        for eng in ("bass", "yinhe", "fs"):
            if all(eng in results[n]["lr_db"] for n in pan_names):
                lr[eng] = [results[n]["lr_db"][eng] for n in pan_names]
        diffs = []
        if "bass" in lr and "yinhe" in lr:
            # 极端 pan 只比较方向（有限 dB 差异巨大）
            for i, v in enumerate((0, 32, 64, 96, 127)):
                b, y = lr["bass"][i], lr["yinhe"][i]
                if v in (32, 64, 96):
                    diffs.append(round(abs(b - y), 2))
                elif (b > 0) != (y > 0):
                    diffs.append(999.0)
        groups["pan"] = {"lr_db": lr, "diffs_db": diffs,
                         "status": "matched" if diffs and max(diffs) <= 0.5 else "diff"}
    for ccno, key, vals in ((74, "cc74", (0, 32, 64, 96, 127)), (71, "cc71", (0, 64, 127))):
        names = [f"{key}_{v}" for v in vals if f"{key}_{v}" in results]
        if names:
            cent = {eng: [results[n]["metrics"][eng]["centroid_hz"] for n in names]
                    for eng in ("bass", "yinhe", "fs") if all(eng in results[n]["metrics"] for n in names)}
            # 仅比较方向（单调）；具体算法差异记入数值
            def monotonic(xs):
                return all(xs[i] <= xs[i + 1] for i in range(len(xs) - 1)) or all(xs[i] >= xs[i + 1] for i in range(len(xs) - 1))
            same_dir = True
            if "bass" in cent and "yinhe" in cent:
                if cent["bass"][-1] > cent["bass"][0]:
                    same_dir = cent["yinhe"][-1] > cent["yinhe"][0]
                else:
                    same_dir = cent["yinhe"][-1] < cent["yinhe"][0]
            groups[key] = {"centroid_hz": cent, "direction_same": same_dir,
                           "status": "matched_direction" if same_dir else "diff"}
    for key, ccno in (("cc1", 1), ("cc76", 76), ("cc77", 77), ("cc78", 78)):
        a, b = f"{key}_0", f"{key}_127"
        if a in results and b in results:
            ex = {eng: results[b]["metrics"][eng]["extent_hz"] - results[a]["metrics"][eng]["extent_hz"]
                  for eng in ("bass", "yinhe", "fs")
                  if eng in results[a]["metrics"] and eng in results[b]["metrics"]}
            groups[key] = {"extent_delta_127_minus_0_hz": ex,
                           "status": "observed"}
    for key, ccno in (("cc91", 91), ("cc93", 93)):
        a, b = f"{key}_0", f"{key}_127"
        if a in results and b in results:
            tail = {eng: results[b]["metrics"][eng]["tail_300_1000ms_dbfs"] - results[a]["metrics"][eng]["tail_300_1000ms_dbfs"]
                    for eng in ("bass", "yinhe", "fs")
                    if eng in results[a]["metrics"] and eng in results[b]["metrics"]}
            groups[key] = {"tail_127_minus_0_db": tail, "status": "observed"}

    summary = {"cases": results, "groups": groups}
    outp = args.out or os.path.join(d, "m4_result.json")
    json.dump(summary, open(outp, "w"), ensure_ascii=False, indent=2)

    # 简表
    for name, r in results.items():
        if r["kind"] in ("attack_sweep", "msgs_attack", "active", "release_sweep", "decay_sweep", "rms_windows", "pitch_windows"):
            delta = r.get("delta_ms") if "delta_ms" in r else r.get("delta")
            print(f"{name:28s} {r['kind']:15s} v={str(r.get('value')):>5s} {r['status']:12s} {delta}")
    for key, g in groups.items():
        print(f"[group] {key:8s} {g['status']:16s} { {k: v for k, v in g.items() if k != 'status'} }")
    print("wrote", outp)


if __name__ == "__main__":
    main()
