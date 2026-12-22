#!/usr/bin/env bash
#
# Download the pinned PDFium build from bblanchon/pdfium-binaries into
# vendor/pdfium/<platform>/. PumaPDF loads the library at run time, so the
# release workflow ships it next to the executables and local builds find it
# here.
#
# Usage:
#   scripts/fetch_pdfium.sh [<platform>|<rust-target-triple>]
#
# Platforms: linux-x64, linux-arm64, mac-arm64, win-x64, win-arm64.
# With no argument the host platform is used.

set -euo pipefail

# Must match the pdfium_XXXX feature of pdfium-render in core/Cargo.toml.
PDFIUM_RELEASE="chromium/8179"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

platform_for_target() {
  case "$1" in
    x86_64-unknown-linux-gnu) echo linux-x64 ;;
    aarch64-unknown-linux-gnu) echo linux-arm64 ;;
    aarch64-apple-darwin) echo mac-arm64 ;;
    x86_64-pc-windows-msvc) echo win-x64 ;;
    aarch64-pc-windows-msvc) echo win-arm64 ;;
    linux-x64 | linux-arm64 | mac-arm64 | win-x64 | win-arm64) echo "$1" ;;
    *) echo "unsupported platform or target: $1" >&2; exit 1 ;;
  esac
}

host_platform() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$arch" in
    x86_64 | amd64) arch=x64 ;;
    arm64 | aarch64) arch=arm64 ;;
  esac
  case "$os" in
    Linux) echo "linux-$arch" ;;
    Darwin) echo "mac-$arch" ;;
    MINGW* | MSYS* | CYGWIN*) echo "win-$arch" ;;
    *) echo "unsupported host: $os" >&2; exit 1 ;;
  esac
}

PLATFORM="$(platform_for_target "${1:-$(host_platform)}")"
DEST="$REPO_ROOT/vendor/pdfium/$PLATFORM"

if [[ -f "$DEST/VERSION" ]] && grep -q "BUILD=${PDFIUM_RELEASE#chromium/}" "$DEST/VERSION"; then
  echo "PDFium $PDFIUM_RELEASE for $PLATFORM already in $DEST"
  exit 0
fi

URL="https://github.com/bblanchon/pdfium-binaries/releases/download/${PDFIUM_RELEASE//\//%2F}/pdfium-$PLATFORM.tgz"
echo "==> Downloading $URL"
rm -rf "$DEST"
mkdir -p "$DEST"
curl -sfL --retry 3 "$URL" | tar xz -C "$DEST"
echo "==> PDFium $PDFIUM_RELEASE for $PLATFORM in $DEST"
