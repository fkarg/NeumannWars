import json
from pathlib import Path
import tempfile
import unittest

from history_score import make_report


def game(orientation, passive_count=1):
    a = {"name": "Alpha", "entrant": "current", "role": "active", "side": "A", "duel": 0}
    b = {"name": "Beta", "entrant": "older", "role": "active", "side": "B", "duel": 0}
    passive = [
        {"name": f"Idle{i}", "entrant": "passive", "role": "passive", "side": None, "duel": None}
        for i in range(passive_count)
    ]
    return {
        "id": f"p{passive_count}-m{orientation}", "seed": 232, "format": "1v1",
        "passive_count": passive_count, "orientation": orientation,
        "settings": {"roundtime": "300", "sendplanets": "0", "planets": "1"},
        "seats": ([a, b] if orientation == 0 else [b, a]) + passive,
    }


def write_game(root, spec, *, spawn_shift=0, events=(), passive_payload=None, fail=None):
    path = root / spec["id"]
    path.mkdir()
    seats = [dict(seat, slot=i, address=f"127.0.10.{10+i}") for i, seat in enumerate(spec["seats"])]
    details = {"state": "failed" if fail else "complete", "reason": fail, "game": spec, "seats": seats}
    (path / "result.json").write_text(json.dumps(details))
    if fail:
        return
    log = ["REFEREE\tstart\tseed=232\tsendplanets=0\troundtime=300\tplanets=1"]
    for seat in seats:
        slot = seat["slot"]
        log += [
            f"REFEREE\tjoin\tslot={slot}\tip=::ffff:{seat['address']}\tlocal=0",
            f"REFEREE\tname\tround=0\tslot={slot}\tname={seat['name']}",
            f"REFEREE\tspawn\tround=1\tslot={slot}\tx={slot + spawn_shift}\ty=3",
        ]
    log += [
        "REFEREE\tround_start\tround=1\twall_ms=1000",
        "REFEREE\tplanet\tround=1\tx=11\ty=21\tradius=9\tmass=30",
    ]
    if passive_payload is not None:
        log.append(f'           Idle0 (2): "{passive_payload}"')
    points = [0] * len(seats)
    deaths = [0] * len(seats)
    for step, killer, victim, value in events:
        points[killer] += value
        deaths[victim] += 1
        log.append(f"REFEREE\tkill\tround=1\tstep={step}\twall_ms=1001"
                   f"\tkiller={killer}\tvictim={victim}\tpoints={value}")
    log += ["REFEREE\tround_end\tround=1\twall_ms=301000"]
    log += [
        f"REFEREE\tscore\tround=1\tslot={i}\tkills={points[i]}\tdeaths={deaths[i]}"
        f"\tname={seat['name']}" for i, seat in enumerate(seats)
    ]
    (path / "server.log").write_text("\n".join(log) + "\n")


