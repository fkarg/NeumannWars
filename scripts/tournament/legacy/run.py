#!/usr/bin/env python3
"""NewtonWars tournament orchestrator (P27). Runs on the tournament host (jolly).

Starts N server instances in parallel (the referee fork, headless under Xvfb), fills each
with a league's lobby in a shuffled connection order, plays R rounds per block and stops.
Every bot connects from its own loopback address (127.0.S.K through the LD_PRELOAD bind
shim), so the server treats it as remote: rate limit, no admin commands, one connection per
address. Heavy bots are pinned to their own cores (taskset), the same count for each.

Per block it writes OUT/<league>-bNN/: server.log (with the REFEREE lines), one log per
bot, the Einsteinbot captures (<name>.sqlite3) and block.json (settings, lobby, addresses,
cores, revisions). ../score.py reads OUT.

Usage: python3 run.py --league main --servers 2 --blocks 4 --rounds 5 --out runs/pilot
See the Einsteinbot checkout, docs/tournament.md, for the historical procedure.
"""
import argparse
import json
import os
import queue
import random
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(os.environ.get("NW_TOURNAMENT_ROOT", Path.home() / "nw-tournament"))
HERE = Path(__file__).resolve().parent
SERVER_DIR = ROOT / "NewtonWars-fork"
BOTS = ROOT / "bots"
BIN = ROOT / "bin"
NEWTON_BOT = BOTS / "newton-bot"

# Server settings shared by every league (passed as arguments, recorded in block.json).
# rate 3: the user asked for slightly less than the local rate 5; 3 sits between upstream's
# default 2 and 5 (docs/tournament.md).
SERVER_SETTINGS = {
    "rate": "3",
    "limit": "200.01",
    "planets": "24",
    "players": "12",
    "roundtime": "300",
    "boardtime": "20",
    "startpause": "30",
    "extrapoints": "best",
}


def einsteinbot(name, settings=None, oracle=False):
    """An Einsteinbot entry; `settings` is the TargetingSettings JSON (ablation variant)."""
    return {
        "name": name,
        "kind": "einsteinbot",
        "heavy": True,
        "settings": settings or {},
        "oracle": oracle,
    }


def newton_bot(name, server_planets):
    return {"name": name, "kind": "newton-bot", "heavy": True, "server_planets": server_planets}


LEAGUES = {
    # Main league: no planets disclosed. Einsteinbot ablation variants (TargetingSettings keys,
    # see src/strategy.rs), newton-bot reconstructing planets itself, two upstream baselines
    # (nwbot_oop.py; upstream's nwbot.pl and nwbot.py exceed the remote rate limit within a
    # minute and get disconnected, so they are not entered).
    "main": {
        "sendplanets": "0",
        "lobby": [
            einsteinbot("E-full"),
            einsteinbot("E-noresid", {"residual_correction": False}),
            einsteinbot("E-nodoom", {"doom_threshold": 2.0}),
            einsteinbot("E-nobounty", {"bounty_value": 0.0}),
            einsteinbot("E-p15", {"doom_threshold": 2.0, "bounty_value": 0.0}),
            newton_bot("NewtonBot", server_planets=False),
            {"name": "Stupobot-A", "kind": "nwbot-py", "heavy": False},
            {"name": "Stupobot-B", "kind": "nwbot-py", "heavy": False},
        ],
    },
    # Oracle league (curiosity): planets disclosed; aiming only. Never mix with main results.
    "oracle": {
        "sendplanets": "1",
        "lobby": [
            {"name": "appleBot", "kind": "applebot", "heavy": True},
            newton_bot("NewtonBot-O", server_planets=True),
            einsteinbot("E-oracle", oracle=True),
            # No upstream baselines: nwbot_oop.py cannot parse the planets message, stops
            # sending and the server drops it after its 5-minute idle timeout (pilot).
        ],
    },
}


