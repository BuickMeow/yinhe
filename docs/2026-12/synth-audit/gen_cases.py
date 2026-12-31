import json, os, struct, subprocess, wave

import os as _os
DIR = _os.environ.get("YINHE_AUDIT_DIR", "/tmp/yinhe-synth-audit")
SF2 = _os.environ.get("YINHE_AUDIT_SF2", "/Users/jieneng/Music/Soundfonts/MSGS.sf2")
os.makedirs(DIR, exist_ok=True)

def vlq(v):
    out = [v & 0x7F]; v >>= 7
    while v: out.append((v & 0x7F) | 0x80); v >>= 7
    return bytes(reversed(out))

def write_midi(name, events, ppq=480, bpm=120):
    # events: list of (tick, bytes_without_dt, order_hint) -> sort by tick stable
    events = sorted(enumerate(events), key=lambda x: (x[1][0], x[0]))
    body = bytearray()
    body += b"\x00\xff\x51\x03" + struct.pack(">I", int(60000000 / bpm))[1:]
    last = 0
    for _, (tick, msg) in events:
        body += vlq(max(0, tick - last)) + bytes(msg)
        last = tick
    body += b"\x00\xff\x2f\x00"
    header = b"MThd" + struct.pack(">IHHH", 6, 0, 1, ppq)
    trk = b"MTrk" + struct.pack(">I", len(body)) + bytes(body)
    open(f"{DIR}/{name}.mid", "wb").write(header + trk)

def cc(t, c, v, ch=0): return (t, [0xB0 | ch, c, v])
def pb(t, val14, ch=0):  # -8192..8191
    v = int(round(val14)) + 8192; v = max(0, min(16383, v))
    return (t, [0xE0 | ch, v & 0x7F, (v >> 7) & 0x7F])
def pc(t, p, ch=0): return (t, [0xC0 | ch, p])
def non(t, key, vel, ch=0): return (t, [0x90 | ch, key, vel])
def noff(t, key, ch=0): return (t, [0x80 | ch, key, 0])
def rpn(t, param, raw, ch=0):
    if param == 2:
        return [cc(t, 101, 0, ch), cc(t, 100, 2, ch), cc(t, 6, raw & 0x7F, ch)]
    return [cc(t, 101, 0, ch), cc(t, 100, param, ch), cc(t, 6, (raw >> 7) & 0x7F, ch), cc(t, 38, raw & 0x7F, ch)]

meta = {}

# 1 CC7 curve
ev=[]; wins=[]
vals=[127,100,64,40,20]
for i,v in enumerate(vals):
    t=i*960; ev += [cc(t,11,127), cc(t,7,v), non(t,60,100)]
    wins.append((v, (t/960.0)+0.2, (t/960.0)+0.65))
    ev.append(noff(t+700,60))
write_midi("cc7_curve", ev); meta["cc7_curve"]={"kind":"cc_rms_db_rel","vals":vals,"wins":wins,"rel_first":True}

# 2 CC11 curve
ev=[]; wins=[]
for i,v in enumerate(vals):
    t=i*960; ev += [cc(t,7,100), cc(t,11,v), non(t,60,100)]
    wins.append((v, (t/960.0)+0.2, (t/960.0)+0.65))
    ev.append(noff(t+700,60))
write_midi("cc11_curve", ev); meta["cc11_curve"]={"kind":"cc_rms_db_rel","vals":vals,"wins":wins,"rel_first":True}

# 3 Velocity curve
ev=[]; wins=[]
for i,v in enumerate([127,100,64,40,20]):
    t=i*960; ev += [cc(t,7,127), cc(t,11,127), non(t,60,v)]
    wins.append((v, (t/960.0)+0.2, (t/960.0)+0.65))
    ev.append(noff(t+700,60))
write_midi("vel_curve", ev); meta["vel_curve"]={"kind":"vel_curve","vals":[127,100,64,40,20],"wins":wins}

# 4 Pan curve
ev=[]; wins=[]
for i,v in enumerate([0,32,64,96,127]):
    t=i*960; ev += [cc(t,7,100), cc(t,11,127), cc(t,10,v), non(t,64,100)]
    wins.append((v, (t/960.0)+0.2, (t/960.0)+0.65))
    ev.append(noff(t+700,64))
write_midi("pan_curve", ev); meta["pan_curve"]={"kind":"pan_lr_db","wins":wins}

