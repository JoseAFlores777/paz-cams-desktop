"""Pruebas de look_of (los colores de la ropa) con imágenes inventadas.

  .venv/bin/python -m unittest test_look -v
"""
import time
import unittest

import numpy as np

from tracker import cut_off, look_of


def sim(a, b):
    """Parecido entre dos "look" (intersección de histogramas, 0 a 1)."""
    return sum(min(x, y) for x, y in zip(a, b))


def person(shirt_bgr, background_bgr=(40, 120, 40), size=(360, 640)):
    """Un cuadro con una "persona": camisa de un color, cabeza y pantalón
    oscuros, sobre un fondo de otro color. Devuelve el cuadro y su caja."""
    h, w = size
    frame = np.zeros((h, w, 3), np.uint8)
    frame[:] = background_bgr
    x1, y1, x2, y2 = 280, 60, 360, 300
    frame[y1:y1 + 40, x1 + 25:x2 - 25] = (60, 80, 120)  # cabeza
    frame[y1 + 40:y1 + 140, x1:x2] = shirt_bgr  # torso
    frame[y1 + 140:y2, x1 + 10:x2 - 10] = (30, 30, 30)  # pantalón
    return frame, (x1, y1, x2, y2)


class LookTest(unittest.TestCase):

    def test_detras_del_pulpito_mira_la_camisa(self):
        # José, 2026-12-14: detrás del púlpito no lo reconocía. Solo se le ve
        # del pecho para arriba: la caja termina donde empieza el púlpito.
        frame, box = person((0, 0, 200))
        entero = look_of(frame, *box, person=True)
        x1, y1, x2, _ = box
        frame[y1 + 110:, :] = (20, 60, 110)  # el púlpito, de madera
        cortada = (x1, y1, x2, y1 + 110)
        self.assertTrue(cut_off(*cortada))
        self.assertFalse(cut_off(*box))
        como_siempre = look_of(frame, *cortada, person=True)
        arriba = look_of(frame, *cortada, person=True, top_half=True)
        self.assertGreater(sim(arriba, entero), 0.7)
        self.assertGreater(sim(arriba, entero), sim(como_siempre, entero))
    def test_suma_uno_y_tiene_28_grupos(self):
        frame, box = person((0, 0, 200))
        look = look_of(frame, *box, person=True)
        self.assertEqual(len(look), 28)
        self.assertAlmostEqual(sum(look), 1.0, places=2)

    def test_distingue_camisas_de_otro_color(self):
        roja, box = person((0, 0, 200))
        azul, _ = person((200, 60, 0))
        blanca, _ = person((235, 235, 235))
        a, b, c = (look_of(f, *box, person=True) for f in (roja, azul, blanca))
        self.assertLess(sim(a, b), 0.2)
        self.assertLess(sim(a, c), 0.2)
        self.assertLess(sim(b, c), 0.2)

    def test_la_misma_camisa_con_otra_luz_se_parece(self):
        clara, box = person((0, 0, 200))
        oscura, _ = person((0, 0, 140))
        a, b = (look_of(f, *box, person=True) for f in (clara, oscura))
        self.assertGreater(sim(a, b), 0.7)

    def test_mira_el_torso_no_el_fondo_ni_la_cabeza(self):
        verde, box = person((0, 0, 200), background_bgr=(40, 120, 40))
        gris, _ = person((0, 0, 200), background_bgr=(128, 128, 128))
        a, b = (look_of(f, *box, person=True) for f in (verde, gris))
        self.assertGreater(sim(a, b), 0.95)

    def test_caja_muy_chica(self):
        frame, _ = person((0, 0, 200))
        self.assertIsNone(look_of(frame, 10, 10, 13, 14, person=True))

    def test_cabe_en_el_tiempo_de_un_cuadro(self):
        frame, box = person((0, 0, 200))
        t = time.perf_counter()
        for _ in range(100):
            look_of(frame, *box, person=True)
        self.assertLess((time.perf_counter() - t) / 100, 0.002)


if __name__ == "__main__":
    unittest.main()