def bot_command(entry, port, block_dir, http_port):
    """(argv, cwd, stdout path) of one bot."""
    name = entry["name"]
    kind = entry["kind"]
    log = block_dir / f"{name}.log"
    if kind == "einsteinbot":
        settings = block_dir / f"{name}.settings.json"
        settings.write_text(json.dumps(entry["settings"]))
        argv = [str(BIN / "einsteinbot"), "--host", "127.0.0.1", "--port", str(port),
                "--name", name, "--no-tui", "--db-path", str(block_dir / f"{name}.sqlite3"),
                "--targeting-settings", str(settings)]
        if entry["oracle"]:
            argv.append("--oracle-map")
        return argv, block_dir, log
    if kind == "newton-bot":
        config = block_dir / f"{name}.nb.json"
        config.write_text(json.dumps({
            "autoNetwork": False,
            "useServerPlanets": entry["server_planets"],
            "energyRate": float(SERVER_SETTINGS["rate"]),
            "energyLimit": float(SERVER_SETTINGS["limit"]),
            "roundTime": int(SERVER_SETTINGS["roundtime"]),
            "boardTime": int(SERVER_SETTINGS["boardtime"]),
        }))
        argv = ["node", "src/server.js", "--connect", "--host=127.0.0.1", f"--port={port}",
                f"--name={name}", f"--http={http_port}", f"--config={config}"]
        return argv, NEWTON_BOT, log
    if kind == "nwbot-py":
        return ["python3", "-u", str(BOTS / "upstream" / "nwbot_oop.py"), str(port), name], \
            block_dir, None
    if kind == "applebot":
        return [str(BOTS / "appleBot" / ".venv" / "bin" / "python"), "-u", "main_tournament.py"], \
            BOTS / "appleBot", log
    raise ValueError(kind)


def git_rev(path):
    try:
        return subprocess.run(["git", "-C", str(path), "rev-parse", "HEAD"], capture_output=True,
                              text=True, check=True).stdout.strip()
    except (subprocess.CalledProcessError, FileNotFoundError):
        return None


def count_lines(path, marker):
    try:
        with open(path, "rb") as f:
            return sum(1 for line in f if line.startswith(marker))
    except FileNotFoundError:
        return 0


def wait_for(path, marker, timeout):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if count_lines(path, marker):
            return True
        time.sleep(0.2)
    return False


def stop(processes, sig, grace):
    for p in processes:
        if p.poll() is None:
            try:
                os.killpg(p.pid, sig)
            except ProcessLookupError:
                pass
    deadline = time.time() + grace
    for p in processes:
        try:
            p.wait(timeout=max(0.1, deadline - time.time()))
        except subprocess.TimeoutExpired:
            pass


