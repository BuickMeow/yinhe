#!/usr/bin/env python3
"""测量 Dialog-PluginPicker 设计稿在 Chromium 中的真实 CSS 布局盒。

用法：
  python3 docs/2026-12/ui-redesign/tools/measure_plugin_picker_css.py \
      > target/ui-plugin-picker-trial/css-plugin-picker.json

固定 680x460、1x 设备像素比、等待 document.fonts.ready 后取
getBoundingClientRect 与计算样式。
"""
from __future__ import annotations

import json
import subprocess
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PAGE = ROOT / "redesign" / "pages" / "Dialog-PluginPicker.html"

SCRIPT = r"""
<script>
window.addEventListener('load', async () => {
  await document.fonts.ready;
  const measure = (el) => {
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    return {
      tag: el.tagName,
      class: el.className,
      text: (el.textContent || '').trim().slice(0, 40),
      rect: [r.x, r.y, r.width, r.height],
      gap: cs.gap,
      padding: cs.padding,
      margin: cs.margin,
      fontSize: cs.fontSize,
      lineHeight: cs.lineHeight,
      radius: cs.borderRadius,
    };
  };
  const q = (sel) => [...document.querySelectorAll(sel)].map(measure);
  const out = {
    viewport: { width: innerWidth, height: innerHeight, devicePixelRatio },
    window: q('.window'),
    titlebar: q('.titlebar'),
    grid: q('.window > div:nth-of-type(2)'),
    columns: q('.window > div:nth-of-type(2) > div'),
    tabs: q('.window > div:nth-of-type(2) > div:first-child > div'),
    search: q('.input'),
    listCard: q('.list-card'),
    rows: q('.list-row'),
    title: q('.h2'),
    micro: q('.micro'),
    caption: q('.caption'),
    buttons: q('.btn'),
    fonts: [...document.fonts].map((f) => ({ family: f.family, status: f.status })),
  };
  document.body.setAttribute('data-measure', encodeURIComponent(JSON.stringify(out)));
});
</script>
"""


def main() -> None:
    temp = PAGE.with_name("_measure_plugin_picker_tmp.html")
    temp.write_text(PAGE.read_text().replace("</body>", SCRIPT + "</body>"))
    try:
        candidates = list(
            (Path.home() / "Library/Caches/ms-playwright").glob(
                "chromium_headless_shell-*/chrome-headless-shell-mac-*/chrome-headless-shell"
            )
        )
        if not candidates:
            raise SystemExit("未找到 chrome-headless-shell")
        chrome = candidates[0]
        proc = subprocess.run(
            [
                str(chrome),
                "--headless",
                "--disable-gpu",
                "--allow-file-access-from-files",
                "--hide-scrollbars",
                "--window-size=680,460",
                "--virtual-time-budget=3000",
                "--dump-dom",
                temp.resolve().as_uri(),
            ],
            check=True,
            capture_output=True,
            text=True,
        )
        marker = 'data-measure="'
        start = proc.stdout.index(marker) + len(marker)
        end = proc.stdout.index('"', start)
        data = json.loads(urllib.parse.unquote(proc.stdout[start:end]))
        print(json.dumps(data, ensure_ascii=False, indent=2))
    finally:
        temp.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
