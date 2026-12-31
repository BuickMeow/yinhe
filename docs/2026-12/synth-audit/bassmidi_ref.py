#!/usr/bin/env python3
"""BASSMIDI 2.4.x 离线参照渲染工具（macOS dylib，不 vendor 任何库）。

用法：
  BASS_DIR=/path/to/bass python3 bassmidi_ref.py \
      --manifest DIR/meta.json --out-dir DIR/bass_wav \
      [--default-sf2 font.sf2] [--pcm-only]

  # 或单个 MIDI：
  BASS_DIR=/path/to/bass python3 bassmidi_ref.py \
      --midi case.mid --sf2 font.sf2 --wav case.wav --duration-s 4

清单格式（meta.json）：{case_name: {"duration_s": 秒, "sf2": 可选音色库路径,
"nofx": 可选 bool}}。输出 48kHz 立体声 16-bit WAV，固定增益不逐档归一化。
缺少 libbass/libbassmidi 或音色库时报错退出，不静默产生空参照。
"""
import argparse
import ctypes
import hashlib
import json
import os
import struct
import sys
import wave

import numpy as np

SR = 48000
BASS_SAMPLE_FLOAT = 0x100
BASS_STREAM_DECODE = 0x200000
BASS_MIDI_NOFX = 0x2000
BASS_MIDI_FONT_EX = 0x1000000
BASS_MIDI_EVENTS_RAW = 0x10000


def _lib_name(base):
    if sys.platform == "darwin":
        return f"lib{base}.dylib"
    if sys.platform.startswith("win"):
        return f"{base}.dll"
    return f"lib{base}.so"


class BassMidi:
    """BASS + BASSMIDI 离线解码流；通过分块渲染在样本级精确注入事件。"""

    def __init__(self, sf2, libdir=None, flags=None, max_voices=1024, sample_rate=SR):
        libdir = libdir or os.environ.get("BASS_DIR", "/Users/jieneng/Documents/GitHub/mojie/bass")
        self.libdir = libdir
        self.sf2 = sf2
        self.sample_rate = sample_rate
        self.bass = ctypes.CDLL(os.path.join(libdir, _lib_name("bass")))
        self.bassmidi = ctypes.CDLL(os.path.join(libdir, _lib_name("bassmidi")))
        b, bm = self.bass, self.bassmidi
        b.BASS_Init.argtypes = [ctypes.c_int, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p, ctypes.c_void_p]
        b.BASS_Init.restype = ctypes.c_int
        b.BASS_ErrorGetCode.restype = ctypes.c_int
        b.BASS_GetVersion.restype = ctypes.c_uint32
        b.BASS_Free.restype = ctypes.c_int
        b.BASS_SetConfig.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
        b.BASS_SetConfig.restype = ctypes.c_int
        b.BASS_ChannelGetData.argtypes = [ctypes.c_uint32, ctypes.c_void_p, ctypes.c_uint32]
        b.BASS_ChannelGetData.restype = ctypes.c_uint32
        b.BASS_StreamFree.argtypes = [ctypes.c_uint32]
        b.BASS_StreamFree.restype = ctypes.c_int
        bm.BASS_MIDI_GetVersion.restype = ctypes.c_uint32
        bm.BASS_MIDI_FontInit.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
        bm.BASS_MIDI_FontInit.restype = ctypes.c_uint32
        bm.BASS_MIDI_FontFree.argtypes = [ctypes.c_uint32]
        bm.BASS_MIDI_FontFree.restype = ctypes.c_int
        bm.BASS_MIDI_StreamCreate.argtypes = [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32]
        bm.BASS_MIDI_StreamCreate.restype = ctypes.c_uint32
        bm.BASS_MIDI_StreamSetFonts.argtypes = [ctypes.c_uint32, ctypes.c_void_p, ctypes.c_uint32]
        bm.BASS_MIDI_StreamSetFonts.restype = ctypes.c_int
        bm.BASS_MIDI_StreamEvents.argtypes = [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p, ctypes.c_uint32]
        bm.BASS_MIDI_StreamEvents.restype = ctypes.c_uint32
        self.flags = (
            flags
            if flags is not None
            else BASS_SAMPLE_FLOAT | BASS_STREAM_DECODE | BASS_MIDI_NOFX
        )
        b.BASS_SetConfig(0x10401, max_voices)  # BASS_CONFIG_MIDI_VOICES
        if not b.BASS_Init(0, sample_rate, 0, None, None):
            raise RuntimeError(f"BASS_Init failed code {b.BASS_ErrorGetCode()}")
        self.font = bm.BASS_MIDI_FontInit(sf2.encode(), 0)
        if not self.font:
            raise RuntimeError(
                f"BASS_MIDI_FontInit({sf2}) failed code {b.BASS_ErrorGetCode()}"
            )
        self.bass_version = b.BASS_GetVersion()
        self.bassmidi_version = bm.BASS_MIDI_GetVersion()

    def new_stream(self, channels=2):
        h = self.bassmidi.BASS_MIDI_StreamCreate(channels, self.flags, self.sample_rate)
        if not h:
            raise RuntimeError(f"StreamCreate failed code {self.bass.BASS_ErrorGetCode()}")

        class FONTEX(ctypes.Structure):
            _fields_ = [
                ("font", ctypes.c_uint32),
                ("spreset", ctypes.c_int),
                ("sbank", ctypes.c_int),
                ("dpreset", ctypes.c_int),
                ("dbank", ctypes.c_int),
                ("dbanklsb", ctypes.c_int),
            ]

        f = FONTEX(self.font, -1, -1, -1, 0, 0)
        if not self.bassmidi.BASS_MIDI_StreamSetFonts(
            h, ctypes.byref(f), 1 | BASS_MIDI_FONT_EX
        ):
            raise RuntimeError(f"StreamSetFonts failed code {self.bass.BASS_ErrorGetCode()}")
        return h

    def render(self, h, frames):
        out = np.zeros((frames, 2), dtype=np.float32)
        got = 0
        while got < frames:
            want = frames - got
            ptr = out.ctypes.data + got * 8
            n = self.bass.BASS_ChannelGetData(h, ctypes.c_void_p(ptr), want * 8)
            if n in (0, 0xFFFFFFFF):
                raise RuntimeError(
                    f"ChannelGetData failed {n} code {self.bass.BASS_ErrorGetCode()}"
                )
            got += n // 8
        return out

    def send_raw(self, h, raw):
        n = self.bassmidi.BASS_MIDI_StreamEvents(
            h, BASS_MIDI_EVENTS_RAW, raw, len(raw)
        )
        if n != 1:
            raise RuntimeError(f"StreamEvents returned {n} for {raw.hex()}")

    def close_stream(self, h):
        self.bass.BASS_StreamFree(h)

    def close(self):
        self.bassmidi.BASS_MIDI_FontFree(self.font)
        self.bass.BASS_Free()


