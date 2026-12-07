"""
Paz Cams — Tracker sidecar.

Lee RTSP, detecta personas/objetos con YOLOv8 y le da a cada uno un número
que se mantiene entre cuadros (BoT-SORT, que además compensa el movimiento
de la propia cámara). Emite mensajes JSON por stdout, una línea por mensaje:

  {"type":"started","camera_slug":"...","device":"mps"}
  {"type":"tracks","camera_slug":"...","objects":[
      {"id":3,"label":"person","score":0.91,"x":0.12,"y":0.30,"w":0.18,"h":0.52}, ...]}
  {"type":"detection","camera_slug":"...","label":"person","score":0.91,
   "x":0.12,"y":0.30,"w":0.18,"h":0.52}
  {"type":"error","camera_slug":"...","message":"..."}
  {"type":"stopped","camera_slug":"..."}

"tracks" sale en cada cuadro analizado, aunque venga vacío: así Rust sabe
cuándo dejó de ver a quien sigue. "detection" sale una vez por etiqueta cada
pocos segundos y alimenta el historial de eventos. Rust decide a quién seguir
y mueve la cámara (autotrack.rs).

Uso:
  tracker --slug optica_entrada --rtsp rtsp://... --model /ruta/yolov8n.pt
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import sys
import tempfile
import threading
import time
from dataclasses import dataclass
from typing import Optional

# Antes de importar ultralytics: sin mensajes por stdout, que es el protocolo.
os.environ.setdefault("YOLO_VERBOSE", "False")
if getattr(sys, "frozen", False):
    # ultralytics importa matplotlib al cargar. El hook de PyInstaller le da
    # una carpeta temporal nueva en cada arranque (pensado para --onefile) y
    # matplotlib reconstruye su caché de fuentes cada vez: ~10 s más de
    # arranque. En --onedir las rutas no cambian, así que la caché se guarda
    # en la carpeta de trabajo, que Rust fija en la carpeta de datos de la app.
    os.environ["MPLCONFIGDIR"] = os.path.join(os.getcwd(), "matplotlib")
# rtsp_transport tcp: más confiable que UDP en una LAN cargada.
# timeout (µs): sin él, una cámara que no responde bloquea la lectura.
os.environ.setdefault("OPENCV_FFMPEG_CAPTURE_OPTIONS", "rtsp_transport;tcp|timeout;5000000")

import cv2  # type: ignore  # noqa: E402
import numpy as np  # type: ignore  # noqa: E402,F401


# Etiquetas COCO que nos interesan (las demás se descartan).
ALLOWED_LABELS = {"person", "car", "motorcycle", "bicycle", "dog", "cat", "backpack", "handbag"}

# Re-emitir 'detection' como nuevo evento si pasan estos segundos sin verlo.
DETECTION_DEBOUNCE_SEC = 5.0

# Cuadros que BoT-SORT conserva a alguien que dejó de ver (tapado por otra
# persona, una columna...) antes de darle un número nuevo. ~2 s a 30 fps.
TRACK_BUFFER = 60

_emit_lock = threading.Lock()


@dataclass
class SeenLabel:
    last_seen: float
    last_emit: float


def emit(obj: dict) -> None:
    """Imprime una línea JSON al stdout y flushea inmediatamente."""
    line = json.dumps(obj) + "\n"
    with _emit_lock:
        sys.stdout.write(line)
        sys.stdout.flush()


def emit_error(slug: str, message: str) -> None:
    emit({"type": "error", "camera_slug": slug, "message": message})


def open_capture(rtsp_url: str) -> Optional["cv2.VideoCapture"]:
    cap = cv2.VideoCapture(rtsp_url, cv2.CAP_FFMPEG)
    if not cap.isOpened():
        return None
    cap.set(cv2.CAP_PROP_BUFFERSIZE, 1)
    return cap


class LatestFrame:
    """Lee el RTSP en un hilo aparte y guarda solo el último cuadro.

    Si el análisis es más lento que la cámara, se saltan cuadros en vez de
    acumularlos: el detector siempre mira lo que está pasando ahora.
    """

    def __init__(self, url: str, slug: str, cap: "cv2.VideoCapture") -> None:
        self.url = url
        self.slug = slug
        self.cap: Optional["cv2.VideoCapture"] = cap
        self._lock = threading.Lock()
        self._frame = None
        self._seq = 0

    def start(self) -> None:
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self) -> None:
        last_error = 0.0
        while True:
            ok, frame = (False, None)
            if self.cap is not None:
                ok, frame = self.cap.read()
            if ok and frame is not None:
                with self._lock:
                    self._frame = frame
                    self._seq += 1
                continue
            now = time.time()
            if now - last_error > 5.0:
                emit_error(self.slug, "Stream caído, reconectando...")
                last_error = now
            if self.cap is not None:
                self.cap.release()
            time.sleep(2)
            self.cap = open_capture(self.url)

    def latest(self, after_seq: int):
        """El cuadro más nuevo que `after_seq`, o (None, after_seq) si no hay."""
        with self._lock:
            if self._seq == after_seq:
                return None, after_seq
            return self._frame, self._seq


def pick_device(requested: str) -> str:
    if requested != "auto":
        return requested
    import torch  # type: ignore

    if torch.backends.mps.is_available():
        return "mps"
    if torch.cuda.is_available():
        return "cuda"
    return "cpu"


def tracker_config() -> str:
    """botsort.yaml de ultralytics con un track_buffer más largo."""
    from ultralytics.utils import yaml_load, yaml_save  # type: ignore
    from ultralytics.utils.checks import check_yaml  # type: ignore

    cfg = yaml_load(check_yaml("botsort.yaml"))
    cfg["track_buffer"] = TRACK_BUFFER
    fd, path = tempfile.mkstemp(prefix="paz-cams-botsort-", suffix=".yaml")
    os.close(fd)
    yaml_save(path, cfg)
    return path


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--slug", required=True)
    parser.add_argument("--rtsp", required=True)
    parser.add_argument("--model", default="yolov8n.pt", help="Ruta al modelo YOLO")
    parser.add_argument("--conf", type=float, default=0.4)
    parser.add_argument("--device", default="auto", help="auto, mps, cuda o cpu")
    args = parser.parse_args()

    slug = args.slug

    # Manejo de señales para cierre limpio
    def _on_term(_sig, _frame):  # type: ignore[no-untyped-def]
        emit({"type": "stopped", "camera_slug": slug})
        sys.exit(0)

    signal.signal(signal.SIGTERM, _on_term)
    signal.signal(signal.SIGINT, _on_term)

    try:
        from ultralytics import YOLO, settings  # type: ignore
    except ImportError as e:
        emit_error(slug, f"Falta ultralytics: {e}")
        return 1

    # Sin estadísticas de uso anónimas hacia Ultralytics.
    try:
        settings.update({"sync": False})
    except Exception:
        pass

    try:
        model = YOLO(args.model)
    except Exception as e:
        emit_error(slug, f"No se pudo cargar el modelo {args.model}: {e}")
        return 1

    names = model.names
    class_ids = [i for i, n in names.items() if n in ALLOWED_LABELS]

    try:
        tracker_cfg = tracker_config()
    except Exception as e:
        emit_error(slug, f"No se pudo preparar el seguimiento: {e}")
        return 1

    cap = open_capture(args.rtsp)
    if cap is None:
        emit_error(slug, f"No se pudo abrir RTSP {args.rtsp}")
        return 1
    reader = LatestFrame(args.rtsp, slug, cap)
    reader.start()

    device = pick_device(args.device)
    started = False
    seen: dict[str, SeenLabel] = {}
    seq = 0

    while True:
        frame, new_seq = reader.latest(seq)
        if frame is None:
            time.sleep(0.005)
            continue
        seq = new_seq

        try:
            results = model.track(
                frame,
                persist=True,
                tracker=tracker_cfg,
                conf=args.conf,
                classes=class_ids,
                device=device,
                verbose=False,
            )
        except Exception as e:
            if device != "cpu":
                # Algún operador no existe en la GPU: seguimos con la CPU.
                emit_error(slug, f"Falló la GPU ({device}), sigo con la CPU: {e}")
                device = "cpu"
                continue
            emit_error(slug, f"Error de inferencia: {e}")
            time.sleep(1)
            continue

        if not started:
            emit({"type": "started", "camera_slug": slug, "device": device})
            started = True

        h, w = frame.shape[:2]
        if h == 0 or w == 0:
            continue

        objects = []
        best_per_label: dict[str, tuple[float, tuple[float, float, float, float]]] = {}
        for r in results:
            boxes = r.boxes
            if boxes is None:
                continue
            for box in boxes:
                label = names.get(int(box.cls[0].item()))
                if label not in ALLOWED_LABELS:
                    continue
                score = float(box.conf[0].item())
                x1, y1, x2, y2 = box.xyxy[0].tolist()
                bbox = (x1 / w, y1 / h, (x2 - x1) / w, (y2 - y1) / h)
                prev = best_per_label.get(label)
                if prev is None or score > prev[0]:
                    best_per_label[label] = (score, bbox)
                # Sin número todavía = recién visto, BoT-SORT aún no lo confirma.
                if box.id is None:
                    continue
                objects.append({
                    "id": int(box.id[0].item()),
                    "label": label,
                    "score": round(score, 3),
                    "x": round(bbox[0], 4),
                    "y": round(bbox[1], 4),
                    "w": round(bbox[2], 4),
                    "h": round(bbox[3], 4),
                })

        emit({"type": "tracks", "camera_slug": slug, "objects": objects})

        now = time.time()
        for label, (score, (bx, by, bw, bh)) in best_per_label.items():
            st = seen.get(label)
            if st is None or (now - st.last_emit) > DETECTION_DEBOUNCE_SEC:
                emit({
                    "type": "detection",
                    "camera_slug": slug,
                    "label": label,
                    "score": round(score, 3),
                    "x": round(bx, 3),
                    "y": round(by, 3),
                    "w": round(bw, 3),
                    "h": round(bh, 3),
                })
                seen[label] = SeenLabel(last_seen=now, last_emit=now)
            else:
                st.last_seen = now
        for k in list(seen.keys()):
            if now - seen[k].last_seen > 10:
                del seen[k]


if __name__ == "__main__":
    sys.exit(main())
