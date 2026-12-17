import unittest

from energy_report import complete_pairs
from energy_sweep import ARMS, FOCAL, make_lobby, schedule


class EnergySweepTests(unittest.TestCase):
    def test_roster_changes_only_in_the_crossed_opponent_slot(self):
        for size in (4, 8):
            sample = make_lobby(size, False, "base")
            savo = make_lobby(size, True, "both")
            self.assertEqual(len(savo), size)
            self.assertEqual(savo[0]["name"], FOCAL)
            self.assertEqual(savo[0]["settings"], {"velocity_cost_ticks": 2.0, "flight_cost_scale": 2.0})
            self.assertEqual(savo[1]["name"], "Savo")
            self.assertEqual(sample[2:], savo[2:])
        self.assertEqual(len(schedule()), 32)

    def test_only_complete_identical_layout_and_seat_groups_are_paired(self):
        cases = []
        for arm in ARMS:
            cases.append({
                "seed": 1, "condition": "4p-sample", "arm": arm, "planets": "one",
                "seats": {FOCAL: 2}, "points": 5 if arm == "both" else 3,
                "opening_points": 2, "kills": 1, "deaths": 1, "launches": 2, "energy": 3,
            })
        pairs, rejected = complete_pairs(cases)
        self.assertEqual(pairs[0]["delta_from_base"]["both"]["points"], 2)
        self.assertEqual(rejected, [])
        self.assertEqual(complete_pairs(cases[:-1]), ([], []))
        cases[-1]["seats"] = {FOCAL: 3}
        self.assertEqual(complete_pairs(cases), ([], [(1, "4p-sample")]))