def run_block(args, league_name, block, slot, cores):
    league = LEAGUES[league_name]
    block_dir = Path(args.out) / f"{league_name}-b{block:02d}"
    block_dir.mkdir(parents=True, exist_ok=True)
    port = args.base_port + slot
    display = f":{args.display_base + slot}"
    seed = args.seed_base + 1000 * slot + block + (0 if league_name == "main" else 500000)
    rng = random.Random(seed)
    lobby = [dict(e) for e in league["lobby"]]
    rng.shuffle(lobby)
    settings = dict(SERVER_SETTINGS, roundtime=str(args.roundtime), sendplanets=league["sendplanets"])
    if args.boardtime is not None:
        settings["boardtime"] = str(args.boardtime)
    server_argv = ["./nw", "fullscreen", "0", "port", str(port), "seed", str(seed)]
    for key, value in settings.items():
        server_argv += [key, value]

    meta = {
        "league": league_name, "block": block, "slot": slot, "port": port, "seed": seed,
        "rounds_planned": args.rounds, "server_argv": server_argv, "server_settings": settings,
        "revisions": {"server": git_rev(SERVER_DIR), "einsteinbot": (BIN / "einsteinbot.rev").read_text().strip()
                      if (BIN / "einsteinbot.rev").exists() else None,
                      "newton-bot": git_rev(NEWTON_BOT), "appleBot": git_rev(BOTS / "appleBot")},
        "entries": [], "started_unix_ms": int(time.time() * 1000),
    }
    env_base = dict(os.environ, LP_NUM_THREADS="1")
    server_log = block_dir / "server.log"
    bots, infra = [], []
    try:
        infra.append(subprocess.Popen(["Xvfb", display, "-screen", "0", "1280x720x24"],
                                      stdout=subprocess.DEVNULL,
                                      stderr=open(block_dir / "xvfb.log", "w"),
                                      start_new_session=True))
        time.sleep(1.5)
        server = subprocess.Popen(server_argv, cwd=SERVER_DIR, stdout=open(server_log, "w"),
                                  stderr=subprocess.STDOUT, env=dict(env_base, DISPLAY=display),
                                  start_new_session=True)
        infra.insert(0, server)
        if not wait_for(server_log, b"waiting for connections", 20):
            raise RuntimeError(f"server on port {port} did not start, see {server_log}")
        heavy_cores = iter(cores)
        for k, entry in enumerate(lobby):
            address = f"127.0.{10 + slot}.{10 + k}"
            argv, cwd, log = bot_command(entry, port, block_dir, args.http_base + 10 * slot + k)
            cpus = None
            if entry["heavy"]:
                cpus = [next(heavy_cores) for _ in range(args.cores_heavy)]
                argv = ["taskset", "-c", ",".join(map(str, cpus))] + argv
            env = dict(env_base, NW_BIND_ADDR=address, LD_PRELOAD=str(BIN / "bindshim.so"),
                       NW_PORT=str(port))
            out = open(log, "w") if log else subprocess.DEVNULL
            err = out if log else open(block_dir / f"{entry['name']}.err", "w")
            proc = subprocess.Popen(argv, cwd=cwd, stdout=out, stderr=err, env=env,
                                    start_new_session=True)
            bots.append(proc)
            meta["entries"].append({**entry, "address": address, "cpus": cpus, "argv": argv,
                                    "connect_order": k, "pid": proc.pid,
                                    "start_unix_ms": int(time.time() * 1000)})
            time.sleep(0.5)
        # Every entry must have joined from its own address (the bind shim ignores a failed
        # bind, so a wrong source address shows up here). Wait up to the start pause.
        expected = {e["address"] for e in meta["entries"]}
        deadline = time.time() + int(settings["startpause"]) - 2
        joined = set()
        while time.time() < deadline:
            joined = {line.split("\tip=")[1].split("\t")[0].removeprefix("::ffff:")
                      for line in open(server_log, errors="replace")
                      if line.startswith("REFEREE\tjoin\t")}
            if expected <= joined:
                break
            time.sleep(0.5)
        meta["missing_joins"] = sorted(expected - joined)
        meta["unexpected_joins"] = sorted(joined - expected)
        (block_dir / "block.json").write_text(json.dumps(meta, indent=1))
        warn = f"; MISSING {meta['missing_joins']}" if meta["missing_joins"] else ""
        warn += f"; UNEXPECTED {meta['unexpected_joins']}" if meta["unexpected_joins"] else ""
        print(f"[{league_name} b{block} slot {slot}] port {port} seed {seed}: "
              f"{len(lobby)} bots started{warn}", flush=True)
        while count_lines(server_log, b"REFEREE\tround_end") < args.rounds:
            if server.poll() is not None:
                raise RuntimeError(f"server exited with {server.returncode}")
            time.sleep(2)
        meta["ended_unix_ms"] = int(time.time() * 1000)
    finally:
        for proc, entry in zip(bots, meta["entries"]):
            entry["exit_before_stop"] = proc.poll()
        stop(bots, signal.SIGINT, 20)
        stop(bots, signal.SIGKILL, 5)
        stop(infra, signal.SIGTERM, 5)
        stop(infra, signal.SIGKILL, 2)
        (block_dir / "block.json").write_text(json.dumps(meta, indent=1))
    print(f"[{league_name} b{block} slot {slot}] done", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--league", choices=LEAGUES, required=True)
    parser.add_argument("--servers", type=int, default=2, help="parallel server instances")
    parser.add_argument("--blocks", type=int, default=2, help="blocks in total (server runs)")
    parser.add_argument("--first-block", type=int, default=0)
    parser.add_argument("--rounds", type=int, default=5, help="rounds per block")
    parser.add_argument("--roundtime", type=int, default=int(SERVER_SETTINGS["roundtime"]))
    parser.add_argument("--boardtime", type=int, default=None)
    parser.add_argument("--out", required=True)
    parser.add_argument("--cores-heavy", type=int, default=2, help="cores per heavy bot")
    parser.add_argument("--cpu-offset", type=int, default=0, help="first core for heavy bots")
    parser.add_argument("--base-port", type=int, default=3600)
    parser.add_argument("--display-base", type=int, default=100)
    parser.add_argument("--http-base", type=int, default=8600, help="newton-bot panels")
    parser.add_argument("--seed-base", type=int, default=27000)
    args = parser.parse_args()
    args.out = str(Path(args.out).resolve())

    heavy = sum(e["heavy"] for e in LEAGUES[args.league]["lobby"])
    per_server = heavy * args.cores_heavy
    total = os.cpu_count()
    if args.cpu_offset + per_server * args.servers > total:
        sys.exit(f"needs {per_server * args.servers} cores from {args.cpu_offset}, host has {total}")
    blocks = queue.Queue()
    for b in range(args.first_block, args.first_block + args.blocks):
        blocks.put(b)
    errors = []

    def worker(slot):
        cores = list(range(args.cpu_offset + slot * per_server, args.cpu_offset + (slot + 1) * per_server))
        while True:
            try:
                b = blocks.get_nowait()
            except queue.Empty:
                return
            try:
                run_block(args, args.league, b, slot, cores)
            except Exception as error:  # report and continue with the next block
                errors.append((b, repr(error)))
                print(f"[{args.league} b{b} slot {slot}] FAILED: {error!r}", flush=True)

    threads = [threading.Thread(target=worker, args=(s,)) for s in range(args.servers)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    if errors:
        sys.exit(f"failed blocks: {errors}")


if __name__ == "__main__":
    main()
