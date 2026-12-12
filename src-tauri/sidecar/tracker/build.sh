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

# ultralytics pide opencv-python (la versión con interfaz gráfica) y pip lo
# instala junto al opencv-python-headless de requirements.txt. Los dos
# escriben en la misma carpeta cv2/: queda el módulo de uno, más las
# bibliotecas de ambos (dos FFmpeg, el SDK de Orbbec), ~60 MB que nadie
# carga. Se quita el que sobra y se reinstala el headless, porque al
# desinstalar el otro se borran archivos que comparten.
OPENCV_HEADLESS="$(grep -E '^opencv-python-headless==' requirements.txt)"
pip uninstall -y opencv-python
pip install --force-reinstall --no-deps "$OPENCV_HEADLESS"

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
  --collect-all cyndilib \
  --hidden-import numpy \
  --hidden-import lap \
  "${TV_BINARIES[@]}" \
  tracker.py

rm -rf ../tracker-dist
mv dist/tracker ../tracker-dist

echo "==> Quitando lo que el detector no usa"
# Clasificadores Haar de OpenCV (~9 MB): usamos YOLO.
rm -f ../tracker-dist/_internal/cv2/data/*.xml
# Compilador de protobuf que trae torch (~8 MB): no se usa al correr. El
# torch_shm_manager de al lado se queda: torch lo busca al importarse.
rm -f ../tracker-dist/_internal/torch/bin/protoc*

if [ "$(uname)" = "Darwin" ]; then
  echo "==> Quitando los symlinks (Tauri los copiaría como archivos)"
  # Ver aplanar_symlinks.py: con ellos la app pesaba ~1.45 GB.
  # Solo está probado en Mac (reescribe rpaths de Mach-O con install_name_tool).
  python aplanar_symlinks.py ../tracker-dist
fi

if [ -f ../yolov8n.pt ]; then
  echo "==> Probando el detector empaquetado"
  # Desde una carpeta temporal: guarda ahí la caché de matplotlib.
  MODEL_ABS="$(cd .. && pwd)/yolov8n.pt"
  DIST_ABS="$(cd ../tracker-dist && pwd)"
  if ! OUT=$(cd "$(mktemp -d)" && "$DIST_ABS/tracker" --check --model "$MODEL_ABS"); then
    echo "El detector empaquetado no pasó la prueba: $OUT" >&2
    exit 1
  fi
  echo "$OUT"
  case "$OUT" in
    *'"ndi": false'*) echo "AVISO: el detector no carga NDI; la cámara fija solo podrá conectarse por RTSP." >&2 ;;
  esac
else
  echo "AVISO: no se probó el detector, falta el modelo (scripts/fetch-model.sh)." >&2
fi

echo "==> Listo: ../tracker-dist/"
echo "Tauri la incluirá al ejecutar 'npm run tauri build'."