def render_timeline(bm, duration_samples, events, channels=2):
    h = bm.new_stream(channels)
    evs = sorted(enumerate(events), key=lambda x: (x[1][0], x[0]))
    pos = 0
    chunks = []
    for _, (t, raw) in evs:
        t = max(pos, min(duration_samples, int(t)))
        if t > pos:
            chunks.append(bm.render(h, t - pos))
            pos = t
        bm.send_raw(h, raw)
    if pos < duration_samples:
        chunks.append(bm.render(h, duration_samples - pos))
    bm.close_stream(h)
    if not chunks:
        return np.zeros((duration_samples, 2), dtype=np.float32)
    return np.concatenate(chunks, axis=0)


def read_vlq(b, p):
    v = 0
    while True:
        byte = b[p]
        p += 1
        v = (v << 7) | (byte & 0x7F)
        if not (byte & 0x80):
            return v, p


def parse_smf(path):
    """返回 [(tick, raw_channel_bytes)] 与 PPQ；仅解析标准通道消息。"""
    data = open(path, "rb").read()
    if data[:4] != b"MThd":
        raise ValueError(f"{path}: 不是 SMF（缺少 MThd）")
    hlen = struct.unpack_from(">I", data, 4)[0]
    fmt, ntrks, ppq = struct.unpack_from(">HHH", data, 8)
    pos = 8 + hlen
    events = []
    for _ in range(ntrks):
        if data[pos : pos + 4] != b"MTrk":
            raise ValueError(f"{path}: 缺少 MTrk")
        tlen = struct.unpack_from(">I", data, pos + 4)[0]
        p = pos + 8
        end = p + tlen
        tick = 0
        running = 0
        while p < end:
            delta, p = read_vlq(data, p)
            tick += delta
            status = data[p]
            if status < 0x80:
                status = running
            else:
                p += 1
                if status < 0xF0:
                    running = status
            if status == 0xFF:
                kind = data[p]
                p += 1
                ln, p = read_vlq(data, p)
                p += ln
                if kind == 0x2F:
                    break
            elif status in (0xF0, 0xF7):
                ln, p = read_vlq(data, p)
                p += ln
            elif status < 0xF0:
                hi = status & 0xF0
                d1 = data[p]
                if hi in (0xC0, 0xD0):
                    events.append((tick, bytes([status, d1])))
                    p += 1
                else:
                    d2 = data[p + 1]
                    events.append((tick, bytes([status, d1, d2])))
                    p += 2
            else:
                # system common / realtime in SMF: 跳过 0-2 字节
                p += 1
        pos = end
    return ppq, events


