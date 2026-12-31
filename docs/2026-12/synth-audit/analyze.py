import json, math, struct, wave

import os
DIR = os.environ.get("YINHE_AUDIT_DIR", "/tmp/yinhe-synth-audit")
SR = 48000
meta = json.load(open(f"{DIR}/meta.json"))

def load_fs(name):
    w = wave.open(f"{DIR}/fs_wav/{name}.wav", "rb")
    n = w.getnframes(); ch = w.getnchannels()
    raw = w.readframes(n)
    vals = struct.unpack(f"<{n*ch}h", raw)
    if ch == 2:
        return [v/32768.0 for v in vals[0::2]], [v/32768.0 for v in vals[1::2]]
    return [v/32768.0 for v in vals], [v/32768.0 for v in vals]

def load_yh(name):
    data = open(f"{DIR}/yinhe_pcm/{name}.raw", "rb").read()
    vals = struct.unpack(f"<{len(data)//4}f", data)
    return list(vals[0::2]), list(vals[1::2])

def rms_db(L, R, t0, t1):
    i0, i1 = max(0,int(t0*SR)), min(len(L), int(t1*SR))
    if i1 <= i0: return -120.0
    s = sum(L[i]*L[i] + R[i]*R[i] for i in range(i0, i1)) / ((i1-i0)*2)
    return 10*math.log10(max(s, 1e-15))

def lr_diff_db(L, R, t0, t1):
    i0, i1 = max(0,int(t0*SR)), min(len(L), int(t1*SR))
    sl = sum(L[i]*L[i] for i in range(i0,i1))/max(1,(i1-i0))
    sr = sum(R[i]*R[i] for i in range(i0,i1))/max(1,(i1-i0))
    return 10*math.log10(max(sl,1e-15)/max(sr,1e-15))

