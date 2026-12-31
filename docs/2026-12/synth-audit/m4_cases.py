#!/usr/bin/env python3
"""M4 对照用例生成：合成 SF2（稳定 1kHz 正弦 / 白噪滤波）+ MSGS 实际音色。

输出到 YINHE_AUDIT_DIR：
  - 合成音色库 *.sf2
  - MIDI 用例 <name>.mid、cases.json、meta.json
可选 --fluidsynth 同时渲染 fs_wav/ 参照（48kHz 16-bit 立体声固定增益）。
MIDI 120 BPM / PPQ 480：1 tick = 50 samples @48kHz。
"""
import argparse
import json
import math
import os
import struct
import subprocess

import numpy as np

SR = 48000


def vlq(v):
    out = [v & 0x7F]
    v >>= 7
    while v:
        out.append((v & 0x7F) | 0x80)
        v >>= 7
    return bytes(reversed(out))


def write_midi(path, events, ppq=480, bpm=120):
    """events: list of (tick, bytes) 或 (tick, bytes, order_hint)"""
    norm = []
    for i, e in enumerate(events):
        tick, msg = e[0], e[1]
        norm.append((tick, i, bytes(msg)))
    norm.sort(key=lambda x: (x[0], x[1]))
    body = bytearray()
    body += b"\x00\xff\x51\x03" + struct.pack(">I", int(60_000_000 / bpm))[1:]
    last = 0
    for tick, _, msg in norm:
        body += vlq(max(0, tick - last)) + msg
        last = tick
    body += b"\x00\xff\x2f\x00"
    open(path, "wb").write(
        b"MThd" + struct.pack(">IHHH", 6, 0, 1, ppq) + b"MTrk" + struct.pack(">I", len(body)) + bytes(body)
    )


def cc(t, controller, value, ch=0):
    return (t, [0xB0 | ch, controller & 0x7F, value & 0x7F])


def pc(t, program, ch=0):
    return (t, [0xC0 | ch, program & 0x7F])


def pb(t, val14, ch=0):
    v = max(0, min(16383, int(round(val14)) + 8192))
    return (t, [0xE0 | ch, v & 0x7F, (v >> 7) & 0x7F])


def non(t, key, vel, ch=0):
    return (t, [0x90 | ch, key & 0x7F, vel & 0x7F])


def noff(t, key, ch=0):
    return (t, [0x80 | ch, key & 0x7F, 0])


def timecents(seconds):
    if seconds <= 0:
        return -12000
    return int(round(1200.0 * math.log2(seconds)))


