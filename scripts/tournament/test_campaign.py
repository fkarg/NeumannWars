import json
import shutil
import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent


class Campaign(unittest.TestCase):
    def test_resume_rejects_changed_settings(self):
        with TemporaryDirectory() as tmp:
            roster = Path(tmp) / "bots.json"
            roster.write_text(
                json.dumps([{"name": name, "argv": ["false"]} for name in "AB"])
            )
            cmd = [
                sys.executable,
                "-B",
                HERE / "run.py",
                roster,
                Path(tmp) / "run",
                "--server",
                shutil.which("false"),
                "--jobs",
                "2",
                "--rounds",
                "2",
            ]
            failed = subprocess.run(cmd, check=False, capture_output=True, text=True)
            self.assertIn("server startup failed", failed.stderr)
            resume = subprocess.run(
                cmd + ["--resume", "--seed", "3"],
                check=False,
                capture_output=True,
                text=True,
            )
            self.assertIn("settings changed", resume.stderr)

    def test_paired_results_require_identical_starts(self):
        with TemporaryDirectory() as tmp:
            a, b = [Path(tmp) / name for name in "ab"]
            result = {
                "seed": 5,
                "seconds": 30,
                "ticks": 1800,
                "players": [{"slot": i, "points": 0, "deaths": 0} for i in range(2)],
                "hits": [],
                "wells": [],
                "spawns": [[1, 2], [3, 4]],
            }
            meta = {
                "seed": 5,
                "block": 0,
                "slot": 0,
                "entries": [{"name": n} for n in "AB"],
                "result": result,
            }
            for root in (a, b):
                folder = root / "main-b0000"
                folder.mkdir(parents=True)
                file = folder / "block.json"
                file.write_text(json.dumps(meta))
            cmd = [sys.executable, "-B", HERE / "compare.py", a, b]
            result["players"][0]["points"] = 2
            result["players"][1]["deaths"] = 1
            result["hits"].append({"step": 1, "killer": 0, "victim": 1, "points": 2})
            file.write_text(json.dumps(meta))
            report = json.loads(subprocess.check_output(cmd))
            self.assertEqual(report["A"]["kills"]["median"], 2)
            self.assertEqual(report["A"]["points"]["mean"], 4)
            result["spawns"].reverse()
            file.write_text(json.dumps(meta))
            bad = subprocess.run(cmd, check=False, capture_output=True, text=True)
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("spawns", bad.stderr)
