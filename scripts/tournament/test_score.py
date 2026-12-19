import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from score import native_round, read_block


class TournamentResults(unittest.TestCase):
    def test_self_kill_and_bounty_are_not_extra_kills(self):
        meta = {
            "seed": 12,
            "block": 0,
            "slot": 0,
            "entries": [{"name": "A"}, {"name": "B"}],
            "result": {
                "ticks": 120,
                "seconds": 2,
                "seed": 12,
                "players": [
                    {"slot": 0, "points": 2, "deaths": 1},
                    {"slot": 1, "points": 0, "deaths": 1},
                ],
                "hits": [
                    {"step": 0, "killer": 0, "victim": 0, "points": 0},
                    {"step": 119, "killer": 0, "victim": 1, "points": 2},
                ],
            },
        }
        _, [row], events = native_round(meta)
        self.assertEqual(row["kills"]["A"], 1)
        self.assertEqual(row["points"]["A"], 2)
        self.assertEqual(row["self"]["A"], 1)
        self.assertEqual(events[1]["bounty"], 1)
        meta["result"]["players"][0]["points"] = 1
        with self.assertRaisesRegex(ValueError, "final scores"):
            native_round(meta)

    def test_summary_is_scored_by_seat_even_if_wire_names_match(self):
        players = [
            {"id": 0, "name": "Same", "shots": 3, "points": 1, "kills": 1, "deaths": 0, "self_hits": 0},
            {"id": 1, "name": "Same", "shots": 8, "points": 0, "kills": 0, "deaths": 1, "self_hits": 0},
        ]
        meta = {
            "seed": 1, "block": 0, "slot": 0,
            "entries": [{"name": "B"}, {"name": "A"}],
            "result": {
                "ticks": 60, "seconds": 1, "seed": 1,
                "players": [{"slot": 0, "points": 1, "deaths": 0},
                            {"slot": 1, "points": 0, "deaths": 1}],
                "hits": [{"step": 25, "killer": 0, "victim": 1, "points": 1}],
                "summary": {"players": players},
            },
        }
        _, [row], _ = native_round(meta)
        self.assertEqual(row["stats"]["A"]["shots"], 8)
        self.assertEqual(row["stats"]["B"]["shots"], 3)
        players[0]["kills"] = 2
        with self.assertRaisesRegex(ValueError, "summary"):
            native_round(meta)

    def test_legacy_referee_excludes_an_unfinished_round(self):
        with TemporaryDirectory() as folder:
            root = Path(folder)
            meta = {
                "block": 1,
                "slot": 0,
                "seed": 100,
                "entries": [
                    {"name": "Ada", "address": "127.0.0.2"},
                    {"name": "Max", "address": "127.0.0.3"},
                ],
            }
            (root / "block.json").write_text(json.dumps(meta))
            (root / "server.log").write_text(
                "REFEREE\tjoin\tslot=0\tip=::ffff:127.0.0.2\twall_ms=0\n"
                "REFEREE\tjoin\tslot=1\tip=127.0.0.3\twall_ms=1\n"
                "REFEREE\tround_start\tround=1\twall_ms=2\n"
                "REFEREE\tkill\tkiller=0\tvictim=1\tpoints=1\tstep=2\tbounty=0\n"
                "REFEREE\tround_end\twall_ms=1002\n"
                "REFEREE\tround_start\tround=2\twall_ms=1200\n"
                "REFEREE\tkill\tkiller=1\tvictim=0\tpoints=2\tstep=3\tbounty=1\n"
            )
            _, [row], [event] = read_block(root)
            self.assertEqual(row["full"], {"Ada", "Max"})
            self.assertEqual((event["killer"], event["victim"]), ("Ada", "Max"))