def write_sf2(path, *, attack_s=0.1, release_s=0.5, decay_s=0.001, sustain_cb=0,
              hold_s=0.0, wave="sine", filter_fc_cents=None, filter_q_cb=0,
              frames=2400, cycles=50, amp=0.35):
    """最小合法 SF2（INFO + sdta + pdta，单 preset 0/0，单 instrument，循环采样）。"""
    def fixed_name(s):
        b = s.encode("ascii")[:19]
        return b + b"\0" * (20 - len(b))

    def chunk(cid, body):
        out = cid + struct.pack("<I", len(body)) + body
        if len(body) % 2:
            out += b"\0"
        return out

    def list_chunk(typ, body):
        return b"LIST" + struct.pack("<I", len(body) + 4) + typ + body

    if wave == "sine":
        samples = np.sin(2 * np.pi * cycles * np.arange(frames) / frames) * amp
    elif wave == "noise":
        rng = np.random.default_rng(12345)
        samples = rng.uniform(-amp, amp, frames)
    else:
        samples = np.ones(frames) * amp
    smpl = b"".join(struct.pack("<h", int(round(v * 32767))) for v in samples)
    sdta = list_chunk(b"sdta", chunk(b"smpl", smpl))
    rec = fixed_name("tone") + struct.pack("<IIIII", 0, frames, 0, frames - 1, SR)
    rec += struct.pack("<BbHH", 60, 0, 0, 1)
    shdr = rec + (b"EOS" + b"\0" * 43)
    inst = fixed_name("inst") + struct.pack("<H", 0) + fixed_name("EOI") + struct.pack("<H", 1)

    def gen(op, amount):
        return struct.pack("<HH", op, amount & 0xFFFF)

    gens = []
    if filter_fc_cents is not None:
        gens.append(gen(8, int(round(filter_fc_cents))))  # initialFilterFc
        gens.append(gen(9, int(round(filter_q_cb))))      # initialFilterQ
    gens += [
        gen(34, timecents(attack_s)),
        gen(35, timecents(hold_s)),
        gen(36, timecents(decay_s)),
        gen(37, sustain_cb),
        gen(38, timecents(release_s)),
        gen(54, 1),  # sampleModes: loop continuous
        gen(53, 0),  # sampleID 必须最后
    ]
    igen = b"".join(gens)
    ibag = struct.pack("<HH", 0, 0) + struct.pack("<HH", len(gens), 0)
    pgen = gen(41, 0)
    pbag = struct.pack("<HH", 0, 0) + struct.pack("<HH", 1, 0)
    ph = fixed_name("preset") + struct.pack("<HHH", 0, 0, 0) + struct.pack("<III", 0, 0, 0)
    eop = fixed_name("EOP") + struct.pack("<HHH", 0, 0, 1) + struct.pack("<III", 0, 0, 0)
    phdr = ph + eop
    pdta = list_chunk(
        b"pdta",
        b"".join([
            chunk(b"phdr", phdr),
            chunk(b"pbag", pbag),
            chunk(b"pmod", b"\0" * 10),
            chunk(b"pgen", pgen),
            chunk(b"inst", inst),
            chunk(b"ibag", ibag),
            chunk(b"imod", b"\0" * 10),
            chunk(b"igen", igen),
            chunk(b"shdr", shdr),
        ]),
    )
    info = list_chunk(
        b"INFO",
        chunk(b"ifil", struct.pack("<HH", 2, 1))
        + chunk(b"isng", b"EMU8000\0")
        + chunk(b"INAM", b"m4-audit\0\0"),
    )
    sfbk = b"sfbk" + info + sdta + pdta
    open(path, "wb").write(b"RIFF" + struct.pack("<I", len(sfbk)) + sfbk)
    return path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", default=os.environ.get("YINHE_AUDIT_DIR", "/tmp/yinhe-m4-audit"))
    ap.add_argument("--msgs", default=os.environ.get("YINHE_AUDIT_SF2", "/Users/jieneng/Music/Soundfonts/MSGS.sf2"))
    ap.add_argument("--fluidsynth", action="store_true")
    args = ap.parse_args()
    d = os.path.abspath(args.dir)
    os.makedirs(d, exist_ok=True)
    meta = {}

    # 合成音色库：基础起音 2s（慢起音）、释放 1s、衰减 1s（-20dB sustain）、控制音色。
    syn_a2 = write_sf2(os.path.join(d, "syn_a2.sf2"), attack_s=2.0, release_s=1.0)
    syn_r1 = write_sf2(os.path.join(d, "syn_r1.sf2"), attack_s=0.005, release_s=1.0)
    syn_d1 = write_sf2(os.path.join(d, "syn_d1.sf2"), attack_s=0.001, decay_s=1.0,
                       sustain_cb=200, release_s=0.2)
    syn_ctrl = write_sf2(os.path.join(d, "syn_ctrl.sf2"), attack_s=0.001, release_s=0.2)
    syn_flt = write_sf2(os.path.join(d, "syn_flt.sf2"), attack_s=0.001, release_s=0.2,
                        wave="noise", filter_fc_cents=8300)

    def add(name, events, sf2, duration_s, **extra):
        write_midi(os.path.join(d, f"{name}.mid"), events)
        meta[name] = {"sf2": sf2, "duration_s": duration_s, **extra}

    # 1) CC73 扫档（基础起音 2s；长起音留足窗口）
    atk_vals = [None, 0, 32, 63, 64, 65, 72, 80, 96, 127]
    for v in atk_vals:
        ev = [pc(0, 0), cc(0, 7, 127), cc(0, 11, 127)]
        if v is not None:
            ev.append(cc(0, 73, v))
        ev.append(non(0, 60, 100))
        dur = 17.5 if (v is not None and v > 84) else 3.2 if (v is not None and v > 64) else 2.6
        if v == 127:
            dur = 18.0
        ev.append(noff(int((dur - 0.25) * 960), 60))
        add(f"atk_syn_{'unset' if v is None else v}", ev, syn_a2, dur,
            kind="attack_sweep", value=v, base_attack_s=2.0)

    # 2) 活跃 Voice 更新：起音中改 CC73 / 同值 / 仅改 CC72 / 释放中改 CC73/72
    base = [pc(0, 0), cc(0, 7, 127), cc(0, 11, 127), non(0, 60, 100)]
    add("active_attack_80", base + [cc(480, 73, 80), noff(3648, 60)], syn_a2, 4.0,
        kind="active", probe_ms=[100, 250, 500, 750, 1000, 1500, 2000, 2250, 2500, 3000])
    add("active_attack_0", base + [cc(480, 73, 0), noff(2208, 60)], syn_a2, 2.5,
        kind="active", probe_ms=[100, 250, 500, 520, 560, 700, 1000, 1500, 2000])
    add("active_repeat_64", base + [cc(480, 73, 64), noff(2688, 60)], syn_a2, 3.0,
        kind="active", probe_ms=[100, 250, 500, 750, 1000, 1500, 2000, 2250])
    add("active_attack_cc72", base + [cc(480, 72, 127), noff(2688, 60)], syn_a2, 3.0,
        kind="active", probe_ms=[100, 250, 500, 750, 1000, 1500, 2000, 2250])
    rel_base = base + [noff(2112, 60)]  # 2.2s 释放
    add("active_release_cc73", rel_base + [cc(2400, 73, 80)], syn_a2, 5.0,
        kind="active", probe_ms=[2200, 2300, 2400, 2500, 2600, 2800, 3000, 3500, 4000])
    add("active_release_cc72", rel_base + [cc(2400, 72, 127)], syn_a2, 8.0,
        kind="active", probe_ms=[2200, 2300, 2400, 2500, 2800, 3200, 4000, 5000, 6000, 7000])

    # 3) CC72 release 扫档（syn_r1 基础 release 1s，note_off 在 0.2s）
    for v in [None, 0, 32, 48, 63, 64, 80, 96, 127]:
        ev = [pc(0, 0), cc(0, 7, 127), cc(0, 11, 127)]
        if v is not None:
            ev.append(cc(0, 72, v))
        ev += [non(0, 60, 100), noff(192, 60)]
        dur = 17.0 if (v is not None and v > 88) else 3.0 if (v is not None and v > 64) else 1.2
        add(f"rel_syn_{'unset' if v is None else v}", ev, syn_r1, dur,
            kind="release_sweep", value=v)

    # 4) CC75 decay 扫档（syn_d1 基础 decay 1s，sustain -20dB）
    for v in [None, 0, 32, 48, 64, 80, 96, 127]:
        ev = [pc(0, 0), cc(0, 7, 127), cc(0, 11, 127)]
        if v is not None:
            ev.append(cc(0, 75, v))
        ev.append(non(0, 60, 100))
        dur = 17.0 if (v is not None and v > 88) else 3.5 if (v is not None and v > 64) else 1.2
        ev.append(noff(int((dur - 0.25) * 960), 60))
        add(f"dec_syn_{'unset' if v is None else v}", ev, syn_d1, dur,
            kind="decay_sweep", value=v)

    # 5) MSGS.sf2 实际音色 CC73 对照（Oboe 68 / Halo Pad 94）
    for label, prog in [("msgs_oboe68", 68), ("msgs_halo94", 94)]:
        for v in [None, 0, 32, 63, 64, 65, 72, 80, 96, 127]:
            ev = [pc(0, prog), cc(0, 7, 127), cc(0, 11, 127)]
            if v is not None:
                ev.append(cc(0, 73, v))
            ev.append(non(0, 60, 100))
            dur = 17.0 if (v is not None and v > 88) else 3.0 if (v is not None and v > 64) else 1.0
            ev.append(noff(int((dur - 0.2) * 960), 60))
            add(f"{label}_{'unset' if v is None else v}", ev, args.msgs, dur,
                kind="msgs_attack", program=prog, value=v)

    # 6) 增益 / 声像 / 停音 / 踏板 / 重置
    for ccno, tag in [(7, "cc7"), (11, "cc11")]:
        for v in [127, 100, 64, 40, 20, 0]:
            ev = [pc(0, 0), non(0, 60, 100), noff(624, 60)]
            ev.append(cc(0, 7, v if ccno == 7 else 127))
            ev.append(cc(0, 11, v if ccno == 11 else 127))
            add(f"{tag}_{v}", ev, syn_ctrl, 0.7, kind="gain_curve", cc=ccno,
                allow_silent=(v == 0))
    for v in [0, 32, 64, 96, 127]:
        ev = [pc(0, 0), cc(0, 7, 127), cc(0, 11, 127), cc(0, 10, v), non(0, 60, 100),
              noff(624, 60)]
        add(f"pan_{v}", ev, syn_ctrl, 0.7, kind="pan_curve")
    add("cc120", [pc(0, 0), non(0, 60, 100), cc(240, 120, 0), noff(480, 60)], syn_ctrl, 0.8,
        kind="rms_windows", wins={"pre": [0.05, 0.2], "after_30ms": [0.28, 0.30],
                                  "after_80ms": [0.33, 0.35], "after_150ms": [0.40, 0.42]})
    add("cc121_pitch", [pc(0, 0), cc(0, 7, 127), pb(0, 4096), non(0, 69, 100),
                        cc(288, 121, 0), noff(720, 69)], syn_ctrl, 0.9, kind="pitch_windows",
        wins={"pre": [0.08, 0.22], "post": [0.42, 0.70]})
    add("cc64_sustain", [pc(0, 0), cc(0, 64, 127), non(0, 60, 100), noff(144, 60),
                         cc(480, 64, 0)], syn_ctrl, 1.0, kind="rms_windows",
        wins={"pre": [0.03, 0.10], "held": [0.20, 0.40], "tail_after_pedal": [0.55, 0.85]})
    add("cc123_pedal", [pc(0, 0), non(0, 60, 100), cc(96, 64, 127), cc(192, 123, 0),
                        noff(480, 60), cc(672, 64, 0)], syn_ctrl, 1.1,
        kind="rms_windows", wins={"pre": [0.02, 0.08], "pedal_hold": [0.25, 0.42],
                                  "after_pedal": [0.75, 1.0]})

    # 7) CC71/74 滤波联动（噪声 + 1050Hz 初始 cutoff）
    for v in [0, 32, 64, 96, 127]:
        ev = [pc(0, 0), cc(0, 7, 127), cc(0, 74, v), non(0, 60, 100), noff(720, 60)]
        add(f"cc74_{v}", ev, syn_flt, 0.8, kind="filter_spectrum", cc=74)
    for v in [0, 64, 127]:
        ev = [pc(0, 0), cc(0, 7, 127), cc(0, 71, v), non(0, 60, 100), noff(720, 60)]
        add(f"cc71_{v}", ev, syn_flt, 0.8, kind="filter_spectrum", cc=71)

    # 8) MSGS 调制与发送（CC1/76/77/78；CC91/93 打开效果）
    for ccno, tag in [(1, "cc1"), (76, "cc76"), (77, "cc77"), (78, "cc78")]:
        for v in [0, 127]:
            ev = [pc(0, 0), cc(0, ccno, v), non(0, 69, 100), noff(480, 69)]
            add(f"{tag}_{v}", ev, args.msgs, 1.2, kind="modulation", cc=ccno)
    for ccno, tag in [(91, "cc91"), (93, "cc93")]:
        for v in [0, 127]:
            ev = [pc(0, 0), cc(0, ccno, v), non(0, 60, 100), noff(240, 60)]
            add(f"{tag}_{v}", ev, args.msgs, 1.5, kind="fx_tail", cc=ccno, nofx=False)

    json.dump(sorted(meta.keys()), open(os.path.join(d, "cases.json"), "w"))
    json.dump(meta, open(os.path.join(d, "meta.json"), "w"), ensure_ascii=False, indent=2)
    print(f"generated {len(meta)} cases in {d}")

    if args.fluidsynth:
        fs_dir = os.path.join(d, "fs_wav")
        os.makedirs(fs_dir, exist_ok=True)
        for name, m in sorted(meta.items()):
            out = os.path.join(fs_dir, f"{name}.wav")
            fx = [] if not m.get("nofx", True) else ["-R", "0", "-C", "0"]
            cmd = [
                "fluidsynth", "-ni", "-q", "-T", "wav", "-O", "s16", "-F", out,
                "-r", "48000", "-g", "1.0", *fx, m["sf2"], os.path.join(d, f"{name}.mid"),
            ]
            subprocess.run(cmd, check=True, capture_output=True)
        print(f"fluidsynth rendered {len(meta)} cases into {fs_dir}")


if __name__ == "__main__":
    main()
