#!/usr/bin/env bash
# Descarga el binario go2rtc para el target triple actual y lo coloca
# en src-tauri/sidecar/ con el nombre que Tauri espera para sidecars.
#
# Ejecutar antes de `npm run tauri:build` o `npm run tauri:dev`.
#
# Nombres oficiales de release de go2rtc:
#   go2rtc_win64.zip / go2rtc_win32.zip
#   go2rtc_mac_amd64.zip / go2rtc_mac_arm64.zip
#   go2rtc_linux_amd64 / go2rtc_linux_arm64

set -euo pipefail

VERSION="${GO2RTC_VERSION:-1.9.4}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SIDECAR_DIR="$SCRIPT_DIR/../src-tauri/sidecar"
mkdir -p "$SIDECAR_DIR"

# Detectar target triple (lo mismo que usa Tauri)
TARGET_TRIPLE="$(rustc -Vv | sed -n 's/host: //p')"
if [[ -z "$TARGET_TRIPLE" ]]; then
  echo "Error: rustc no está instalado. Instala Rust primero."
  exit 1
fi

# Mapear target triple a nombre de release de go2rtc
case "$TARGET_TRIPLE" in
  x86_64-pc-windows-msvc | x86_64-pc-windows-gnu)
    GO2RTC_NAME="go2rtc_win64.zip"
    EXT=".exe"
    ;;
  aarch64-pc-windows-msvc)
    GO2RTC_NAME="go2rtc_win_arm64.zip"
    EXT=".exe"
    ;;
  x86_64-apple-darwin)
    GO2RTC_NAME="go2rtc_mac_amd64.zip"
    EXT=""
    ;;
  aarch64-apple-darwin)
    GO2RTC_NAME="go2rtc_mac_arm64.zip"
    EXT=""
    ;;
  x86_64-unknown-linux-gnu)
    GO2RTC_NAME="go2rtc_linux_amd64"
    EXT=""
    ;;
  aarch64-unknown-linux-gnu)
    GO2RTC_NAME="go2rtc_linux_arm64"
    EXT=""
    ;;
  *)
    echo "Target no soportado: $TARGET_TRIPLE"
    exit 1
    ;;
esac

URL="https://github.com/AlexxIT/go2rtc/releases/download/v${VERSION}/${GO2RTC_NAME}"
TARGET_FILE="$SIDECAR_DIR/go2rtc-${TARGET_TRIPLE}${EXT}"

if [[ -f "$TARGET_FILE" ]]; then
  echo "✓ go2rtc ya existe en $TARGET_FILE"
  exit 0
fi

echo "Descargando go2rtc v${VERSION} para ${TARGET_TRIPLE}..."
echo "  $URL"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

if [[ "$GO2RTC_NAME" == *.zip ]]; then
  curl -fsSL -o "$TMP/go2rtc.zip" "$URL"
  unzip -q "$TMP/go2rtc.zip" -d "$TMP/"
  mv "$TMP/go2rtc${EXT}" "$TARGET_FILE"
else
  curl -fsSL -o "$TARGET_FILE" "$URL"
fi

chmod +x "$TARGET_FILE"
echo "✓ go2rtc descargado en $TARGET_FILE"
echo ""
echo "Tauri lo tomará automáticamente como sidecar al ejecutar 'npm run tauri:build'."