def smf_to_samples(path, sample_rate=SR):
    """按默认 120 BPM（tempo meta 若存在则按第一段）转换 tick 到样本。"""
    ppq, events = parse_smf(path)
    # 读取 tempo meta 以支持非默认速度；简化：扫描第一个 set_tempo
    data = open(path, "rb").read()
    bpm_us = 500000
    pos = 8 + struct.unpack_from(">I", data, 4)[0]
    ntrks = struct.unpack_from(">H", data, 10)[0]
    for _ in range(ntrks):
        tlen = struct.unpack_from(">I", data, pos + 4)[0]
        p = pos + 8
        end = p + tlen
        tick = 0
        running = 0
        while p < end:
            delta, p = read_vlq(data, p)
            tick += delta
            status = data[p]
            if status < 0x80:
                status = running
            else:
                p += 1
                if status < 0xF0:
                    running = status
            if status == 0xFF:
                kind = data[p]
                p += 1
                ln, p = read_vlq(data, p)
                if kind == 0x51 and ln == 3:
                    bpm_us = int.from_bytes(data[p : p + 3], "big")
                p += ln
                if kind == 0x2F:
                    break
            elif status in (0xF0, 0xF7):
                ln, p = read_vlq(data, p)
                p += ln
            elif status < 0xF0:
                p += 1 if (status & 0xF0) in (0xC0, 0xD0) else 2
            else:
                p += 1
        pos = end
    samples_per_tick = bpm_us / 1_000_000.0 / ppq * sample_rate
    out = []
    for tick, raw in events:
        out.append((int(round(tick * samples_per_tick)), raw))
    max_tick = max((e[0] for e in events), default=0)
    return out, int(round(max_tick * samples_per_tick))


def write_wav(path, pcm, sr=SR):
    p = np.clip(pcm, -1.0, 1.0)
    data = (p * 32767.0).round().astype("<i2")
    with wave.open(path, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(sr)
        w.writeframes(data.tobytes())


def check_wav(path, allow_silent=False):
    with wave.open(path, "rb") as w:
        if w.getnchannels() != 2 or w.getframerate() != SR or w.getsampwidth() != 2:
            raise ValueError(f"{path}: 需要 48kHz 立体声 16-bit，实际 {w.getparams()}")
        frames = w.getnframes()
        raw = np.frombuffer(w.readframes(frames), dtype="<i2")
        if raw.size == 0:
            raise ValueError(f"{path}: 空 WAV")
        if not np.isfinite(raw.astype(np.float64)).all():
            raise ValueError(f"{path}: 非法样本")
        rms = float(np.sqrt(np.mean((raw.astype(np.float64) / 32768.0) ** 2)))
        if rms < 1e-6 and not allow_silent:
            raise ValueError(f"{path}: 渲染为静音")
        return frames, round(rms, 6)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def render_case(sf2, midi_path, out_wav, duration_s, libdir=None, nofx=True, allow_silent=False):
    flags = BASS_SAMPLE_FLOAT | BASS_STREAM_DECODE | (BASS_MIDI_NOFX if nofx else 0)
    bm = BassMidi(sf2, libdir=libdir, flags=flags)
    try:
        events, _ = smf_to_samples(midi_path)
        pcm = render_timeline(bm, int(round(duration_s * SR)), events)
        write_wav(out_wav, pcm)
        frames, rms = check_wav(out_wav, allow_silent=allow_silent)
        return {
            "bass_version": f"{bm.bass_version:#x}",
            "bassmidi_version": f"{bm.bassmidi_version:#x}",
            "flags": flags,
            "frames": frames,
            "rms": rms,
            "sf2_sha256": sha256(sf2),
            "midi_sha256": sha256(midi_path),
        }
    finally:
        bm.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--manifest")
    ap.add_argument("--out-dir")
    ap.add_argument("--default-sf2")
    ap.add_argument("--midi")
    ap.add_argument("--sf2")
    ap.add_argument("--wav")
    ap.add_argument("--duration-s", type=float, default=2.0)
    ap.add_argument("--libdir")
    args = ap.parse_args()
    if args.midi:
        if not (args.sf2 and args.wav):
            ap.error("--midi 需要 --sf2 与 --wav")
        meta = render_case(args.sf2, args.midi, args.wav, args.duration_s, args.libdir)
        print(json.dumps(meta, ensure_ascii=False, indent=2))
        return
    if not (args.manifest and args.out_dir):
        ap.error("需要 --manifest/--out-dir 或 --midi/--sf2/--wav")
    meta = json.load(open(args.manifest))
    base = os.path.dirname(os.path.abspath(args.manifest))
    os.makedirs(args.out_dir, exist_ok=True)
    versions = None
    for name, m in sorted(meta.items()):
        if "duration_s" not in m:
            continue
        midi = os.path.join(base, f"{name}.mid")
        sf2 = m.get("sf2") or args.default_sf2
        if not sf2:
            raise SystemExit(f"{name}: 缺少 sf2")
        if not os.path.isabs(sf2):
            sf2 = os.path.join(base, sf2)
        out = os.path.join(args.out_dir, f"{name}.wav")
        info = render_case(
            sf2,
            midi,
            out,
            float(m["duration_s"]),
            args.libdir,
            nofx=bool(m.get("nofx", True)),
            allow_silent=bool(m.get("allow_silent", False)),
        )
        versions = (info["bass_version"], info["bassmidi_version"])
        print(f"{name}: {info['rms']:.4f} rms")
    if versions:
        with open(os.path.join(args.out_dir, "versions.json"), "w") as f:
            json.dump(
                {
                    "bass_version": versions[0],
                    "bassmidi_version": versions[1],
                    "sample_rate": SR,
                    "channels": 2,
                    "libdir": args.libdir or os.environ.get("BASS_DIR", ""),
                },
                f,
                ensure_ascii=False,
                indent=2,
            )


if __name__ == "__main__":
    main()
