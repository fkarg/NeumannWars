import unittest

from pressure_check import risk_window


class PressureCheckTests(unittest.TestCase):
    def test_external_kill_is_observed_but_own_kill_censors_the_old_target(self):
        self.assertEqual(risk_window([(600, 4)], 100, 800, own=1, victim=2), (0.5, True, False))
        self.assertEqual(risk_window([(600, 1), (700, 4)], 100, 800, own=1, victim=2),
                         (0.5, False, True))
        self.assertEqual(risk_window([(900, 4)], 100, 800, own=1, victim=2),
                         (0.7, False, False))
        self.assertIsNone(risk_window([(135, 4)], 100, 800, own=1, victim=2))
