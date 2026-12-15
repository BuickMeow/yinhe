#!/usr/bin/env python3
import json, subprocess, sys
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
from PIL import Image
import numpy as np

ROOT = Path(__file__).resolve().parents[4]  # repo root
DOC = Path(__file__).resolve().parents[1]
CHROME = Path.home() / "Library/Caches/ms-playwright/chromium_headless_shell-1255/chrome-headless-shell-mac-arm64/chrome-headless-shell"
if not CHROME.exists():
    # fallback: find any headless shell
    cands = list((Path.home() / "Library/Caches/ms-playwright").glob("chromium_headless_shell-*/chrome-headless-shell-mac-*/chrome-headless-shell"))
    if cands:
        CHROME = cands[0]

def render(name, w, h):
    html = DOC / "calibration" / "html" / f"{name}.html"
    out = DOC / "calibration" / "screens" / f"{name}.png"
    out.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run([
        str(CHROME), "--headless", "--disable-gpu", "--hide-scrollbars",
        "--force-device-scale-factor=1", f"--window-size={w},{h}",
        f"--screenshot={out}", html.as_uri()
    ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    return name

def main():
    data_dir = Path(sys.argv[1]) if len(sys.argv) > 1 else DOC / "calibration" / "data"
    files = sorted(data_dir.glob("*.json"))
    jobs = []
    for f in files:
        d = json.loads(f.read_text())
        jobs.append((f.stem, d["width"], d["height"]))
    with ThreadPoolExecutor(max_workers=4) as ex:
        list(ex.map(lambda j: render(*j), jobs))
    metrics = {}
    for name, w, h in jobs:
        a_path = DOC / "calibration" / "original" / f"{name}.png"
        b_path = DOC / "calibration" / "screens" / f"{name}.png"
        if not a_path.exists() or not b_path.exists():
            metrics[name] = {"error": "missing"}
            continue
        a = np.asarray(Image.open(a_path).convert("RGB"), dtype=int)
        b = np.asarray(Image.open(b_path).convert("RGB").resize((a.shape[1], a.shape[0])), dtype=int)
        d = np.abs(a - b)
        metrics[name] = {
            "width": int(a.shape[1]), "height": int(a.shape[0]),
            "mae": round(float(d.mean()), 3),
            "pixels_gt8_pct": round(float((d.max(axis=2) > 8).mean() * 100), 3),
        }
    (DOC / "calibration" / "metrics.json").write_text(json.dumps(metrics, ensure_ascii=False, indent=2))
    vals = [m["mae"] for m in metrics.values() if "mae" in m]
    bad = sorted(((m.get("mae", 999), n) for n, m in metrics.items()), reverse=True)[:10]
    print(f"rendered {len(jobs)} pages, MAE avg {sum(vals)/len(vals):.2f}, min {min(vals):.2f}, max {max(vals):.2f}")
    print("worst:", [(n, m) for m, n in bad])
    (DOC / "calibration" / "summary.txt").write_text(
        f"pages: {len(jobs)}\nMAE average: {sum(vals)/len(vals):.2f}\nMAE min: {min(vals):.2f}\nMAE max: {max(vals):.2f}\n\n" +
        "\n".join(f"{n}\tMAE {m['mae']}\tdiff>8 {m['pixels_gt8_pct']}%" for n, m in sorted(metrics.items()))
    )

if __name__ == "__main__":
    main()