# 5 Pitch / RPN / CC121
# 0: default PB=0; 1: PB half (+4096); 2: RPN0=12 semis + PB+8191; 3: CC121 while PB high; 4: RPN1 +50 cents; 5: RPN2 +12
ev=[non(0,69,100)]
for t in [0]: pass
ev += [pb(480, 4096)]
# extend note? use repeated notes each 1s
ev=[non(0,69,100), noff(400,69)]
ev += [pb(0,0), non(960,69,100), noff(1360,69)]                     # seg0 center
ev += [pb(1920, 4096), non(1920,69,100), noff(2320,69)]             # seg1 PB +4096 (2 semis -> +100 cents)
ev += rpn(2880, 0, 12*128) + [non(2880,69,100), noff(3280,69)]      # seg2 RPN0=12 (PB currently 4096 -> +6 semis!)
ev += [pb(3840, 8191), non(3840,69,100), noff(4240,69)]             # seg3 PB max with RPN0=12 -> +12 semis
ev += [cc(4800,121,0), non(4800,69,100), noff(5200,69)]             # seg4 after CC121 while PB=8191
ev += rpn(5760, 1, 8192 + 4096) + [non(5760,69,100), noff(6160,69)] # seg5 RPN1 +50 cents
ev += rpn(6720, 2, 76) + [non(6720,69,100), noff(7120,69)]          # seg6 RPN2 +12 semis
write_midi("pitch_rpn", ev)
meta["pitch_rpn"]={"kind":"pitch_cents","wins":[440.0, 0.45, 1.45, 2.45, 3.45, 4.45, 5.45, 6.45][:0]}
meta["pitch_rpn"]={"kind":"pitch_hz_list","wins":[(t/960.0+0.08, t/960.0+0.38) for t in [0,960,1920,2880,3840,4800,5760,6720]]}

# 6 Mod wheel CC1 depth on MSGS.sf2 (CC1=0 vs 127)
ev=[cc(0,1,0), non(0,69,100), noff(900,69), cc(1920,1,127), non(1920,69,100), noff(2820,69)]
write_midi("mod_wheel", ev); meta["mod_wheel"]={"kind":"fm_extent_hz","wins":[(0.1,0.8),(2.1,2.7)],"target_hz":440.0}

# 7 CC120
ev=[non(0,69,100), cc(480,120,0), noff(960,69)]  # 1.0s -> CC120
write_midi("cc120_off", ev); meta["cc120_off"]={"kind":"cc120_residue","t_off":1.0}

# 8 CC123 with pedal
ev=[non(0,60,100), cc(192,64,127), cc(384,123,0), cc(960,64,0), noff(1200,60)]
write_midi("cc123_pedal", ev); meta["cc123_pedal"]={"kind":"rms_windows","wins":[("pre",0.05,0.18),("pedal_hold",0.45,0.85),("after_pedal",1.1,1.3)]}

# 9 Same-tick PC order on CH0: first establish PC=0 (Organ? prog 0 piano) then switch to PC=16 bank 0 (Organ 1)
# order A: PC then NoteOn; order B: NoteOn then PC on wire
for name, pc_first in [("order_pc_first", True), ("order_note_first", False)]:
    if pc_first:
        ev=[pc(0,16), cc(0,0,0), non(0,60,100), noff(700,60)]
    else:
        ev=[non(0,60,100), pc(0,16), cc(0,0,0), noff(700,60)]
    write_midi(name, ev)
    meta[name]={"kind":"rms_windows","wins":[("body",0.1,0.5)]}
ev=[pc(0,16), cc(0,0,0), non(0,60,100), noff(700,60)]
write_midi("prog16_organ_ref", ev); meta["prog16_organ_ref"]={"kind":"rms_windows","wins":[("body",0.1,0.5)]}
ev=[pc(0,0), cc(0,0,0), non(0,60,100), noff(700,60)]
write_midi("prog0_piano_ref", ev); meta["prog0_piano_ref"]={"kind":"rms_windows","wins":[("body",0.1,0.5)]}

# 10 General Serum short slice render for later, and bank variation selection (CC0=8 prog=16 Detuned Organ vs CC0=0 prog=16 Organ 1)
ev=[cc(0,0,8), pc(0,16), non(0,60,100), noff(700,60)]
write_midi("bank8_prog16", ev); meta["bank8_prog16"]={"kind":"rms_windows","wins":[("body",0.1,0.5)]}

cases=sorted(meta.keys())
json.dump(cases, open(f"{DIR}/cases.json","w"))
json.dump(meta, open(f"{DIR}/meta.json","w"))

# Render FluidSynth reference WAVs
os.makedirs(f"{DIR}/fs_wav", exist_ok=True)
for name in cases:
    out=f"{DIR}/fs_wav/{name}.wav"
    subprocess.run(["fluidsynth","-ni","-q","-T","wav","-O","s16","-F",out,"-r","48000","-g","1.0","-R","0","-C","0",SF2,f"{DIR}/{name}.mid"], check=True, capture_output=True)
print("generated and fluidsynth-rendered", len(cases), "cases")
