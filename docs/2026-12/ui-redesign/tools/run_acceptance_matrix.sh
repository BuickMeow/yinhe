#!/usr/bin/env bash
# 生成验收矩阵图册：基准（深浅中文）、英文、125%/150% 缩放、窄窗。
# 输出到 target/ui-gallery*（不入库，供人工核对与 REPORT 引用）。
set -euo pipefail
cd "$(dirname "$0")/../.."

run() {
  local label="$1"; shift
  echo "==> ${label}"
  env "$@" cargo test -p yinhe-egui --bin yinhe-egui \
    app::gallery::desktop_gallery -- --ignored --exact --nocapture
}

run "基准（zh-CN · Dark/Light）" \
  YINHE_GALLERY_OUT=target/ui-gallery
run "英文（en-US · Dark/Light）" \
  YINHE_GALLERY_LOCALE=en-US YINHE_GALLERY_OUT=target/ui-gallery-en
run "缩放 125%（Dark/Light）" \
  YINHE_GALLERY_UI_SCALE=1.25 YINHE_GALLERY_OUT=target/ui-gallery-scale125
run "缩放 150%（Dark/Light）" \
  YINHE_GALLERY_UI_SCALE=1.5 YINHE_GALLERY_OUT=target/ui-gallery-scale150
run "窄窗 85%（Dark/Light）" \
  YINHE_GALLERY_NARROW=1 YINHE_GALLERY_OUT=target/ui-gallery-narrow
