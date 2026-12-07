"""
Paz Cams — Tracker sidecar.

Lee RTSP, detecta personas/objetos con YOLOv8 y emite mensajes JSON
por stdout (una línea por mensaje):

  {"type":"started","camera_slug":"..."}
  {"type":"detection","camera_slug":"...","label":"person","score":0.91,
   "x":0.12,"y":0.30,"w":0.18,"h":0.52}
  {"type":"track_offset","camera_slug":"...","dx":-0.20,"dy":0.05}
  {"type":"error","camera_slug":"...","message":"..."}
  {"type":"stopped","camera_slug":"..."}

El proceso Rust (tracker.rs) consume estas líneas, persiste detecciones
y reenvía track_offset al auto-tracker que mueve la cámara vía VISCA.

Uso:
  tracker --slug optica_entrada --rtsp rtsp://... --tracking 1
"""

from __future__ import annotations

import argparse
import json
import signal
import sys
import time
from dataclasses import dataclass
from typing import Optional

import cv2  # type: ignore
import numpy as np  # type: ignore


# Etiquetas COCO que nos interesan (las demás se descartan).
ALLOWED_LABELS = {"person", "car", "motorcycle", "bicycle", "dog", "cat", "backpack", "handbag"}

# Re-emitir 'detection' como nuevo evento si pasan estos segundos sin verlo.
DETECTION_DEBOUNCE_SEC = 5.0

# Detector frame skip: corremos YOLO cada N frames para reducir CPU.
FRAME_SKIP = 2


@dataclass
class TrackedObject:
    label: str
    last_seen: float
    last_emit: float


def emit(obj: dict) -> None:
    """Imprime una línea JSON al stdout y flushea inmediatamente."""
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def emit_error(slug: str, message: str) -> None:
    emit({"type": "error", "camera_slug": slug, "message": message})


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--slug", required=True)
    parser.add_argument("--rtsp", required=True)
    parser.add_argument("--tracking", default="0", choices=["0", "1"])
    parser.add_argument("--model", default="yolov8n.pt", help="Modelo YOLO (n=nano más rápido)")
    parser.add_argument("--conf", type=float, default=0.45)
    args = parser.parse_args()

    slug = args.slug
    do_tracking = args.tracking == "1"

    # Manejo de señales para cierre limpio
    def _on_term(_sig, _frame):  # type: ignore[no-untyped-def]
        emit({"type": "stopped", "camera_slug": slug})
        sys.exit(0)

    signal.signal(signal.SIGTERM, _on_term)
    signal.signal(signal.SIGINT, _on_term)

    # Cargar modelo (lazy import para arrancar rápido al start)
    try:
        from ultralytics import YOLO  # type: ignore
    except ImportError as e:
        emit_error(slug, f"Falta ultralytics: {e}")
        return 1

    try:
        model = YOLO(args.model)
    except Exception as e:
        emit_error(slug, f"No se pudo cargar modelo {args.model}: {e}")
        return 1

    cap = open_capture(args.rtsp)
    if cap is None:
        emit_error(slug, f"No se pudo abrir RTSP {args.rtsp}")
        return 1

    emit({"type": "started", "camera_slug": slug})

    seen: dict[str, TrackedObject] = {}
    frame_idx = 0
    last_reconnect = 0.0

    while True:
        ok, frame = cap.read()
        if not ok or frame is None:
            now = time.time()
            if now - last_reconnect > 5.0:
                emit_error(slug, "Stream caído, reconectando...")
                last_reconnect = now
                cap.release()
                time.sleep(2)
                cap = open_capture(args.rtsp)
                if cap is None:
                    time.sleep(5)
            continue

        frame_idx += 1
        if frame_idx % FRAME_SKIP != 0:
            continue

        # YOLO inference
        try:
            results = model(frame, conf=args.conf, verbose=False)
        except Exception as e:
            emit_error(slug, f"Inference error: {e}")
            time.sleep(1)
            continue

        h, w = frame.shape[:2]
        if h == 0 or w == 0:
            continue

        # El primer (mejor) detection de cada label que nos interesa
        best_per_label: dict[str, tuple[float, tuple[float, float, float, float]]] = {}

        for r in results:
            if r.boxes is None:
                continue
            for box in r.boxes:
                cls_id = int(box.cls[0].item())
                label = model.names.get(cls_id, str(cls_id))
                if label not in ALLOWED_LABELS:
                    continue
                score = float(box.conf[0].item())
                x1, y1, x2, y2 = box.xyxy[0].tolist()
                bw = (x2 - x1) / w
                bh = (y2 - y1) / h
                bx = x1 / w
                by = y1 / h
                # Centro de la box, normalizado [-1, 1] desde el centro del frame
                cx = (x1 + x2) / 2.0 / w  # 0..1
                cy = (y1 + y2) / 2.0 / h
                prev = best_per_label.get(label)
                if prev is None or score > prev[0]:
                    best_per_label[label] = (score, (bx, by, bw, bh))
                    # Para tracking, guardamos centro
                    best_per_label[f"_center_{label}"] = (cx, cy, 0, 0)  # type: ignore

        now = time.time()

        for label, (score, (bx, by, bw, bh)) in [
            (k, v) for k, v in best_per_label.items() if not k.startswith("_")
        ]:
            tracked = seen.get(label)
            should_emit = (
                tracked is None or (now - tracked.last_emit) > DETECTION_DEBOUNCE_SEC
            )
            if should_emit:
                emit({
                    "type": "detection",
                    "camera_slug": slug,
                    "label": label,
                    "score": round(float(score), 3),
                    "x": round(float(bx), 3),
                    "y": round(float(by), 3),
                    "w": round(float(bw), 3),
                    "h": round(float(bh), 3),
                })
                seen[label] = TrackedObject(label=label, last_seen=now, last_emit=now)
            else:
                tracked.last_seen = now  # type: ignore[union-attr]

        # Limpiar objetos que llevan rato sin verse
        for k in list(seen.keys()):
            if now - seen[k].last_seen > 10:
                del seen[k]

        # Auto-tracking: priorizamos persona, si no hay persona usamos lo que haya
        if do_tracking:
            target_center = best_per_label.get("_center_person")
            if target_center is None:
                # fallback: primer objeto detectado
                for k, v in best_per_label.items():
                    if k.startswith("_center_"):
                        target_center = v
                        break

            if target_center is not None:
                cx, cy, _, _ = target_center  # type: ignore[misc]
                # Convertir a offset desde el centro: -1..1
                dx = (cx * 2.0) - 1.0
                dy = (cy * 2.0) - 1.0
                emit({
                    "type": "track_offset",
                    "camera_slug": slug,
                    "dx": round(float(dx), 3),
                    "dy": round(float(dy), 3),
                })

    return 0


def open_capture(rtsp_url: str) -> Optional["cv2.VideoCapture"]:
    """Abre RTSP con timeout y buffer pequeño para baja latencia."""
    # OpenCV con FFmpeg backend: usar TCP para RTSP (más confiable que UDP en LAN saturada)
    import os
    os.environ.setdefault("OPENCV_FFMPEG_CAPTURE_OPTIONS", "rtsp_transport;tcp|stimeout;5000000")
    cap = cv2.VideoCapture(rtsp_url, cv2.CAP_FFMPEG)
    if not cap.isOpened():
        return None
    cap.set(cv2.CAP_PROP_BUFFERSIZE, 1)
    return cap


if __name__ == "__main__":
    sys.exit(main())
