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
  {"type":"snapshot","camera_slug":"...","jpeg":"data:image/jpeg;base64,..."}
  {"type":"ndi_sources","names":["EQUIPO (Cámara)", ...]}
  {"type":"webcams","devices":[{"index":0,"width":1280,"height":720}, ...]}

"tracks" sale en cada cuadro analizado, aunque venga vacío: así Rust sabe
cuándo dejó de ver a quien sigue. "look" son los colores de la ropa (ver
`look_of`): BoT-SORT numera solo por posición, y cuando dos personas se
cruzan a veces les cambia el número; con "look" Rust reconoce a quien sigue.
"detection" sale una vez por etiqueta cada pocos segundos y alimenta el
historial de eventos. "snapshot" (con --snapshot-every) es una foto chica del
cuadro: la cámara fija (vista general) puede llegar por NDI, que la interfaz
no sabe mostrar, así que se ve con estas fotos. Rust decide a quién seguir y mueve la cámara
(autotrack.rs).

Uso:
  tracker --slug optica_entrada --rtsp rtsp://... --model /ruta/yolov8n.pt
  tracker --slug vista-general --ndi "EQUIPO (Cámara)" --snapshot-every 0.5 --model ...
  tracker --slug vista-general --webcam 0 --snapshot-every 0.5 --model ...
  tracker --list-ndi                         # las fuentes NDI de la red, y sale
  tracker --list-webcams                     # las webcams conectadas, y sale
  tracker --check --model /ruta/yolov8n.pt   # prueba el empaquetado, sin cámara