def pitch_hz(L, R, t0, t1, minf=100.0, maxf=2000.0):
    # mono mix down; normalized autocorrelation around strongest periodic lag
    i0, i1 = int(t0*SR), int(t1*SR)
    N = i1 - i0
    if N < 2048: return 0.0
    x = [(L[i]+R[i])*0.5 for i in range(i0, i1)]
    energy = sum(v*v for v in x)
    if energy < 1e-6: return 0.0
    min_lag = int(SR / maxf)
    max_lag = min(int(SR / minf), N//2 - 2)
    best_lag = min_lag
    best_c = -1.0
    # coarse scan lags
    for lag in range(min_lag, max_lag+1):
        c = 0.0
        for i in range(0, N - lag - 32, 8):  # strided correlation for speed
            c += x[i]*x[i+lag]
        if c > best_c:
            best_c = c; best_lag = lag
    # refine local neighborhood around best_lag (avoid harmonic multiples)
    # scan all lags densely in [best_lag*0.8, best_lag*1.25]
    lo = max(min_lag, int(best_lag*0.85))
    hi = min(max_lag, int(best_lag*1.15))
    bl = lo; bc = -1e30
    for lag in range(lo, hi+1):
        c = sum(x[i]*x[i+lag] for i in range(0, N - lag))
        if c > bc: bc = c; bl = lag
    # parabolic interpolation
    def corr(l):
        return sum(x[i]*x[i+l] for i in range(0, N - l))
    cm, c0, cp = corr(bl-1), corr(bl), corr(bl+1)
    denom = (cm - 2*c0 + cp)
    delta = 0.5*(cm - cp)/denom if abs(denom) > 1e-12 else 0.0
    period = bl + max(-1.0, min(1.0, delta))
    return SR / period

def freq_db(L, R, t0, t1):
    i0, i1 = int(t0*SR), int(t1*SR)
    s = sum(L[i]*L[i] + R[i]*R[i] for i in range(i0,i1))/max(1,(i1-i0))
    return 10*math.log10(max(s, 1e-15))

out = {}
for name, m in meta.items():
    fL, fR = load_fs(name)
    yL, yR = load_yh(name)
    k = m["kind"]
    if k == "cc_rms_db_rel":
        fd = [round(rms_db(fL,fR,a,b)-rms_db(fL,fR,m["wins"][0][1],m["wins"][0][2]),2) for _,a,b in m["wins"]]
        yd = [round(rms_db(yL,yR,a,b)-rms_db(yL,yR,m["wins"][0][1],m["wins"][0][2]),2) for _,a,b in m["wins"]]
        base_fs = round(rms_db(fL,fR,m["wins"][0][1],m["wins"][0][2]),2)
        base_yh = round(rms_db(yL,yR,m["wins"][0][1],m["wins"][0][2]),2)
        out[name] = {"vals": m["vals"], "fs_dB": fd, "yh_dB": yd, "base_fs_dBFS": base_fs, "base_yh_dBFS": base_yh}
    elif k == "vel_curve":
        fd = [round(rms_db(fL,fR,a,b)-rms_db(fL,fR,m["wins"][0][1],m["wins"][0][2]),2) for _,a,b in m["wins"]]
        yd = [round(rms_db(yL,yR,a,b)-rms_db(yL,yR,m["wins"][0][1],m["wins"][0][2]),2) for _,a,b in m["wins"]]
        out[name] = {"vels": m["vals"], "fs_dB_rel_vel127": fd, "yh_dB_rel_vel127": yd}
    elif k == "pan_lr_db":
        out[name] = {"pan": [v for v,_,_ in m["wins"]],
                     "fs_LR_dB": [round(lr_diff_db(fL,fR,a,b),2) for _,a,b in m["wins"]],
                     "yh_LR_dB": [round(lr_diff_db(yL,yR,a,b),2) for _,a,b in m["wins"]]}
    elif k == "pitch_hz_list":
        fp = [round(pitch_hz(fL,fR,a,b),2) for a,b in m["wins"]]
        yp = [round(pitch_hz(yL,yR,a,b),2) for a,b in m["wins"]]
        cents_f = [round(1200*math.log2(f/fp[0]),1) if f>0 else 0 for f in fp]
        cents_y = [round(1200*math.log2(y/fp[0]),1) if y>0 else 0 for y in yp]
        out[name] = {"seg":["default","PB+4096","RPN0=12(PB4096)","RPN0=12 PB8191","CC121后PB8191","RPN1+50c","RPN2+12"],
                     "fs_hz": fp, "yh_hz": yp, "fs_cents_vs_seg0": cents_f, "yh_cents_vs_seg0": cents_y}
    elif k == "fm_extent_hz":
        # measure min/max zero-crossing freq over 25ms subwindows
        res={}
        for label,(a,b),side in [("fs",m["wins"][0],fL),("fs_cc127",m["wins"][1],fL),("yh",m["wins"][0],yL),("yh_cc127",m["wins"][1],yL)]:
            i0,i1=int(a*SR),int(b*SR)
            sub=int(0.04*SR)
            freqs=[]
            for s in range(i0,i1-sub,sub//2):
                seg=side[s:s+sub]
                zc=sum(1 for j in range(1,len(seg)) if seg[j-1]<0<=seg[j])
                if zc>=4: freqs.append(zc*SR/sub)
            res[label] = [round(min(freqs),1), round(max(freqs),1)] if freqs else [0,0]
        out[name] = res
    elif k == "cc120_residue":
        base = freq_db(fL,fR,0.3,0.9); base_y = freq_db(yL,yR,0.3,0.9)
        out[name] = {
            "fs_rel_dB_at_30_80_150ms": [round(freq_db(fL,fR,1.0+t,1.0+t+0.02)-base,1) for t in (0.03,0.08,0.15)],
            "yh_rel_dB_at_30_80_150ms": [round(freq_db(yL,yR,1.0+t,1.0+t+0.02)-base_y,1) for t in (0.03,0.08,0.15)],
        }
    elif k == "rms_windows":
        out[name] = {lbl: {"fs_dB": round(rms_db(fL,fR,a,b),2), "yh_dB": round(rms_db(yL,yR,a,b),2)} for lbl,a,b in m["wins"]}

# correlations for bank/prog and same-tick order
def corr_wave(nameA, nameB, which="fs"):
    if which=="fs": aL,aR=load_fs(nameA); bL,bR=load_fs(nameB)
    else: aL,aR=load_yh(nameA); bL,bR=load_yh(nameB)
    i0,i1=int(0.1*SR),int(0.5*SR)
    a=aL[i0:i1]; b=bL[i0:i1]
    dot=sum(x*y for x,y in zip(a,b)); ea=sum(x*x for x in a); eb=sum(x*x for x in b)
    return round(dot/math.sqrt(max(ea*eb,1e-20)),4)

out["timbral_correlation"] = {
    "note": "order_note_first vs prog0_piano_ref / prog16_organ_ref 波形互相关(频谱/相位完全同序才接近1；包络同但起点不同步时看能量比)",
    "fs_order_note_first_vs_piano_corr": corr_wave("order_note_first","prog0_piano_ref","fs"),
    "fs_order_note_first_vs_organ_corr": corr_wave("order_note_first","prog16_organ_ref","fs"),
    "fs_order_pc_first_vs_organ_corr": corr_wave("order_pc_first","prog16_organ_ref","fs"),
    "yh_order_note_first_vs_piano_corr": corr_wave("order_note_first","prog0_piano_ref","yh"),
    "yh_order_note_first_vs_organ_corr": corr_wave("order_note_first","prog16_organ_ref","yh"),
    "yh_order_pc_first_vs_organ_corr": corr_wave("order_pc_first","prog16_organ_ref","yh"),
    "yh_bank8_vs_bank0_rms_diff_db": round(rms_db(*load_yh("bank8_prog16"),0.1,0.5)-rms_db(*load_yh("prog16_organ_ref"),0.1,0.5),2),
    "fs_bank8_vs_bank0_rms_diff_db": round(rms_db(*load_fs("bank8_prog16"),0.1,0.5)-rms_db(*load_fs("prog16_organ_ref"),0.1,0.5),2),
}
print(json.dumps(out, ensure_ascii=False, indent=2))
json.dump(out, open(f"{DIR}/result.json","w"), ensure_ascii=False, indent=2)
