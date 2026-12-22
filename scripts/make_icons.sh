#!/usr/bin/env bash
#
# Build the app icon set from one square master image:
#   gui/src/resources/app_icon.png      (the master, 1024x1024 recommended)
# ->gui/src/resources/app_icon_256.png  (About box, Linux, user guide)
#   gui/src/resources/app_icon.ico      (Windows)
#   gui/src/resources/app_icon.icns     (macOS; needs iconutil, so run on a Mac)
#
# Usage: scripts/make_icons.sh [master.png]
# Requires ImageMagick (`magick`).

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RES="$REPO_ROOT/gui/src/resources"
MASTER="${1:-$RES/app_icon.png}"
[[ -f "$MASTER" ]] || { echo "no master image at $MASTER" >&2; exit 1; }

if [[ "$MASTER" != "$RES/app_icon.png" ]]; then
  magick "$MASTER" -resize 1024x1024 "$RES/app_icon.png"
fi
magick "$RES/app_icon.png" -resize 256x256 "$RES/app_icon_256.png"
magick "$RES/app_icon.png" -define icon:auto-resize=256,128,64,48,32,16 "$RES/app_icon.ico"

if command -v iconutil >/dev/null 2>&1; then
  SET="$(mktemp -d)/AppIcon.iconset"
  mkdir -p "$SET"
  for s in 16 32 128 256 512; do
    magick "$RES/app_icon.png" -resize ${s}x${s} "$SET/icon_${s}x${s}.png"
    magick "$RES/app_icon.png" -resize $((s * 2))x$((s * 2)) "$SET/icon_${s}x${s}@2x.png"
  done
  iconutil -c icns "$SET" -o "$RES/app_icon.icns"
  rm -rf "$(dirname "$SET")"
else
  echo "iconutil not found: app_icon.icns not rebuilt" >&2
fi

cp "$RES/app_icon_256.png" "$REPO_ROOT/UserGuide.textbundle/assets/app_icon_256.png"
echo "Icons rebuilt from $MASTER"
