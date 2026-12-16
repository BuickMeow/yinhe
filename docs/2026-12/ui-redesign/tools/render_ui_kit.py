#!/usr/bin/env python3
"""渲染 Yinhe UI Kit 的 CSS 设计稿并生成设计稿 / egui 并列对照页。

用法：
  python3 docs/2026-12/ui-redesign/tools/render_ui_kit.py

前置：先运行 egui 展示厅测试生成 egui 截图：
  cargo test -p yinhe-egui --bin yinhe-egui \
    ui_kit::showcase::render_ui_kit_showcase -- --ignored --exact
"""
from __future__ import annotations

import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PAGES = ROOT / "redesign" / "kit"
OUT = ROOT.parents[2] / "target" / "ui-kit-gallery"
CHROME_CANDIDATES = sorted(
    (Path.home() / "Library/Caches/ms-playwright").glob(
        "chromium_headless_shell-*/chrome-headless-shell-mac-*/chrome-headless-shell"
    )
)


def render_design(chrome: Path) -> list[tuple[str, str, int, int]]:
    stories: list[tuple[str, str, int, int]] = []
    for page in sorted(PAGES.glob("*.html")):
        html = page.read_text()
        match = re.search(r"width:(\d+)px;height:(\d+)px", html)
        if not match:
            continue
        width, height = int(match.group(1)), int(match.group(2))
        title = re.search(r"<title>(.*?)</title>", html)
        stories.append((page.stem, title.group(1) if title else page.stem, width, height))
        for theme in ("dark", "light"):
            out = OUT / f"design-{page.stem}-{theme}.png"
            subprocess.run(
                [
                    str(chrome),
                    "--headless",
                    "--disable-gpu",
                    "--hide-scrollbars",
                    "--force-device-scale-factor=1",
                    f"--window-size={width},{height}",
                    f"--screenshot={out}",
                    (page.as_uri() + f"?theme={theme}"),
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
    return stories


def write_index(stories: list[tuple[str, str, int, int]]) -> None:
    cards = []
    for story_id, title, width, height in stories:
        cards.append(
            f"""      <section class="story" data-id="{story_id}">
        <h2>{title}</h2>
        <div class="pair">
          <figure><figcaption>CSS 设计稿</figcaption><img class="design" src="design-{story_id}-dark.png" width="{width}" height="{height}" alt=""></figure>
          <figure><figcaption>真实 egui</figcaption><img class="egui" src="egui-{story_id}-dark.png" width="{width}" height="{height}" alt=""></figure>
        </div>
      </section>"""
        )
    html = f"""<!doctype html>
<html lang="zh-CN">
<meta charset="utf-8">
<title>Yinhe UI Kit 展示厅</title>
<style>
  :root {{ color-scheme: dark; }}
  body {{ margin: 0; background: #151518; color: #e8e8ec; font: 14px system-ui, sans-serif; }}
  header {{ position: sticky; top: 0; z-index: 1; display: flex; align-items: center; gap: 16px;
            padding: 14px 24px; background: #1c1c20; border-bottom: 1px solid #ffffff18; }}
  h1 {{ font-size: 18px; margin: 0; }}
  button {{ font: inherit; color: inherit; background: #28282f; border: 0; border-radius: 8px; padding: 7px 14px; cursor: pointer; }}
  button.active {{ background: #64b4ff; color: #0b1b29; }}
  main {{ padding: 24px; display: flex; flex-direction: column; gap: 32px; }}
  .story h2 {{ font-size: 15px; margin: 0 0 12px; color: #b4b4bc; }}
  .pair {{ display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 16px; }}
  figure {{ margin: 0; }}
  figcaption {{ font-size: 12px; color: #8f9099; margin-bottom: 6px; }}
  img {{ display: block; width: 100%; height: auto; border-radius: 8px; background: #19191c; }}
  body.light {{ background: #eaeaf0; color: #1e1e22; }}
  body.light header {{ background: #f5f5f8; border-color: #1e1e2220; }}
  body.light button {{ background: #e8e8ec; }}
  body.light .story h2, body.light figcaption {{ color: #52525a; }}
</style>
<header>
  <h1>Yinhe UI Kit 展示厅 · CSS 设计稿 vs 真实 egui</h1>
  <button data-theme="dark" class="active">深色</button>
  <button data-theme="light">浅色</button>
</header>
<main>
{chr(10).join(cards)}
</main>
<script>
  const buttons = [...document.querySelectorAll('button[data-theme]')];
  function apply(theme) {{
    document.body.classList.toggle('light', theme === 'light');
    document.querySelectorAll('img.design').forEach((img) => img.src = img.src.replace(/design-([^-]+)-(dark|light)\\.png/, `design-$1-${{theme}}.png`));
    document.querySelectorAll('img.egui').forEach((img) => img.src = img.src.replace(/egui-([^-]+)-(dark|light)\\.png/, `egui-$1-${{theme}}.png`));
    buttons.forEach((b) => b.classList.toggle('active', b.dataset.theme === theme));
  }}
  buttons.forEach((b) => b.addEventListener('click', () => apply(b.dataset.theme)));
</script>
</html>
"""
    (OUT / "index.html").write_text(html)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    if not CHROME_CANDIDATES:
        raise SystemExit("未找到 chrome-headless-shell")
    stories = render_design(CHROME_CANDIDATES[0])
    write_index(stories)
    print(f"rendered {len(stories)} design pages; gallery: {OUT / 'index.html'}")


if __name__ == "__main__":
    main()
