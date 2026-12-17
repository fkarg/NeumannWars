"""Contract tests for the seeded tournament supervisor."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import history_run as runner


class RefereeProgressTest(unittest.TestCase):
    def setUp(self):
        self.expected = [
            {"slot": 0, "name": "E-A", "address": "127.0.10.10"},
            {"slot": 1, "name": "G-B", "address": "127.0.10.11"},
        ]

    def test_requires_matching_remote_join_names_and_full_final_scores(self):
        progress = runner.RefereeProgress(self.expected)
        lines = [
            "REFEREE\tjoin\tslot=0\tip=::ffff:127.0.10.10\tlocal=0",
            "REFEREE\tname\tround=0\tslot=0\tname=E-A",
            "REFEREE\tjoin\tslot=1\tip=127.0.10.11\tlocal=0",
            "REFEREE\tname\tround=0\tslot=1\tname=G-B",
            "REFEREE\tround_start\tround=1\twall_ms=1000",
            "REFEREE\tround_end\tround=1\twall_ms=301000",
            "REFEREE\tscore\tround=1\tslot=0\tkills=41\tdeaths=12\tname=E-A",
            "REFEREE\tscore\tround=1\tslot=1\tkills=12\tdeaths=41\tname=G-B",
        ]
        for line in lines[:-1]:
            progress.observe(line)
        self.assertFalse(progress.complete)
        progress.observe(lines[-1])
        self.assertTrue(progress.complete)
        self.assertEqual(progress.started_ms, 1000)
        self.assertEqual(progress.ended_ms, 301000)

    def test_rejects_exempt_or_wrong_slot_join(self):
        for slot, address, local in [(0, "127.0.10.10", 1), (1, "127.0.10.10", 0)]:
            with self.subTest(slot=slot, local=local), self.assertRaises(RuntimeError):
                runner.RefereeProgress(self.expected).observe(
                    f"REFEREE\tjoin\tslot={slot}\tip={address}\tlocal={local}"
                )

    def test_rejects_scored_start_before_full_admission(self):
        progress = runner.RefereeProgress(self.expected)
        progress.observe("REFEREE\tjoin\tslot=0\tip=127.0.10.10\tlocal=0")
        with self.assertRaisesRegex(RuntimeError, "start"):
            progress.observe("REFEREE\tround_start\tround=1\twall_ms=1000")


class PersistenceTest(unittest.TestCase):
    def test_explicit_cpu_budget_follows_the_entrant_after_mirroring(self):
        a = {"entrant": "a", "name": "A", "role": "active", "cores": 4}
        b = {"entrant": "b", "name": "B", "role": "active", "cores": 2}
        passive = {"entrant": "p", "name": "P", "role": "passive"}
        entrants = {label: {"argv": [label, "{threads}"], "cwd": "/tmp"} for label in "abp"}
        game = {"id": "test", "seed": 1, "seats": [a, b, passive],
                "settings": {"startpause": "12", "roundtime": "300"}}
        lane = list(range(7))
        runner.validate({"version": 1, "games": [game], "entrants": entrants}, [lane], 1)
        with self.assertRaisesRegex(RuntimeError, "not enough physical CPUs"):
            runner.validate({"version": 1, "games": [game], "entrants": entrants}, [lane[:-1]], 1)
        args = SimpleNamespace(cores_active=1, base_port=1000, http_base=2000, host="127.0.0.2")
        for seats, masks in [
            ([a, b, passive], {"A": [0, 1, 2, 3], "B": [4, 5], "P": [6]}),
            ([b, a, passive], {"A": [2, 3, 4, 5], "B": [0, 1], "P": [6]}),
        ]:
            prepared = runner.prepare_seats({**game, "seats": seats}, entrants, lane, 0, args, Path("/tmp"))
            self.assertEqual({s["name"]: s["cpus"] for s in prepared}, masks)
            self.assertEqual({s["name"]: s["argv"][-1] for s in prepared}, {"A": "4", "B": "2", "P": "1"})

    def test_status_reports_active_timing_and_keeps_last_completed_round(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            games = [
                {"id": game_id, "settings": {"roundtime": duration}}
                for game_id, duration in [("scoring", "75"), ("joining", "300"), ("older", "120")]
            ]
            (root / "manifest.json").write_text(json.dumps({"version": 1, "games": games}))
            for game, fields in zip(games, [
                {"state": "running", "started_ms": 1796831994000, "scored_start_ms": 1796831999500},
                {"state": "running", "started_ms": 1796831998000},
                {"state": "complete", "started_ms": 1796831700000,
                 "scored_start_ms": 1796831705000, "scored_end_ms": 1796831825010},
            ]):
                folder = root / game["id"]
                folder.mkdir()
                (folder / "result.json").write_text(json.dumps({"game": game, **fields}))

            def status(state, active):
                (root / "state.json").write_text(json.dumps({"state": state, "active": active}))
                return json.loads(subprocess.check_output(
                    [sys.executable, runner.__file__, "status", str(root)], text=True
                ))

            active = [{"game": "scoring", "lane": 0}, {"game": "joining", "lane": 1}]
            snapshot = status("running", active)
            self.assertEqual(snapshot["active"], [
                {**active[0], "game_started_at": "2026-12-09T15:59:54.000Z",
                 "round_started_at": "2026-12-09T15:59:59.500Z",
                 "expected_round_end_at": "2026-12-09T16:01:14.500Z"},
                {**active[1], "game_started_at": "2026-12-09T15:59:58.000Z"},
            ])
            self.assertEqual(snapshot["last_completed"]["game"], "older")

            path = root / "scoring" / "result.json"
            finished = json.loads(path.read_text())
            finished.update(state="complete", scored_end_ms=1796832074510)
            path.write_text(json.dumps(finished))
            self.assertEqual(status("complete", [])["last_completed"], {
                "game": "scoring", "game_started_at": "2026-12-09T15:59:54.000Z",
                "round_started_at": "2026-12-09T15:59:59.500Z",
                "round_ended_at": "2026-12-09T16:01:14.510Z",
            })

    def test_completed_and_failed_games_are_not_rescheduled(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            for name, state in [("complete", "complete"), ("failed", "failed"), ("interrupted", "running")]:
                folder = root / name
                folder.mkdir()
                (folder / "result.json").write_text(json.dumps({"state": state, "game": {"id": name}}))
            games = [{"id": name} for name in ("complete", "failed", "interrupted", "new")]
            self.assertEqual(runner.pending_games(root, games), [{"id": "new"}])
            interrupted = json.loads((root / "interrupted" / "result.json").read_text())
            self.assertEqual(interrupted["state"], "failed")
            self.assertIn("interrupted", interrupted["reason"])

    def test_manifest_cannot_be_replaced_on_resume(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            request = b'{"version":1,"games":[]}\n'
            runner.freeze_manifest(root, request)
            runner.freeze_manifest(root, request)
            with self.assertRaisesRegex(RuntimeError, "manifest"):
                runner.freeze_manifest(root, b'{"version":1,"games":[1]}\n')
            self.assertEqual((root / "manifest.json").read_bytes(), request)

    def test_explicit_lane_extension_preserves_original_runtime(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            original = {"lanes": [[0, 1], [4, 5]], "host": "127.0.0.2"}
            expanded = {**original, "lanes": [[0, 1], [4, 5], [6, 7]]}
            runner.freeze_runtime(root, original, False)
            with self.assertRaises(RuntimeError):
                runner.freeze_runtime(root, expanded, False)
            bad_cases = [
                {**expanded, "host": "127.0.0.1"},
                {**expanded, "lanes": [[4, 5], [0, 1], [6, 7]]},
                {**expanded, "lanes": [[0, 1], [4, 5], [2, 3, 6]]},
            ]
            for invalid in bad_cases:
                with self.subTest(runtime=invalid), self.assertRaises(RuntimeError):
                    runner.freeze_runtime(root, invalid, True)
            runner.freeze_runtime(root, expanded, True)
            runner.freeze_runtime(root, expanded, False)
            self.assertEqual(json.loads((root / "runner-before-2-lanes.json").read_text()), original)
            self.assertEqual(json.loads((root / "runner.json").read_text()), expanded)

    def test_smt_can_be_enabled_only_with_an_extension(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            original = {"lanes": [[0, 1]], "cores_active": 1}
            runner.freeze_runtime(root, original, False)
            with self.assertRaises(RuntimeError):
                runner.freeze_runtime(root, {**original, "allow_smt": True}, True)
            expanded = {**original, "lanes": [[0, 1], [4, 5]], "allow_smt": True}
            runner.freeze_runtime(root, expanded, True)
            self.assertEqual(json.loads((root / "runner.json").read_text()), expanded)

    def test_smt_shares_cores_across_lanes_but_never_reuses_a_cpu(self):
        def topology(path):
            if path.name == "physical_package_id":
                return "0"
            return str(int(path.parent.parent.name.removeprefix("cpu")) % 4)

        with patch.object(runner.os, "sched_getaffinity", return_value=set(range(8)), create=True), \
             patch.object(runner.Path, "read_text", topology):
            with self.assertRaisesRegex(RuntimeError, "aliases"):
                runner.cpu_lanes("0,1;4,5")
            self.assertEqual(runner.cpu_lanes("0,1;4,5", allow_smt=True), [[0, 1], [4, 5]])
            with self.assertRaisesRegex(RuntimeError, "already assigned"):
                runner.cpu_lanes("0,1;0,5", allow_smt=True)
            with self.assertRaisesRegex(RuntimeError, "aliases"):
                runner.cpu_lanes("0,4;1,5", allow_smt=True)

    def test_operator_pause_persists_across_independent_commands(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            (root / "manifest.json").write_text('{"version":1,"games":[]}\n')

            def invoke(command):
                return subprocess.check_output(
                    [sys.executable, runner.__file__, command, str(root)], text=True
                )

            invoke("pause")
            self.assertTrue(json.loads(invoke("status"))["pause_requested"])
            invoke("resume")
            status = json.loads(invoke("status"))
            self.assertFalse(status["pause_requested"])
            self.assertFalse(status["supervisor_active"])
