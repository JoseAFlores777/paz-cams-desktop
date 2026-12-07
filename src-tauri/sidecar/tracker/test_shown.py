"""Pruebas de qué números salen en "tracks" (shows, forget_unseen).

  .venv/bin/python -m unittest test_shown -v
"""
import unittest

from tracker import SHOWN_FORGET_SEC, forget_unseen, shows

CONF = 0.4


class ShownTest(unittest.TestCase):
    def test_lo_dudoso_no_sale_hasta_verse_claro(self):
        shown: dict[int, float] = {}
        # Un número nuevo visto solo con poca confianza: no es una persona
        # todavía.
        self.assertFalse(shows(shown, 7, 0.2, CONF, 0.0))
        self.assertNotIn(7, shown)
        # Se ve claro una vez: sale.
        self.assertTrue(shows(shown, 7, 0.6, CONF, 1.0))

    def test_quien_ya_se_vio_sigue_saliendo_aunque_se_vea_borroso(self):
        shown: dict[int, float] = {}
        self.assertTrue(shows(shown, 3, 0.8, CONF, 0.0))
        # La cámara gira y se ve borroso: sigue saliendo con su número.
        self.assertTrue(shows(shown, 3, 0.15, CONF, 0.5))
        self.assertEqual(shown[3], 0.5)

    def test_se_olvida_a_quien_no_se_ve_hace_rato(self):
        shown = {1: 0.0, 2: 20.0}
        forget_unseen(shown, SHOWN_FORGET_SEC + 1.0)
        self.assertEqual(shown, {2: 20.0})
        # Si vuelve dudoso, ya no sale.
        self.assertFalse(shows(shown, 1, 0.2, CONF, SHOWN_FORGET_SEC + 2.0))


if __name__ == "__main__":
    unittest.main()
