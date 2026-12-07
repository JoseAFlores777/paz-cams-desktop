#!/usr/bin/env bash
# Empaqueta el sidecar Python con PyInstaller en formato carpeta (--onedir).
#
# Uso (ejecutar desde src-tauri/sidecar/tracker):
#   ./build.sh
#
# Salida: ../tracker-dist/ con el ejecutable "tracker" (tracker.exe en
# Windows) y su carpeta _internal. Tauri la copia entera como recurso de la
# app (bundle.resources en tauri.conf.json) y Rust lanza el ejecutable desde
# ahí.
#
# Por qué carpeta y no un solo archivo (--onefile): un solo archivo se
# desempaqueta (~220 MB) cada vez que arranca, y en una Mac el detector
# tardaba ~50 s en estar listo. En carpeta arranca en segundos.

set -euo pipefail

cd "$(dirname "$0")"

echo "==> Creando virtualenv limpio"
python3 -m venv --clear .venv
source .venv/bin/activate

echo "==> Instalando dependencias"
pip install --upgrade pip
pip install -r requirements.txt
pip install pyinstaller

echo "==> Empaquetando con PyInstaller"
# torchvision carga sus operadores nativos (_C_stable.so, entre ellos el nms
# que usa YOLO) por ruta y no con import, y el hook de PyInstaller no los
# recoge. Sin ellos el detector arranca pero falla en cada cuadro con
# "operator torchvision::nms does not exist".
TV_DIR="$(python -c 'import os, torchvision; print(os.path.dirname(torchvision.__file__))')"
TV_BINARIES=()
for so in "$TV_DIR"/*.so; do
  [ -e "$so" ] && TV_BINARIES+=(--add-binary "$so:torchvision")
done
if [ ${#TV_BINARIES[@]} -eq 0 ]; then
  echo "No encontré las bibliotecas nativas de torchvision en $TV_DIR" >&2
  exit 1
fi

pyinstaller \
  --onedir \
  --noconfirm \
  --clean \
  --name tracker \
  --collect-all ultralytics \
  --collect-all cv2 \
  --hidden-import numpy \
  --hidden-import lap \
  "${TV_BINARIES[@]}" \
  tracker.py

rm -rf ../tracker-dist
mv dist/tracker ../tracker-dist

echo "==> Listo: ../tracker-dist/"
echo "Tauri la incluirá al ejecutar 'npm run tauri build'."