"""

from __future__ import annotations

import argparse
import base64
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
# Una persona de pie entera tiene la caja más de CUT_ASPECT veces más alta
# que ancha; con menos, puede ser que se le vea solo de la cintura o del pecho
# para arriba (detrás del púlpito). Para esas cajas va además `look_top`: la
# ropa mirando el torso en la parte de abajo de la caja (CUT_TORSO: arriba,
# abajo y costados, en fracciones de la caja).
CUT_ASPECT = 2.0
CUT_TORSO = (0.4, 0.95, 0.22)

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


# Webcam (cámara fija conectada a la PC por USB): hasta qué número buscar con
# --list-webcams, y qué tamaño pedirle (sin pedirlo, muchas dan 640×480 y a
# esa resolución se ve muy chica a la gente del fondo).
WEBCAM_MAX_INDEX = 6
WEBCAM_WIDTH = 1280
WEBCAM_HEIGHT = 720


def webcam_backend() -> int:
    """En Windows, DirectShow: abre más rápido que Media Foundation y no
    tarda en soltar la cámara. En Mac y Linux, el de siempre."""
    return cv2.CAP_DSHOW if sys.platform == "win32" else cv2.CAP_ANY


def open_webcam(index: int) -> Optional["cv2.VideoCapture"]:
    cap = cv2.VideoCapture(index, webcam_backend())
    if not cap.isOpened():
        cap.release()
        return None
    cap.set(cv2.CAP_PROP_FRAME_WIDTH, WEBCAM_WIDTH)
    cap.set(cv2.CAP_PROP_FRAME_HEIGHT, WEBCAM_HEIGHT)
    cap.set(cv2.CAP_PROP_BUFFERSIZE, 1)
    return cap


def list_webcams(max_index: int = WEBCAM_MAX_INDEX) -> list:
    """Las webcams que abren y dan un cuadro, por número (OpenCV no sabe sus
    nombres). Una que otro programa está usando puede no aparecer."""
    found = []
    for index in range(max_index):
        cap = open_webcam(index)
        if cap is None:
            continue
        try:
            ok, frame = cap.read()
            if ok and frame is not None:
                h, w = frame.shape[:2]
                found.append({"index": index, "width": int(w), "height": int(h)})
        finally:
            cap.release()
    return found


class LatestFrame:
    """Lee el RTSP en un hilo aparte y guarda solo el último cuadro.

    Si el análisis es más lento que la cámara, se saltan cuadros en vez de
    acumularlos: el detector siempre mira lo que está pasando ahora.
    """

    def __init__(self, url: str, slug: str, cap: "cv2.VideoCapture", reopen=None) -> None:  # type: ignore[no-untyped-def]
        self.url = url
        self.slug = slug
        # Cómo volver a abrirla si se cae (por defecto, como RTSP).
        self._reopen = reopen or (lambda: open_capture(url))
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
            self.cap = self._reopen()

    def latest(self, after_seq: int):
        """El cuadro más nuevo que `after_seq`, o (None, after_seq) si no hay."""
        with self._lock:
            if self._seq == after_seq:
                return None, after_seq
            return self._frame, self._seq


# NDI: cuánto esperar a que aparezca la fuente en la red antes de avisar, y
# sin cuadros nuevos cuánto antes de reconectar.
NDI_FIND_SEC = 10.0
NDI_STALL_SEC = 5.0
# Cuánto buscar fuentes con --list-ndi.
NDI_LIST_SEC = 3.0
# Las fotos de --snapshot-every: ancho en píxeles y calidad JPEG.
SNAPSHOT_WIDTH = 480
SNAPSHOT_QUALITY = 70


def frame_from_bgrx(buf, width: int, height: int, stride: int):
    """Un cuadro BGR de OpenCV a partir de lo que entrega NDI en BGRX: 4 bytes
    por píxel y `stride` bytes por fila (puede haber relleno al final)."""
    rows = np.frombuffer(buf, dtype=np.uint8)[: height * stride].reshape(height, stride)
    return np.ascontiguousarray(rows[:, : width * 4].reshape(height, width, 4)[:, :, :3])


def snapshot_data_url(frame, width: int = SNAPSHOT_WIDTH, quality: int = SNAPSHOT_QUALITY) -> Optional[str]:
    """El cuadro achicado a `width` de ancho, como JPEG en una data URL."""
    h, w = frame.shape[:2]
    if w == 0 or h == 0:
        return None
    if w > width:
        frame = cv2.resize(frame, (width, max(1, round(h * width / w))), interpolation=cv2.INTER_AREA)
    ok, jpg = cv2.imencode(".jpg", frame, [cv2.IMWRITE_JPEG_QUALITY, quality])
    if not ok:
        return None
    return "data:image/jpeg;base64," + base64.b64encode(jpg.tobytes()).decode("ascii")


def import_ndi():
    """cyndilib (trae la biblioteca de NDI). Importarlo cuesta: solo cuando
    hace falta. Lanza ImportError con un mensaje para el operador."""
    try:
        import cyndilib  # type: ignore  # noqa: F401
        from cyndilib.finder import Finder  # type: ignore
        from cyndilib.receiver import Receiver  # type: ignore
        from cyndilib.video_frame import VideoFrameSync  # type: ignore
        from cyndilib.wrapper.ndi_recv import RecvBandwidth, RecvColorFormat  # type: ignore
    except Exception as e:  # ImportError, o la biblioteca nativa no carga
        raise ImportError(f"No se puede recibir NDI en este equipo ({e}). Usa la dirección RTSP de la cámara.") from e
    return Finder, Receiver, VideoFrameSync, RecvBandwidth, RecvColorFormat


def ndi_finder(Finder, extra_ips: str = ""):  # type: ignore[no-untyped-def]
    """Busca fuentes en la red (mDNS) y, si se dan, en esas IP (separadas por
    coma): sirve cuando la cámara está en otra subred o la red no deja pasar
    mDNS."""
    if extra_ips:
        return Finder(show_local_sources=True, extra_ips=extra_ips)
    return Finder()


def list_ndi_sources(wait: float = NDI_LIST_SEC, extra_ips: str = "") -> list:
    Finder, *_ = import_ndi()
    finder = ndi_finder(Finder, extra_ips)
    finder.open()
    try:
        deadline = time.time() + wait
        while time.time() < deadline:
            finder.wait_for_sources(timeout=0.5)
            finder.update_sources()
        return sorted(finder.get_source_names())
    finally:
        finder.close()


class NdiFrames:
    """Como `LatestFrame`, pero recibe una fuente NDI (la cámara fija).

    NDI entrega el último cuadro cuando se le pide (FrameSync): un cuadro es
    nuevo si cambió su marca de tiempo. Si la fuente no aparece o deja de
    mandar, avisa y vuelve a conectarse.
    """

    def __init__(self, name: str, slug: str, extra_ips: str = "") -> None:
        self.name = name
        self.slug = slug
        self.extra_ips = extra_ips
        self._lock = threading.Lock()
        self._frame = None
        self._seq = 0
        self._ndi = import_ndi()

    def start(self) -> None:
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self) -> None:
        Finder, Receiver, VideoFrameSync, RecvBandwidth, RecvColorFormat = self._ndi
        finder = ndi_finder(Finder, self.extra_ips)
        finder.open()
        last_error = 0.0

        def warn(message: str) -> None:
            nonlocal last_error
            now = time.time()
            if now - last_error > 5.0:
                emit_error(self.slug, message)
                last_error = now

        while True:
            source = None
            deadline = time.time() + NDI_FIND_SEC
            while source is None and time.time() < deadline:
                finder.wait_for_sources(timeout=1.0)
                finder.update_sources()
                source = finder.get_source(self.name)
            if source is None:
                warn(f"No se encuentra la fuente NDI «{self.name}». ¿Está encendida y en la misma red?")
                continue
            receiver = Receiver(
                color_format=RecvColorFormat.BGRX_BGRA,
                bandwidth=RecvBandwidth.highest,
                recv_name="El Calvario Studio",
            )
            video = VideoFrameSync()
            receiver.frame_sync.set_video_frame(video)
            receiver.set_source(source)
            last_stamp = None
            last_new = time.time()
            while time.time() - last_new < NDI_STALL_SEC:
                time.sleep(1 / 60)
                receiver.frame_sync.capture_video()
                width, height = video.xres, video.yres
                stamp = video.get_timestamp_posix()
                if width == 0 or height == 0 or stamp == last_stamp:
                    continue
                last_stamp = stamp
                last_new = time.time()
                frame = frame_from_bgrx(video.get_array(), width, height, video.get_line_stride())
                with self._lock:
                    self._frame = frame
                    self._seq += 1
            warn("La fuente NDI dejó de mandar video, reconectando...")
            receiver.disconnect()

    def latest(self, after_seq: int):
        with self._lock:
            if self._seq == after_seq:
                return None, after_seq
            return self._frame, self._seq


def cut_off(x1: float, y1: float, x2: float, y2: float) -> bool:
    """Si la caja de una persona puede estar cortada abajo: más ancha de lo
    que es alguien de pie entero (detrás de un púlpito o una mesa solo se le
    ve de la cintura o del pecho para arriba)."""
    bw, bh = x2 - x1, y2 - y1
    return bw > 0 and bh / bw < CUT_ASPECT


def look_of(frame, x1: float, y1: float, x2: float, y2: float, person: bool, top_half: bool = False) -> Optional[list]:
    """Colores de la ropa dentro de una caja (en píxeles del cuadro).

    En una persona mira el torso: debajo de la cabeza, arriba de la cintura y
    sin los costados, donde están los brazos y el fondo. En otros objetos, el
    centro. `None` si la caja es muy chica para decir algo.

    `top_half`: la caja es solo la parte de arriba de la persona (ver
    `cut_off`), así que el torso es la parte de abajo de la caja.
    """
    if person and top_half:
        top, bottom, side = CUT_TORSO
    else:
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


def cudnn_without_convolutions() -> None:
    """El instalador con GPU no trae las partes de cuDNN para convoluciones
    (pesan casi 1 GB y el instalador no pasa de 2 GB). Sin ellas hay que
    apagar cuDNN, y torch hace las convoluciones con CUDA solo."""
    import os

    import torch  # type: ignore

    lib = os.path.join(os.path.dirname(torch.__file__), "lib")
    if os.path.isdir(lib) and not any(n.startswith("cudnn_ops") for n in os.listdir(lib)):
        torch.backends.cudnn.enabled = False


def cuda_problem() -> Optional[str]:
    """Por qué la tarjeta NVIDIA no sirve para detectar, o None si sirve.
    torch.cuda.is_available() dice que sí aunque el torch empaquetado no
    traiga código para esa tarjeta (pasa con las viejas, como la GTX 1050):
    el fallo llega recién en el primer cuadro. Aquí se prueba antes con lo
    mismo que usa YOLO: una cuenta en la tarjeta y el nms de torchvision."""
    try:
        import torch  # type: ignore
        import torchvision  # type: ignore

        cudnn_without_convolutions()
        boxes = torch.tensor([[0.0, 0.0, 10.0, 10.0], [1.0, 1.0, 11.0, 11.0]], device="cuda")
        keep = torchvision.ops.nms(boxes, torch.tensor([0.9, 0.8], device="cuda"), 0.5)
        (boxes * 2).sum().item()
        keep.cpu()
        # Una convolución, como las de YOLO.
        x = torch.ones((1, 3, 32, 32), device="cuda")
        w = torch.ones((4, 3, 3, 3), device="cuda")
        torch.nn.functional.conv2d(x, w, padding=1).sum().item()
        return None
    except Exception as e:  # noqa: BLE001
        return str(e).strip().splitlines()[0] if str(e).strip() else type(e).__name__


def pick_device(requested: str, slug: Optional[str] = None) -> str:
    if requested != "auto":
        if requested.startswith("cuda"):
            try:
                cudnn_without_convolutions()
            except Exception:  # noqa: BLE001
                pass
        return requested
    import torch  # type: ignore

    if torch.backends.mps.is_available():
        return "mps"
    if torch.cuda.is_available():
        problem = cuda_problem()
        if problem is None:
            return "cuda"
        if slug is not None:
            name = torch.cuda.get_device_name(0)
            emit_error(slug, f"Falló la GPU ({name}), sigo con la CPU: {problem}")
    return "cpu"


def device_name(device: str) -> Optional[str]:
    """El nombre de la tarjeta que se usa, para mostrarlo en la app."""
    if device != "cuda":
        return None
    try:
        import torch  # type: ignore

        return torch.cuda.get_device_name(0)
    except Exception:  # noqa: BLE001
        return None


def self_check(model, tracker_cfg: str, class_ids: list[int], device: str) -> int:  # type: ignore[no-untyped-def]
    """Prueba lo que el empaquetado suele dejar afuera sin aviso:
    el operador nms de torchvision (sin él falla cada cuadro) y lap, que
    BoT-SORT importa al seguir (sin él ultralytics intenta instalarlo con pip).
    También si carga NDI (cyndilib), pero sin él no falla: "ndi" dice si está.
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
    # NDI es opcional (la cámara fija también va por RTSP): si no carga, se
    # avisa sin fallar.
    try:
        import_ndi()
        ndi = None
    except ImportError as e:
        ndi = str(e)
    emit({"type": "check", "ok": True, "device": device, "ndi": ndi is None, **({"ndi_error": ndi} if ndi else {})})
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