class HistoryScoreTest(unittest.TestCase):
    def test_compute_curve_uses_mirrored_roles_and_matched_baseline(self):
        games = []
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for cores, points in [(2, 10), (4, 20)]:
                for orientation in (0, 1):
                    spec = game(orientation)
                    spec["matchup"] = f"current-older-cpu{cores}v2"
                    spec["id"] = f"cpu{cores}-m{orientation}"
                    spec["seats"][orientation]["cores"] = cores
                    spec["seats"][1 - orientation]["cores"] = 2
                    write_game(root, spec, events=[(20, orientation, 1 - orientation, points)])
                    path = root / spec["id"] / "result.json"
                    result = json.loads(path.read_text())
                    result["scored_cpu_seconds"] = {str(orientation): 60 * cores, str(1 - orientation): 120}
                    path.write_text(json.dumps(result))
                    games.append(spec)
            report = make_report({"version": 1, "stage": "compute", "games": games}, root)
        row = next(r for r in report["compute_curves"] if r["entrant"] == "current" and r["entrant_cores"] == 4)
        self.assertEqual(row, {
            "entrant": "current", "opponent": "older", "entrant_cores": 4, "opponent_cores": 2,
            "layout_count": 1, "cpu_layout_count": 1, "opponent_points_per_min": 4,
            "opponent_point_share": 1, "cpu_seconds_per_scored_min": 48,
            "opponent_points_per_cpu_second": 1 / 12,
            "paired_layout_count_vs_2v2": 1, "opponent_points_per_min_delta_vs_2v2": 2,
        })

    def test_scored_share_uses_active_opponents_and_referee_steps(self):
        a, b = game(0), game(1)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # The exact cutoff excludes the kill on tick 3600. All wall clocks are the
            # same on purpose. The ten-point passive kill must not change active share.
            write_game(root, a, events=[(20, 0, 2, 10), (3599, 0, 1, 2), (3600, 1, 0, 3)])
            write_game(root, b, events=[(20, 1, 0, 1)])
            report = make_report({"version": 1, "games": [a, b]}, root)
        self.assertEqual(report["availability"], {"complete": 2})
        scored = report["games"][0]["phases"]
        self.assertEqual(scored["60"]["active_share_a"], 1.0)
        self.assertEqual(scored["120"]["active_share_a"], .4)
        self.assertEqual(scored["300"]["sides"]["A"]["points"]["passive"], 10)
        self.assertEqual(report["blocks"][0]["phases"]["300"]["active_share_a"], .7)
        self.assertEqual(report["summary"][0]["complete_layouts"], 1)

    def test_bad_fingerprint_and_failed_game_stay_visible(self):
        a, b, c, d = game(0), game(1), game(0, 2), game(1, 2)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_game(root, a)
            write_game(root, b, spawn_shift=1)
            write_game(root, c, fail="focal failed admission")
            write_game(root, d, passive_payload="23.5")
            report = make_report({"version": 1, "games": [a, b, c, d]}, root)
        self.assertEqual(report["availability"], {"complete": 2, "failed": 1, "invalid": 1})
        self.assertIn("focal failed admission", report["games"][2]["reason"])
        self.assertIn("passive", report["games"][3]["reason"])
        self.assertEqual([x["eligible"] for x in report["blocks"]], [False, False])
        self.assertTrue(any("spawn" in msg for msg in report["blocks"][0]["issues"]))

    def test_scoreless_share_is_unknown_and_bad_reconciliation_is_invalid(self):
        a, b = game(0), game(1)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_game(root, a)
            write_game(root, b, events=[(20, 1, 0, 5)])
            bad = root / b["id"] / "server.log"
            bad.write_text(bad.read_text().replace("kills=5", "kills=4"))
            report = make_report({"version": 1, "games": [a, b]}, root)
        self.assertIsNone(report["games"][0]["phases"]["300"]["active_share_a"])
        self.assertIn("score mismatch", report["games"][1]["reason"])

    def test_correct_fingerprints_cannot_rescue_unmirrored_assignments(self):
        a, b = game(0), game(1)
        b["seats"] = a["seats"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_game(root, a)
            write_game(root, b)
            report = make_report({"version": 1, "games": [a, b]}, root)
        self.assertIn("assignments were not mirrored within nominal duels", report["blocks"][0]["issues"])
        self.assertEqual(report["summary"][0]["complete_layouts"], 0)

    def test_passive_debris_kill_reconciles_without_scoring_for_either_side(self):
        a, b = game(0), game(1)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # Idle0 sent no angle command. A collision with debris the referee
            # attributed to it can still award it points and kill Alpha.
            write_game(root, a, events=[(20, 2, 0, 3), (40, 0, 1, 2)])
            write_game(root, b, passive_payload="n Idle0")
            report = make_report({"version": 1, "games": [a, b]}, root)
        scored = report["games"][0]
        self.assertEqual(report["availability"], {"complete": 2})
        self.assertEqual(scored["official"]["Idle0"], {"points": 3, "deaths": 0})
        self.assertEqual(scored["phases"]["60"]["passive_incidental"], {"kills": 1, "points": 3})
        self.assertEqual(scored["phases"]["60"]["active_share_a"], 1.0)
        self.assertEqual(scored["phases"]["60"]["sides"]["A"]["deaths"], 1)

    def test_passive_exponent_and_unknown_payload_violates_no_angle_gate(self):
        for payload in ("1e1", "?"):
            with self.subTest(payload=payload):
                a = game(0)
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    write_game(root, a, passive_payload=payload)
                    report = make_report({"version": 1, "games": [a]}, root)
                self.assertEqual(report["availability"], {"invalid": 1})
                self.assertIn("passive", report["games"][0]["reason"])

    def test_two_nominal_duels_are_one_layout_and_use_disjoint_early_and_late_scores(self):
        a, b = game(0), game(1)
        for spec in (a, b):
            spec["id"] = f"four-{spec['orientation']}"
            spec["format"] = "ffa4"
            second_pair = [
                {"name": "Gamma", "entrant": "other", "role": "active", "side": "A", "duel": 1},
                {"name": "Delta", "entrant": "external", "role": "active", "side": "B", "duel": 1},
            ]
            spec["seats"][2:2] = second_pair if spec["orientation"] == 0 else second_pair[::-1]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # A leads 5–1 early. B scores 4–2 after the cutoff, so A still leads
            # the full game despite losing the remaining window.
            write_game(root, a, events=[(20, 0, 1, 5), (21, 3, 2, 1), (22, 0, 3, 2),
                                        (4000, 1, 0, 4), (4001, 2, 3, 2)])
            write_game(root, b, events=[(20, 1, 0, 5), (21, 2, 3, 1), (22, 1, 2, 2),
                                        (4000, 0, 1, 4), (4001, 3, 2, 2)])
            report = make_report({"version": 1, "scoring_windows": [60, 300], "games": [a, b]}, root)
        summary = report["summary"][0]
        self.assertEqual(summary["complete_layouts"], 1)
        self.assertEqual(list(summary["phases"]), ["60", "300"])
        self.assertEqual(summary["phases"]["60"]["relative_to_final"]["reversals"], 0)
        self.assertEqual(summary["phases"]["60"]["relative_to_remaining_margin"]["opposite_direction"], 1)
        self.assertEqual(
            report["blocks"][0]["phases"]["300"]["direct_duel_share_a"],
            {"0": 5 / 9, "1": 2 / 3},
        )
        final = report["games"][0]["phases"]["300"]
        self.assertEqual(final["active_share_a"], 9 / 14)
        self.assertEqual(final["duels"]["0"]["direct_kills"], {"A": 1, "B": 1})
        self.assertEqual(final["off_duel_opponent"], {"A": {"kills": 1, "points": 2}, "B": {"kills": 0, "points": 0}})


if __name__ == "__main__":
    unittest.main()
