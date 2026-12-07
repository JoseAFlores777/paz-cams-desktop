"""
El Calvario Studio — Tracker sidecar.

Lee RTSP, detecta personas/objetos con YOLOv8 y le da a cada uno un número
que se mantiene entre cuadros (BoT-SORT, que además compensa el movimiento
de la propia cámara). Emite mensajes JSON por stdout, una línea por mensaje:

  {"type":"started","camera_slug":"...","device":"mps"}
  {"type":"tracks","camera_slug":"...","objects":[
      {"id":3,"label":"person","score":0.91,"x":0.12,"y":0.30,"w":0.18,"h":0.52,
       "look":[0.0,0.12,...]}, ...]}
  {"type":"detection","camera_slug":"...","label":"person","score":0.91,
   "x":0.12,"y":0.30,"w":0.18,"h":0.52}
  {"type":"error","camera_slug":"...","message":"..."}
  {"type":"stopped","camera_slug":"..."}

"tracks" sale en cada cuadro analizado, aunque venga vacío: así Rust sabe
cuándo dejó de ver a quien sigue. "look" son los colores de la ropa (ver
`look_of`): BoT-SORT numera solo por posición, y cuando dos personas se
cruzan a veces les cambia el número; con "look" Rust reconoce a quien sigue.
"detection" sale una vez por etiqueta cada pocos segundos y alimenta el
historial de eventos. Rust decide a quién seguir y mueve la cámara
(autotrack.rs).

Uso:
  tracker --slug optica_entrada --rtsp rtsp://... --model /ruta/yolov8n.pt
  tracker --check --model /ruta/yolov8n.pt   # prueba el empaquetado, sin cámara
"""

from __future__ import annotations

import argparse
import json
import multiprocessing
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
# Solo personas: en el templo un auto, un perro o un bolso no se siguen, y
# sus cajas ("Seguir: Bolso") solo confunden al operador. También es lo único
# que queda en el historial.
ALLOWED_LABELS = {"person"}

# Re-emitir 'detection' como nuevo evento si pasan estos segundos sin verlo.
DETECTION_DEBOUNCE_SEC = 5.0

# Cuadros que BoT-SORT conserva a alguien que dejó de ver (tapado por otra
# persona, una columna...) antes de darle un número nuevo. ~2 s a 30 fps.
TRACK_BUFFER = 60

# Confianza mínima de lo que recibe BoT-SORT. Con las detecciones dudosas
# (0.1-0.25) sigue a alguien que se ve borroso, de lado o medio tapado; con
# --conf (0.4) lo soltaba, sobre todo mientras la cámara gira. Ultralytics
# usa 0.1 para seguir por lo mismo. Igual, un número se muestra solo después
# de verse una vez con --conf, así que lo dudoso no aparece como persona.
TRACK_CONF = 0.1
# Un número que no se ve en este tiempo se olvida (y si vuelve, tendrá que
# verse con --conf otra vez).
SHOWN_FORGET_SEC = 30.0

# Apariencia ("look"): histograma de colores de la ropa. 8 tonos x 3
# saturaciones para lo que tiene color, y 4 grises (de negro a blanco) para
# lo que no. Suma 1. Debajo de LOOK_MIN_SAT o LOOK_MIN_VAL cuenta como gris.
LOOK_HUES = 8
LOOK_SATS = 3
LOOK_GRAYS = 4
LOOK_MIN_SAT = 50
LOOK_MIN_VAL = 40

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


