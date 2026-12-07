#!/usr/bin/env bash
# Descarga el modelo YOLOv8n que usa el tracker y lo deja en
# src-tauri/sidecar/yolov8n.pt. Tauri lo empaqueta como recurso de la app
# y Rust le pasa la ruta al tracker con --model.
#
# Sin este archivo el tracker intenta bajar el modelo de internet en cada
# arranque, a su carpeta de trabajo (en la app instalada es "/", donde no
# puede escribir), y se cierra sin detectar nada.
#
# Ejecutar antes de `npm run tauri:build` o `npm run tauri:dev`.

set -euo pipefail

URL="https://github.com/ultralytics/assets/releases/download/v8.3.0/yolov8n.pt"
SHA256="f59b3d833e2ff32e194b5bb8e08d211dc7c5bdf144b90d2c8412c47ccfc83b36"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
TARGET_FILE="$SCRIPT_DIR/../src-tauri/sidecar/yolov8n.pt"
mkdir -p "$(dirname "$TARGET_FILE")"

checksum() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

if [[ -f "$TARGET_FILE" && "$(checksum "$TARGET_FILE")" == "$SHA256" ]]; then
  echo "✓ El modelo ya existe en $TARGET_FILE"
  exit 0
fi

echo "Descargando el modelo YOLOv8n (~6 MB)..."
echo "  $URL"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

curl -fsSL -o "$TMP/yolov8n.pt" "$URL"
GOT="$(checksum "$TMP/yolov8n.pt")"
if [[ "$GOT" != "$SHA256" ]]; then
  echo "Error: el archivo descargado no coincide con el esperado."
  echo "  esperado: $SHA256"
  echo "  recibido: $GOT"
  exit 1
fi

mv "$TMP/yolov8n.pt" "$TARGET_FILE"
echo "✓ Modelo descargado en $TARGET_FILE"
