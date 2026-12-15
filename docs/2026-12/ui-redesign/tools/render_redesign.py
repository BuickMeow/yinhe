#!/usr/bin/env python3
import json, subprocess
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
ROOT = Path(__file__).resolve().parents[1]
CH = list((Path.home()/"Library/Caches/ms-playwright").glob("chromium_headless_shell-*/chrome-headless-shell-mac-*/chrome-headless-shell"))
CHROME = CH[0] if CH else None
manifest = json.loads((ROOT/"redesign/pages_manifest.json").read_text())
# hero pages also rendered again in case CSS changed
hero = [
 {"name":"hero-settings","html":"settings.html","w":840,"h":620,"shot":"settings"},
 {"name":"hero-new-track","html":"new-track.html","w":440,"h":374,"shot":"new-track"},
 {"name":"hero-track-panel","html":"track-panel.html","w":340,"h":620,"shot":"track-panel"},
]
J = manifest + hero
(ROOT/"redesign/screens").mkdir(parents=True, exist_ok=True)
def render(job):
    for theme in ["dark","light"]:
        out = ROOT/"redesign/screens"/f"{theme.capitalize()}-{job['name']}.png"
        html = ROOT/"redesign"/job["html"] if "html" in job else ROOT/"redesign/pages"/f"{job['name']}.html"
        subprocess.run([str(CHROME),"--headless","--disable-gpu","--hide-scrollbars","--force-device-scale-factor=1",f"--window-size={job['w']},{job['h']}",f"--screenshot={out}",html.as_uri()+f"?theme={theme}"],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    return job["name"]
with ThreadPoolExecutor(max_workers=4) as ex:
    list(ex.map(render, J))
print("rendered", len(J)*2, "screenshots")
