#!/usr/bin/env bash
# Compila El Calvario Studio para Mac y arma el instalador .pkg: el de
# «Continuar, Continuar, Instalar», que deja la app en Aplicaciones.
#
# Uso, desde la carpeta del proyecto (en una Mac con chip Apple):
#   ./scripts/build-mac.sh
#
# Salida: src-tauri/target/release/bundle/pkg/El-Calvario-Studio-<versión>-mac.pkg
#
# Por qué un .pkg y no el .dmg de Tauri: con el .dmg hay que arrastrar la app a
# Aplicaciones, y la app (sin firmar) queda marcada como descargada de
# internet. Lo que instala un .pkg no queda marcado: el permiso de macOS se da
# una sola vez, al instalador, y no a la app ni a lo que ella lanza (go2rtc y
# el detector).
#
# Solo Apple Silicon y macOS 14 o más nuevo: el detector lleva el torch de
# esta Mac (arm64, pide macOS 14), y el instalador se niega en las demás.

set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"

NAME="El Calvario Studio"
VERSION="$(node -p "require('./src-tauri/tauri.conf.json').version")"
APP="src-tauri/target/release/bundle/macos/$NAME.app"
OUT="src-tauri/target/release/bundle/pkg"
PKG="$OUT/El-Calvario-Studio-$VERSION-mac.pkg"

if [ "$(uname -s)" != "Darwin" ] || [ "$(uname -m)" != "arm64" ]; then
  echo "Esto se corre en una Mac con chip Apple (M1 o posterior)." >&2
  exit 1
fi

echo "==> go2rtc, el modelo y el detector (si faltan)"
[ -e src-tauri/sidecar/go2rtc-aarch64-apple-darwin ] || ./scripts/fetch-go2rtc.sh
[ -e src-tauri/sidecar/yolov8n.pt ] || ./scripts/fetch-model.sh
if [ ! -x src-tauri/sidecar/tracker-dist/tracker ] || [ "${DETECTOR:-}" = "nuevo" ]; then
  src-tauri/sidecar/tracker/build.sh
fi

echo "==> Probando el detector empaquetado"
CHECK_DIR="$(mktemp -d)"
# Desde una carpeta temporal: empaquetado, deja una caché en la carpeta actual.
(cd "$CHECK_DIR" && "$ROOT/src-tauri/sidecar/tracker-dist/tracker" --check \
  --model "$ROOT/src-tauri/sidecar/yolov8n.pt")
rm -rf "$CHECK_DIR"

echo "==> Interfaz y app"
[ -d node_modules ] || npm ci
npx tauri build --bundles app

echo "==> Instalador"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/root" "$OUT"
ditto "$APP" "$WORK/root/$NAME.app"
# Sin esto, si en la Mac ya hay una copia de la app en otra carpeta (una de
# prueba, por ejemplo), el instalador la reemplaza a ella en vez de dejar la
# nueva en Aplicaciones.
pkgbuild --analyze --root "$WORK/root" "$WORK/component.plist"
plutil -replace 0.BundleIsRelocatable -bool NO "$WORK/component.plist"
pkgbuild \
  --root "$WORK/root" \
  --component-plist "$WORK/component.plist" \
  --identifier hn.pazopticas.cams.app \
  --version "$VERSION" \
  --install-location /Applications \
  "$WORK/app.pkg"
sed "s/@VERSION@/$VERSION/g" scripts/mac-pkg/distribution.xml > "$WORK/distribution.xml"
productbuild \
  --distribution "$WORK/distribution.xml" \
  --resources scripts/mac-pkg/resources \
  --package-path "$WORK" \
  "$PKG"

echo
echo "Listo: $PKG ($(du -h "$PKG" | cut -f1))"