def look_of(frame, x1: float, y1: float, x2: float, y2: float, person: bool) -> Optional[list]:
    """Colores de la ropa dentro de una caja (en píxeles del cuadro).

    En una persona mira el torso: debajo de la cabeza, arriba de la cintura y
    sin los costados, donde están los brazos y el fondo. En otros objetos, el
    centro. `None` si la caja es muy chica para decir algo.
    """
    top, bottom, side = (0.18, 0.55, 0.22) if person else (0.2, 0.8, 0.2)
    bw, bh = x2 - x1, y2 - y1
    h, w = frame.shape[:2]
    ys, ye = max(0, int(y1 + bh * top)), min(h, int(y1 + bh * bottom))
    xs, xe = max(0, int(x1 + bw * side)), min(w, int(x2 - bw * side))
    if ye - ys < 4 or xe - xs < 4:
        return None
    hsv = cv2.cvtColor(frame[ys:ye, xs:xe], cv2.COLOR_BGR2HSV).reshape(-1, 3).astype(np.int32)
    hue, sat, val = hsv[:, 0], hsv[:, 1], hsv[:, 2]
    color = (sat >= LOOK_MIN_SAT) & (val >= LOOK_MIN_VAL)
    # Corrido medio tono: el rojo (0 y 179 en OpenCV) cae en un solo grupo.
    hue_bin = ((hue[color] + 180 // LOOK_HUES // 2) % 180) * LOOK_HUES // 180
    sat_bin = np.minimum((sat[color] - LOOK_MIN_SAT) * LOOK_SATS // (256 - LOOK_MIN_SAT), LOOK_SATS - 1)
    gray_bin = np.minimum(val[~color] * LOOK_GRAYS // 256, LOOK_GRAYS - 1)
    n_color = LOOK_HUES * LOOK_SATS
    hist = np.concatenate([
        np.bincount(hue_bin * LOOK_SATS + sat_bin, minlength=n_color),
        np.bincount(gray_bin, minlength=LOOK_GRAYS),
    ]).astype(np.float64)
    total = hist.sum()
    if total == 0:
        return None
    return [round(float(v), 3) for v in hist / total]


def pick_device(requested: str) -> str:
    if requested != "auto":
        return requested
    import torch  # type: ignore

    if torch.backends.mps.is_available():
        return "mps"
    if torch.cuda.is_available():
        return "cuda"
    return "cpu"


def self_check(model, tracker_cfg: str, class_ids: list[int], device: str) -> int:  # type: ignore[no-untyped-def]
    """Prueba lo que el empaquetado suele dejar afuera sin aviso:
    el operador nms de torchvision (sin él falla cada cuadro) y lap, que
    BoT-SORT importa al seguir (sin él ultralytics intenta instalarlo con pip).
    Emite {"type":"check","ok":...} y devuelve el código de salida."""
    try:
        import numpy as np  # type: ignore
        import torch  # type: ignore
        import torchvision  # type: ignore

        boxes = torch.tensor([[0.0, 0.0, 10.0, 10.0], [1.0, 1.0, 11.0, 11.0]])
        torchvision.ops.nms(boxes, torch.tensor([0.9, 0.8]), 0.5)
        frame = np.zeros((360, 640, 3), dtype=np.uint8)
        for _ in range(2):
            model.track(
                frame,
                persist=True,
                tracker=tracker_cfg,
                conf=TRACK_CONF,
                classes=class_ids,
                device=device,
                verbose=False,
            )
    except Exception as e:
        emit({"type": "check", "ok": False, "device": device, "message": str(e)})
        return 1
    emit({"type": "check", "ok": True, "device": device})
    return 0


def shows(shown: dict[int, float], track_id: int, score: float, conf: float, now: float) -> bool:
    """Si un número sale en "tracks": desde la primera vez que se ve con
    `conf`, aunque después se vea dudoso (borroso, de lado). Anota que se vio."""
    if track_id in shown or score >= conf:
        shown[track_id] = now
        return True
    return False


def forget_unseen(shown: dict[int, float], now: float) -> None:
    """Olvida los números que no se ven hace `SHOWN_FORGET_SEC`."""
    for track_id in [i for i, t in shown.items() if now - t > SHOWN_FORGET_SEC]:
        del shown[track_id]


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
    parser.add_argument("--slug")
    parser.add_argument("--rtsp")
    parser.add_argument("--model", default="yolov8n.pt", help="Ruta al modelo YOLO")
    parser.add_argument("--conf", type=float, default=0.4)
    parser.add_argument("--device", default="auto", help="auto, mps, cuda o cpu")
    parser.add_argument(
        "--check",
        action="store_true",
        help="Prueba el empaquetado sin cámara: analiza dos cuadros vacíos y sale",
    )
    args = parser.parse_args()
    if not args.check and not (args.slug and args.rtsp):
        parser.error("faltan --slug y --rtsp")

    slug = args.slug or "check"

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

    if args.check:
        return self_check(model, tracker_cfg, class_ids, pick_device(args.device))

    cap = open_capture(args.rtsp)
    if cap is None:
        emit_error(slug, f"No se pudo abrir RTSP {args.rtsp}")
        return 1
    reader = LatestFrame(args.rtsp, slug, cap)
    reader.start()

    device = pick_device(args.device)
    started = False
    seen: dict[str, SeenLabel] = {}
    # Números ya vistos alguna vez con --conf: cuándo se vieron por última vez.
    shown: dict[int, float] = {}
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
                conf=min(TRACK_CONF, args.conf),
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
        now = time.time()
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
                if score >= args.conf:
                    prev = best_per_label.get(label)
                    if prev is None or score > prev[0]:
                        best_per_label[label] = (score, bbox)
                # Sin número todavía = recién visto, BoT-SORT aún no lo confirma.
                if box.id is None:
                    continue
                track_id = int(box.id[0].item())
                if not shows(shown, track_id, score, args.conf, now):
                    continue
                obj = {
                    "id": track_id,
                    "label": label,
                    "score": round(score, 3),
                    "x": round(bbox[0], 4),
                    "y": round(bbox[1], 4),
                    "w": round(bbox[2], 4),
                    "h": round(bbox[3], 4),
                }
                look = look_of(frame, x1, y1, x2, y2, label == "person")
                if look is not None:
                    obj["look"] = look
                objects.append(obj)

        emit({"type": "tracks", "camera_slug": slug, "objects": objects})
        forget_unseen(shown, now)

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
    # Empaquetado, el proceso auxiliar de multiprocessing (lo arranca torch)
    # vuelve a lanzar este ejecutable con "-c from multiprocessing...". Sin
    # esto le llega a argparse, falla y Python avisa que pueden quedar
    # recursos sin liberar. Fuera de PyInstaller no hace nada.
    multiprocessing.freeze_support()
    sys.exit(main())
