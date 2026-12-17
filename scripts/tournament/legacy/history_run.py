#!/usr/bin/env python3
"""Run a frozen NewtonWars match manifest. Pause drains active games before waiting."""

import argparse
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from contextlib import ExitStack
from datetime import datetime, timezone
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import threading
import time


from lanes import cpu_lanes


GAME_END_STATES = {"complete", "failed"}
ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]*")
WIRE_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,14}")


def atomic_write(path, data):
    temporary = path.with_suffix(path.suffix + ".tmp")
    with temporary.open("wb") as file:
        file.write(data)
        file.flush()
        os.fsync(file.fileno())
    temporary.replace(path)


def save(path, data):
    atomic_write(path, (json.dumps(data, indent=2, sort_keys=True) + "\n").encode())


def freeze(path, requested):
    if path.exists():
        if path.read_bytes() != requested:
            raise RuntimeError(f"Existing frozen {path.name} differs from requested input")
    else:
        atomic_write(path, requested)


def freeze_manifest(output, requested):
    freeze(output / "manifest.json", requested)


def freeze_runtime(output, requested, extend_lanes):
    path = output / "runner.json"
    if extend_lanes and path.exists():
        recorded = path.read_bytes()
        previous = json.loads(recorded)
        old_lanes = previous["lanes"]
        new_lanes = requested["lanes"]
        if previous != requested:
            expected = {**requested, "lanes": old_lanes}
            if "allow_smt" not in previous:
                expected.pop("allow_smt", None)
            if (
                previous != expected
                or len(new_lanes) <= len(old_lanes)
                or new_lanes[:len(old_lanes)] != old_lanes
                or any(len(lane) != len(old_lanes[0]) for lane in new_lanes[len(old_lanes):])
            ):
                raise RuntimeError("lane extension must preserve the existing runtime and append equal-sized CPU lanes")
            freeze(output / f"runner-before-{len(old_lanes)}-lanes.json", recorded)
            save(path, requested)
            return
    freeze(path, (json.dumps(requested, indent=2, sort_keys=True) + "\n").encode())


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def read_result(output, game_id):
    path = output / game_id / "result.json"
    return json.loads(path.read_text()) if path.exists() else None


def pending_games(output, games):
    """Reuse completed work and preserve failed/interrupted games as availability outcomes."""
    pending = []
    for game in games:
        folder = output / game["id"]
        if not folder.exists():
            pending.append(game)
            continue
        result = read_result(output, game["id"]) or {"game": game}
        if result.get("state") in GAME_END_STATES:
            continue
        for pid in result.get("process_groups", []):
            try:
                os.killpg(pid, 0)
            except ProcessLookupError:
                continue
            raise RuntimeError(f"{game['id']} was interrupted and process group {pid} still exists")
        result.update(state="failed", reason="previous supervisor interrupted this game")
        save(folder / "result.json", result)
    return pending


class RefereeProgress:
    def __init__(self, expected):
        self.by_slot = {entry["slot"]: entry for entry in expected}
        self.joined = set()
        self.named = set()
        self.scored = set()
        self.ready = False
        self.started_ms = None
        self.ended_ms = None

    @property
    def complete(self):
        return self.ended_ms is not None and self.scored == self.by_slot.keys()

    def observe(self, line):
        if line.startswith("waiting for connections"):
            self.ready = True
        if not line.startswith("REFEREE\t"):
            return
        _, event, *pairs = line.strip().split("\t")
        info = dict(pair.split("=", 1) for pair in pairs)
        if event == "join":
            slot = int(info["slot"])
            entry = self.by_slot.get(slot)
            address = info["ip"].removeprefix("::ffff:")
            if not entry or slot in self.joined or address != entry["address"] or info["local"] != "0":
                raise RuntimeError(f"unexpected referee join: slot {slot}, {address}, local={info['local']}")
            self.joined.add(slot)
        elif event == "name" and info["name"] != "Anonymous":
            slot = int(info["slot"])
            if slot not in self.joined or info["name"] != self.by_slot[slot]["name"]:
                raise RuntimeError(f"unexpected referee name on slot {slot}: {info['name']}")
            self.named.add(slot)
        elif event == "round_start":
            if self.started_ms is not None or info["round"] != "1" or self.named != self.by_slot.keys():
                raise RuntimeError(f"unexpected scored start; named slots: {sorted(self.named)}")
            self.started_ms = int(info["wall_ms"])
        elif event == "leave" and self.ended_ms is None:
            raise RuntimeError(f"referee slot {info['slot']} left before the round ended")
        elif event == "round_end":
            if self.started_ms is None or self.ended_ms is not None or info["round"] != "1":
                raise RuntimeError("unexpected referee round end")
            self.ended_ms = int(info["wall_ms"])
        elif event == "score":
            slot = int(info["slot"])
            if (
                self.ended_ms is None or info["round"] != "1" or slot in self.scored
                or slot not in self.by_slot or info["name"] != self.by_slot[slot]["name"]
            ):
                raise RuntimeError(f"unexpected referee score: slot {slot}, {info['name']}")
            self.scored.add(slot)