def parse_args(argv=None):  # type: ignore[no-untyped-def]
    parser = argparse.ArgumentParser()
    parser.add_argument("--slug")
    parser.add_argument("--rtsp")
    parser.add_argument("--ndi", help="Nombre de una fuente NDI, en vez de --rtsp")
    parser.add_argument("--ndi-ip", default="", help="IP donde buscar fuentes NDI, además de la red")
    parser.add_argument("--webcam", type=int, help="Número de una webcam conectada, en vez de --rtsp")
    parser.add_argument(
        "--snapshot-every",
        type=float,
        default=0.0,
        help="Segundos entre fotos chicas del cuadro (0: ninguna)",
    )
    parser.add_argument("--list-ndi", action="store_true", help="Lista las fuentes NDI de la red y sale")
    parser.add_argument("--list-webcams", action="store_true", help="Lista las webcams conectadas y sale")
    parser.add_argument("--model", default="yolov8n.pt", help="Ruta al modelo YOLO")
    parser.add_argument("--conf", type=float, default=0.4)
    parser.add_argument("--device", default="auto", help="auto, mps, cuda o cpu")
    parser.add_argument(
        "--check",
        action="store_true",
        help="Prueba el empaquetado sin cámara: analiza dos cuadros vacíos y sale",
    )
    args = parser.parse_args(argv)
    sources = [s for s in (args.rtsp, args.ndi, args.webcam) if s is not None]
    if len(sources) > 1:
        parser.error("solo una fuente: --rtsp, --ndi o --webcam")
    if args.webcam is not None and args.webcam < 0:
        parser.error("--webcam es un número desde 0")
    if not args.check and not args.list_ndi and not args.list_webcams and not (args.slug and sources):
        parser.error("faltan --slug y --rtsp (o --ndi o --webcam)")
    return args


