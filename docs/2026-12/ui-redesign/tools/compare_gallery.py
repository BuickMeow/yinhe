#!/usr/bin/env python3
"""把 egui 图册截图与 Yinhe Studio 设计稿拼成 42 页逐页并列对照图。

用法：
  python3 docs/2026-12/ui-redesign/tools/compare_gallery.py \
      --actual target/ui-gallery \
      --out docs/2026-12/ui-redesign/audit
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[1]
DESIGN = ROOT / "redesign" / "screens"
MANIFEST = ROOT / "redesign" / "pages_manifest.json"

# 设计稿里 3 个主页面使用 hero 命名，其余与图册 case 同名。
HERO_DESIGN = {
    "Dialog-NewTrack": "Dark-hero-new-track.png",
    "Settings-0": "Dark-hero-settings.png",
    "Panel-Track": "Dark-hero-track-panel.png",
}

PAGE_NAMES = (
    [f"Settings-{i}" for i in range(0, 11)]
    + [
        "Panel-Track",
        "Panel-Channel",
        "Panel-EventBrowser",
        "Panel-Layers",
        "Panel-History",
        "Panel-Summary",
        "Panel-Song",
        "Panel-Selection",
    ]
    + [
        "Dialog-About",
        "Dialog-Memory",
        "Dialog-ErrorModal",
        "Dialog-Unsaved",
        "Dialog-NewTrack",
        "Dialog-AutomationPicker",
        "Dialog-TapTempo",
        "Dialog-Filter",
        "Dialog-Scale",
        "Dialog-InsertBpm",
        "Dialog-InsertTimeSig",
        "Dialog-InsertPc",
        "Dialog-AudioSwitch",
        "Dialog-AutosaveRecovery",
        "Dialog-ArchivePicker",
        "Dialog-ArchivePassword",
        "Dialog-ExportSettings",
        "Dialog-Midi7z",
        "Dialog-ProjectSettings",
        "Dialog-SynthConfig",
        "Dialog-InstrumentParams",
        "Dialog-PluginPicker",
        "Dialog-Batch",
    ]
)

SHEET_COLUMNS = 7
CELL_W = 680
THUMB_W = 326
THUMB_H = 250
HEADER_H = 24
PAD = 8


def fit(im: Image.Image, w: int, h: int) -> Image.Image:
    im = im.convert("RGB")
    im.thumbnail((w, h), Image.Resampling.LANCZOS)
    return im


def load_font(size: int) -> ImageFont.ImageFont:
    for path in (
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
    ):
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            continue
    return ImageFont.load_default()


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--actual", default="target/ui-gallery")
    ap.add_argument("--out", default=str(ROOT / "audit"))
    ap.add_argument("--theme", default="Dark", choices=["Dark", "Light"])
    args = ap.parse_args()
    actual_dir = Path(args.actual)
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)

    assert len(PAGE_NAMES) == 42, len(PAGE_NAMES)
    pages = [{"name": name} for name in PAGE_NAMES]
    font = load_font(12)
    sheets = [pages[i : i + SHEET_COLUMNS] for i in range(0, len(pages), SHEET_COLUMNS)]
    for sheet_idx, chunk in enumerate(sheets, 1):
        width = CELL_W * len(chunk)
        height = HEADER_H + THUMB_H + 2 * PAD
        sheet = Image.new("RGB", (width, height), (36, 37, 42))
        draw = ImageDraw.Draw(sheet)
        for col, page in enumerate(chunk):
            name = page["name"]
            design_name = HERO_DESIGN.get(name, f"{args.theme}-{name}.png")
            a = Image.open(actual_dir / f"{args.theme}-{name}.png")
            d = Image.open(DESIGN / design_name)
            x = col * CELL_W
            draw.text(
                (x + PAD, 5),
                f"{name}   实际 {a.width}x{a.height} | 设计 {d.width}x{d.height}",
                fill=(225, 225, 230),
                font=font,
            )
            a = fit(a, THUMB_W, THUMB_H)
            d = fit(d, THUMB_W, THUMB_H)
            y = HEADER_H
            sheet.paste(a, (x + PAD, y))
            sheet.paste(d, (x + PAD + THUMB_W + PAD, y))
        path = out_dir / f"compare-sheet-{sheet_idx}.png"
        sheet.save(path)
        print("wrote", path, sheet.size)


if __name__ == "__main__":
    main()
