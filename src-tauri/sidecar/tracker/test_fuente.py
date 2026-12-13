"""Pruebas de la entrada de video de la cámara fija (NDI) y sus fotos.

  .venv/bin/python -m unittest test_fuente -v

No necesitan NDI ni una cámara: la conversión de los cuadros, las fotos
chicas y las opciones.
"""
import base64
import contextlib
import io
import unittest

import cv2
import numpy as np

from tracker import frame_from_bgrx, parse_args, snapshot_data_url


class FuenteTest(unittest.TestCase):
    def test_convierte_un_cuadro_ndi_con_relleno_por_fila(self):
        w, h, stride = 3, 2, 16  # 12 bytes de píxeles y 4 de relleno por fila
        raw = np.full((h, stride), 99, dtype=np.uint8)
        for y in range(h):
            for x in range(w):
                raw[y, x * 4 : x * 4 + 4] = [10 * x, 20 * y, 200, 255]  # B, G, R, X
        frame = frame_from_bgrx(raw.ravel(), w, h, stride)
        self.assertEqual(frame.shape, (2, 3, 3))
        self.assertEqual(frame[1, 2].tolist(), [20, 20, 200])
        self.assertTrue(frame.flags["C_CONTIGUOUS"], "OpenCV y YOLO quieren el cuadro seguido en memoria")

    def test_la_foto_es_chica_y_conserva_la_forma(self):
        frame = np.zeros((1080, 1920, 3), dtype=np.uint8)
        frame[:, 960:] = (0, 0, 255)
        url = snapshot_data_url(frame)
        self.assertTrue(url.startswith("data:image/jpeg;base64,"))
        jpg = np.frombuffer(base64.b64decode(url.split(",", 1)[1]), dtype=np.uint8)
        img = cv2.imdecode(jpg, cv2.IMREAD_COLOR)
        self.assertEqual(img.shape[:2], (270, 480))
        self.assertGreater(img[135, 400, 2], 200)
        self.assertLess(len(url), 60_000)
        # Un cuadro chico no se agranda.
        small = snapshot_data_url(np.zeros((90, 160, 3), dtype=np.uint8))
        img = cv2.imdecode(np.frombuffer(base64.b64decode(small.split(",", 1)[1]), np.uint8), cv2.IMREAD_COLOR)
        self.assertEqual(img.shape[:2], (90, 160))

    def test_opciones(self):
        a = parse_args(["--slug", "vista-general", "--ndi", "MESA (Cámara)", "--snapshot-every", "0.5"])
        self.assertEqual((a.ndi, a.rtsp, a.snapshot_every, a.ndi_ip), ("MESA (Cámara)", None, 0.5, ""))
        a = parse_args(["--slug", "altar", "--rtsp", "rtsp://x/2"])
        self.assertEqual(a.snapshot_every, 0.0, "las PTZ no mandan fotos")
        self.assertTrue(parse_args(["--list-ndi", "--ndi-ip", "192.168.0.40"]).list_ndi)
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                parse_args(["--slug", "x"])
            with self.assertRaises(SystemExit):
                parse_args(["--slug", "x", "--rtsp", "rtsp://x", "--ndi", "y"])
            with self.assertRaises(SystemExit):
                parse_args(["--slug", "x", "--webcam", "0", "--ndi", "y"])
            with self.assertRaises(SystemExit):
                parse_args(["--slug", "x", "--webcam", "-1"])

    def test_webcam(self):
        a = parse_args(["--slug", "vista-general", "--webcam", "0", "--snapshot-every", "0.5"])
        self.assertEqual((a.webcam, a.rtsp, a.ndi), (0, None, None), "la webcam 0 cuenta aunque sea cero")
        self.assertTrue(parse_args(["--list-webcams"]).list_webcams)

    def test_sin_webcams_la_lista_sale_vacia(self):
        import tracker

        class Cerrada:
            def isOpened(self):
                return False

            def release(self):
                pass

        abiertas = []
        original = tracker.cv2.VideoCapture
        tracker.cv2.VideoCapture = lambda i, *_: abiertas.append(i) or Cerrada()
        try:
            self.assertEqual(tracker.list_webcams(3), [])
        finally:
            tracker.cv2.VideoCapture = original
        self.assertEqual(abiertas, [0, 1, 2])


if __name__ == "__main__":
    unittest.main()