def seat_cores(seat, default):
    if "cores" in seat and (seat["role"] != "active" or type(seat["cores"]) is not int or seat["cores"] < 1):
        raise RuntimeError("an explicit CPU budget requires an active seat and a positive integer")
    return seat.get("cores", default) if seat["role"] == "active" else 0


def validate(manifest, lanes, active_cores):
    if manifest["version"] != 1 or not manifest["games"]:
        raise RuntimeError("expected a nonempty version-1 match manifest")
    ids = set()
    for game in manifest["games"]:
        game_id = game["id"]
        if not ID.fullmatch(game_id) or game_id in ids or game_id in {"manifest.json", "state.json", "runner.json"}:
            raise RuntimeError(f"invalid or repeated game id: {game_id}")
        ids.add(game_id)
        seats = game["seats"]
        if not 2 <= len(seats) <= 16:
            raise RuntimeError(f"{game_id}: need 2–16 seats")
        names = {seat["name"] for seat in seats}
        if len(names) != len(seats) or any(not WIRE_NAME.fullmatch(name) or name == "Anonymous" for name in names):
            raise RuntimeError(f"{game_id}: seat names must be distinct valid wire names")
        if any(seat["entrant"] not in manifest["entrants"] or seat["role"] not in {"active", "passive"} for seat in seats):
            raise RuntimeError(f"{game_id}: unknown entrant or role")
        if sum(seat_cores(seat, active_cores) for seat in seats) + 1 > min(map(len, lanes)):
            raise RuntimeError(f"{game_id}: not enough physical CPUs per lane")
        if set(game["settings"]) & {"seed", "port", "fullscreen"}:
            raise RuntimeError(f"{game_id}: manifest overrides a runner-managed server setting")
        if int(game["settings"].get("players", len(seats))) < len(seats):
            raise RuntimeError(f"{game_id}: server capacity smaller than the lobby")
        if int(game["settings"]["startpause"]) < 1 or int(game["settings"]["roundtime"]) < 1:
            raise RuntimeError(f"{game_id}: positive start pause and round duration are required")
    for label, entrant in manifest["entrants"].items():
        if not entrant["argv"] or not Path(entrant["cwd"]).is_dir():
            raise RuntimeError(f"entrant command or working directory is unavailable: {label}")
        for path, expected in entrant.get("artifacts", {}).items():
            if digest(Path(path)) != expected:
                raise RuntimeError(f"entrant artifact hash changed: {path}")


def substitute(value, fields):
    for key, replacement in fields.items():
        value = value.replace("{" + key + "}", str(replacement))
    return value


def prepare_seats(game, entrants, lane, lane_index, args, folder):
    port = args.base_port + lane_index
    active_cpus = iter(lane[:-1])
    seats = []
    for slot, seat in enumerate(game["seats"]):
        budget = seat_cores(seat, args.cores_active)
        cpus = [next(active_cpus) for _ in range(budget)] if budget else lane[-1:]
        entrant = entrants[seat["entrant"]]
        mask = ",".join(map(str, cpus))
        fields = {
            **game["settings"], "host": args.host, "port": port, "seed": game["seed"],
            "name": seat["name"], "http_port": args.http_base + 16 * lane_index + slot,
            "game_dir": folder, "cpus": mask, "threads": len(cpus),
        }
        argv = ["taskset", "-c", mask, *(substitute(value, fields) for value in entrant["argv"])]
        env = {key: substitute(value, fields) for key, value in entrant.get("env", {}).items()}
        seats.append({
            **seat, "slot": slot, "cpus": cpus, "argv": argv, "env": env, "cwd": entrant["cwd"],
            "address": f"127.0.{10 + lane_index}.{10 + slot}", "log": f"{seat['name']}.log",
        })
    return seats


