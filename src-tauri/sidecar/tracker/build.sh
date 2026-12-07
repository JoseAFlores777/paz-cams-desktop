#!/usr/bin/env bash
# Empaqueta el sidecar Python como un binario standalone usando PyInstaller.
# Tauri lo ejecuta como sidecar embebido. El nombre del archivo debe seguir
# la convención <name>-<target-triple> según la doc de Tauri.
#
# Uso (ejecutar desde src-tauri/sidecar/tracker):
#   ./build.sh
#
# Salida: ../tracker-<triple>(.exe)

set -euo pipefail

cd "$(dirname "$0")"

echo "==> Creando virtualenv"
python3 -m venv .venv
source .venv/bin/activate

echo "==> Instalando dependencias"
pip install --upgrade pip
pip install -r requirements.txt
pip install pyinstaller

echo "==> Detectando target triple para Tauri"
TARGET_TRIPLE="$(rustc -Vv | sed -n 's/host: //p')"
EXE_SUFFIX=""
if [[ "$TARGET_TRIPLE" == *"windows"* ]]; then
  EXE_SUFFIX=".exe"
fi
echo "Target: $TARGET_TRIPLE"

echo "==> Empaquetando con PyInstaller"
pyinstaller \
  --onefile \
  --name "tracker-$TARGET_TRIPLE" \
  --collect-all ultralytics \
  --collect-all cv2 \
  --hidden-import numpy \
  tracker.py

mkdir -p ..
mv "dist/tracker-$TARGET_TRIPLE$EXE_SUFFIX" "../tracker-$TARGET_TRIPLE$EXE_SUFFIX"

echo "==> Listo: ../tracker-$TARGET_TRIPLE$EXE_SUFFIX"
echo "Tauri lo encontrará automáticamente al ejecutar 'npm run tauri build'."
