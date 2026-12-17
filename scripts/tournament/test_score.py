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