def signal_groups(children, sig):
    for child in children:
        try:
            os.killpg(child.pid, sig)
        except ProcessLookupError:
            pass


def stop_groups(children, first_signal):
    signal_groups(children, first_signal)
    deadline = time.monotonic() + 3
    for child in children:
        try:
            child.wait(timeout=max(0.0, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            pass
    signal_groups(children, signal.SIGKILL)
    for child in children:
        child.wait(timeout=3)


class RefereeLog:
    def __init__(self, log, progress, children, interrupted):
        self.log = log
        self.progress = progress
        self.children = children
        self.interrupted = interrupted

    def until(self, condition, deadline, stage):
        while not condition():
            while True:
                offset = self.log.tell()
                line = self.log.readline()
                if not line.endswith("\n"):
                    self.log.seek(offset)
                    break
                self.progress.observe(line)
                if condition():
                    return
            if self.interrupted.is_set():
                raise RuntimeError(f"supervisor stopped during {stage}")
            for name, child in self.children:
                if child.poll() is not None:
                    raise RuntimeError(f"{name} exited with {child.returncode} during {stage}")
            if time.monotonic() >= deadline:
                raise RuntimeError(f"timed out waiting for {stage}")
            time.sleep(0.05)


def process_cpu_seconds(child):
    """Direct entrant process, including its threads. Live subprocesses are separate."""
    try:
        # The command name can contain spaces and closing parentheses.
        fields = Path(f"/proc/{child.pid}/stat").read_bytes().rsplit(b") ", 1)[1].split()
    except FileNotFoundError:
        return None
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def run_game(output, game, entrants, lane, lane_index, args, interrupted):
    folder = output / game["id"]
    folder.mkdir()
    path = folder / "result.json"
    result = {
        "state": "running", "reason": None, "game": game, "lane": lane_index,
        "process_groups": [], "started_ms": int(time.time() * 1000),
    }
    save(path, result)
    bots = []
    infra = []
    with ExitStack() as stack:
        try:
            settings = {"players": str(len(game["seats"])), **game["settings"]}
            seats = prepare_seats(game, entrants, lane, lane_index, args, folder)
            port = args.base_port + lane_index
            display = f":{args.display_base + lane_index}"
            infrastructure_cpu = str(lane[-1])
            server_argv = [
                "taskset", "-c", infrastructure_cpu, "stdbuf", "-oL", "-eL", "./nw",
                "fullscreen", "0", "port", str(port), "seed", str(game["seed"]),
                *(field for pair in settings.items() for field in pair),
            ]
            result.update(seats=seats, server_argv=server_argv, server_cpu=lane[-1], display=display)
            inherited = {key: value for key, value in os.environ.items()
                         if not key.startswith(("EINSTEINBOT_", "EINSTEIN_", "NW_"))
                         and key not in {"LD_PRELOAD", "RAYON_NUM_THREADS", "NODE_OPTIONS"}}
            env = dict(inherited, DISPLAY=display, LP_NUM_THREADS="1")
            named_children = []

            def launch(name, argv, cwd, process_env, groups, log_path):
                log = stack.enter_context(log_path.open("wb"))
                child = subprocess.Popen(
                    argv, cwd=cwd, env=process_env, stdout=log, stderr=subprocess.STDOUT,
                    start_new_session=True,
                )
                groups.append(child)
                named_children.append((name, child))
                result["process_groups"].append(child.pid)
                save(path, result)

            x_socket = Path("/tmp/.X11-unix") / f"X{args.display_base + lane_index}"
            if x_socket.exists():
                raise RuntimeError(f"display {display} already has a socket")
            launch("Xvfb", ["taskset", "-c", infrastructure_cpu, "Xvfb", display, "-screen", "0", "1280x720x24"],
                   folder, env, infra, folder / "xvfb.log")
            display_deadline = time.monotonic() + 10
            while not x_socket.exists():
                if infra[0].poll() is not None or time.monotonic() >= display_deadline or interrupted.is_set():
                    raise RuntimeError(f"Xvfb did not acquire display {display}")
                time.sleep(0.05)
            if infra[0].poll() is not None:
                raise RuntimeError(f"Xvfb did not acquire display {display}")
            launch("server", server_argv, args.server_dir, env, infra, folder / "server.log")
            log = stack.enter_context((folder / "server.log").open(encoding="utf-8"))
            progress = RefereeProgress(seats)
            monitor = RefereeLog(log, progress, named_children, interrupted)
            monitor.until(lambda: progress.ready, time.monotonic() + 15, "server readiness")
            join_deadline = time.monotonic() + 2 * int(settings["startpause"]) + 5
            for seat in seats:
                process_env = env | seat["env"] | {
                    "NW_BIND_ADDR": seat["address"], "LD_PRELOAD": str(args.bindshim)
                }
                launch(seat["name"], seat["argv"], seat["cwd"], process_env, bots, folder / seat["log"])
                monitor.until(lambda: seat["slot"] in progress.named, join_deadline, f"{seat['name']} admission")
            monitor.until(lambda: progress.started_ms is not None, join_deadline, "round start")
            active_bots = [(seat["slot"], bot) for seat, bot in zip(seats, bots, strict=True)
                           if seat["role"] == "active"]
            cpu_start = {slot: process_cpu_seconds(bot) for slot, bot in active_bots}
            result["scored_start_ms"] = progress.started_ms
            save(path, result)
            monitor.until(lambda: progress.complete, time.monotonic() + 2 * int(settings["roundtime"]) + 10, "round and scores")
            result["scored_cpu_seconds"] = {}
            for slot, bot in active_bots:
                cpu_end = process_cpu_seconds(bot)
                if cpu_start[slot] is not None and cpu_end is not None:
                    result["scored_cpu_seconds"][str(slot)] = round(cpu_end - cpu_start[slot], 3)
            result.update(state="complete", scored_end_ms=progress.ended_ms)
        except (RuntimeError, ValueError, OSError) as exc:
            result.update(state="failed", reason=str(exc))
        finally:
            result["exit_before_stop"] = [child.poll() for child in bots]
            stop_groups(bots, signal.SIGINT)
            stop_groups(infra, signal.SIGTERM)
            result.update(ended_ms=int(time.time() * 1000), process_groups=[])
            save(path, result)
    return result


def state_counts(output, games):
    counts = dict.fromkeys(("complete", "failed", "running", "pending"), 0)
    for game in games:
        result = read_result(output, game["id"])
        counts[result["state"] if result else "pending"] += 1
    return counts


def utc_timestamp(wall_ms):
    return datetime.fromtimestamp(wall_ms / 1000, timezone.utc).isoformat(
        timespec="milliseconds"
    ).replace("+00:00", "Z")


def round_timing(result):
    timing = {"game_started_at": utc_timestamp(result["started_ms"])}
    if "scored_start_ms" in result:
        start = result["scored_start_ms"]
        timing["round_started_at"] = utc_timestamp(start)
        if "scored_end_ms" in result:
            timing["round_ended_at"] = utc_timestamp(result["scored_end_ms"])
        elif result["state"] == "running":
            duration_ms = int(result["game"]["settings"]["roundtime"]) * 1000
            timing["expected_round_end_at"] = utc_timestamp(start + duration_ms)
    return timing


def add_status_timing(output, status):
    manifest = json.loads((output / "manifest.json").read_text())
    active = {entry["game"]: entry for entry in status.get("active", [])}
    latest = None
    for game in manifest["games"]:
        game_id = game["id"]
        result = read_result(output, game_id)
        if result is None:
            continue
        if game_id in active:
            active[game_id].update(round_timing(result))
        if result["state"] == "complete" and (
            latest is None or result["scored_end_ms"] > latest["scored_end_ms"]
        ):
            latest = result
    if latest is not None:
        status["last_completed"] = {"game": latest["game"]["id"], **round_timing(latest)}


def supervisor(args):
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with (output / ".runner.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise RuntimeError("another supervisor owns this output directory") from exc
        return run_locked(output, args)


def run_locked(output, args):
    raw = args.manifest.read_bytes()
    manifest = json.loads(raw)
    lanes = cpu_lanes(args.cpu_lanes, allow_smt=args.allow_smt)
    if args.cores_active < 1:
        raise RuntimeError("each active seat needs at least one CPU")
    validate(manifest, lanes, args.cores_active)
    server = args.server_dir.absolute()
    if server.resolve() != server or (server / "nw").resolve() != server / "nw":
        raise RuntimeError("stage the referee in a physical directory; server-dir and nw cannot be links")
    args.server_dir = server
    args.bindshim = args.bindshim.resolve()
    freeze_manifest(output, raw)
    runtime = {
        "manifest_sha256": digest(output / "manifest.json"),
        "server": str(server / "nw"), "server_sha256": digest(server / "nw"),
        "bindshim": str(args.bindshim.resolve()), "bindshim_sha256": digest(args.bindshim),
        "lanes": lanes, "cores_active": args.cores_active,
        "host": args.host, "base_port": args.base_port, "display_base": args.display_base,
        "http_base": args.http_base,
    }
    if args.allow_smt:
        runtime["allow_smt"] = True
    freeze_runtime(output, runtime, args.extend_cpu_lanes)

    pending = iter(pending_games(output, manifest["games"]))
    interrupted = threading.Event()
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, lambda *_: interrupted.set())
    marker = output / "PAUSED"
    exhausted = False
    active = {}

    def report(state):
        data = {"state": state, "supervisor_pid": os.getpid(), "pause_requested": marker.exists(),
                "active": list(active.values()), "counts": state_counts(output, manifest["games"])}
        save(output / "state.json", data)

    with ThreadPoolExecutor(max_workers=len(lanes)) as workers:
        while True:
            if not marker.exists() and not interrupted.is_set():
                for index, lane in enumerate(lanes):
                    if exhausted or marker.exists() or interrupted.is_set() or any(v["lane"] == index for v in active.values()):
                        continue
                    game = next(pending, None)
                    if game is None:
                        exhausted = True
                        break
                    future = workers.submit(run_game, output, game, manifest["entrants"], lane, index, args, interrupted)
                    active[future] = {"game": game["id"], "lane": index}
            if active:
                report("draining" if marker.exists() or interrupted.is_set() else "running")
                done, _ = wait(active, timeout=1, return_when=FIRST_COMPLETED)
                for future in done:
                    game = active.pop(future)["game"]
                    result = future.result()
                    print(f"{game}: {result['state']}" + (f" ({result['reason']})" if result["reason"] else ""), flush=True)
            elif interrupted.is_set():
                report("stopped")
                return 1
            elif exhausted:
                failed = state_counts(output, manifest["games"])["failed"]
                report("complete_with_failures" if failed else "complete")
                return int(bool(failed))
            else:
                report("paused")
                time.sleep(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("run")
    run.add_argument("manifest", type=Path)
    run.add_argument("output", type=Path)
    run.add_argument("--server-dir", required=True, type=Path)
    run.add_argument("--bindshim", required=True, type=Path)
    run.add_argument("--cpu-lanes", required=True)
    run.add_argument("--allow-smt", action="store_true", help="let separate games use sibling logical CPUs")
    run.add_argument("--extend-cpu-lanes", action="store_true", help="append equal-sized lanes when restarting a drained run")
    run.add_argument("--cores-active", type=int, default=1)
    run.add_argument("--host", default="127.0.0.2")
    run.add_argument("--base-port", type=int, default=4820)
    run.add_argument("--display-base", type=int, default=720)
    run.add_argument("--http-base", type=int, default=8820)
    for name in ("pause", "resume", "status"):
        commands.add_parser(name).add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "run":
            raise SystemExit(supervisor(args))
        if not (args.output / "manifest.json").is_file():
            raise RuntimeError("no frozen tournament manifest at this output directory")
        marker = args.output / "PAUSED"
        if args.command == "pause":
            marker.touch()
            print("Pause requested. Active games will finish before the supervisor idles.")
        elif args.command == "resume":
            marker.unlink(missing_ok=True)
            print("Pause cleared. A running supervisor will resume scheduling.")
        else:
            state_path = args.output / "state.json"
            status = json.loads(state_path.read_text()) if state_path.exists() else {"state": "starting"}
            status["pause_requested"] = marker.exists()
            with (args.output / ".runner.lock").open("a") as lock:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    status["supervisor_active"] = False
                except BlockingIOError:
                    status["supervisor_active"] = True
            add_status_timing(args.output, status)
            print(json.dumps(status, indent=2))
    except (RuntimeError, OSError, KeyError, ValueError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