def main() -> int:
    args = parse_args()
    if args.list_ndi:
        try:
            names = list_ndi_sources(extra_ips=args.ndi_ip)
        except ImportError as e:
            emit_error("ndi", str(e))
            return 1
        emit({"type": "ndi_sources", "names": names})
        return 0
    if args.list_webcams:
        emit({"type": "webcams", "devices": list_webcams()})
        return 0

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

    if args.ndi:
        try:
            reader = NdiFrames(args.ndi, slug, args.ndi_ip)
        except ImportError as e:
            emit_error(slug, str(e))
            return 1
    elif args.webcam is not None:
        index = args.webcam
        cap = open_webcam(index)
        if cap is None:
            emit_error(slug, f"No se pudo abrir la webcam {index + 1}. ¿Está conectada y ningún otro programa la usa?")
            return 1
        reader = LatestFrame(f"webcam {index}", slug, cap, reopen=lambda: open_webcam(index))
    else:
        cap = open_capture(args.rtsp)
        if cap is None:
            emit_error(slug, f"No se pudo abrir RTSP {args.rtsp}")
            return 1
        reader = LatestFrame(args.rtsp, slug, cap)
    reader.start()
    last_snapshot = 0.0

    device = pick_device(args.device, slug)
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
            emit({"type": "started", "camera_slug": slug, "device": device, "gpu": device_name(device)})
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
                if label == "person" and cut_off(x1, y1, x2, y2):
                    look_top = look_of(frame, x1, y1, x2, y2, True, top_half=True)
                    if look_top is not None:
                        obj["look_top"] = look_top
                objects.append(obj)

        emit({"type": "tracks", "camera_slug": slug, "objects": objects})
        if args.snapshot_every > 0 and now - last_snapshot >= args.snapshot_every:
            last_snapshot = now
            jpeg = snapshot_data_url(frame)
            if jpeg is not None:
                emit({"type": "snapshot", "camera_slug": slug, "jpeg": jpeg})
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
