"""Play seeded matches with an arbitrary roster of local NewtonWars bots."""

import argparse
import json
import random
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import ExitStack
from pathlib import Path
from threading import Event


def stop(child):
    if child.poll() is not None:
        return
    child.terminate()
    try:
        child.wait(timeout=3)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()


def play(server, entries, seed, seconds, folder, lane):
    folder.mkdir()
    with ExitStack() as stack:

        def launch(argv, name, cwd, stdout=None):
            log = stack.enter_context((folder / f"{name}.log").open("w"))
            if lane:
                width = (len(lane) - 1) // len(entries)
                cpus = (
                    lane[-1:]
                    if name == "server"
                    else lane[slot * width : (slot + 1) * width]
                )
                argv = ["taskset", "-c", ",".join(map(str, cpus)), *argv]
            child = subprocess.Popen(
                argv,
                cwd=cwd,
                stdin=subprocess.DEVNULL,
                stdout=stdout or log,
                stderr=log,
                text=True,
            )
            stack.callback(stop, child)
            return child

        host = launch(
            [server, str(seed), str(seconds), str(len(entries))],
            "server",
            folder,
            subprocess.PIPE,
        )
        stream = stack.enter_context(host.stdout)
        ready = stream.readline().split()
        if len(ready) != 2 or ready[0] != "PORT":
            raise RuntimeError(f"server startup failed, see {folder}/server.log")
        for slot, entry in enumerate(entries):
            fields = {"port": ready[1], "name": entry["name"], "out": str(folder)}
            argv = [arg.format(**fields) for arg in entry["argv"]]
            launch(argv, f"bot-{slot}", entry.get("cwd", folder))
            if stream.readline().strip() != f"SEAT {slot}":
                raise RuntimeError(f"missing seat {slot}, see {folder}")
        result = stream.read()
        if host.wait():
            raise RuntimeError(f"incomplete match, see {folder}/server.log")
    return json.loads(result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "roster", type=Path, help="trusted JSON array of name, argv and optional cwd"
    )
    parser.add_argument("out", type=Path)
    parser.add_argument(
        "--server",
        type=Path,
        default=Path(__file__).resolve().parents[2] / "target/release/tournament",
    )
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--seconds", type=int, default=300)
    parser.add_argument("--seed", type=int, default=1)
    parallel = parser.add_mutually_exclusive_group()
    parallel.add_argument("--jobs", type=int, default=1)
    parallel.add_argument(
        "--cpu-lanes", help="Linux CPU lists separated by semicolons, server last"
    )
    parser.add_argument("--resume", action="store_true")
    args = parser.parse_args()
    entries = json.loads(args.roster.read_text())
    names = [entry["name"] for entry in entries]
    if (
        not 2 <= len(names) <= 12
        or len(set(names)) != len(names)
        or not all(re.fullmatch(r"[a-zA-Z0-9_.-]{1,15}", n) for n in names)
    ):
        parser.error("use 2–12 distinct names of up to 15 letters, digits or ._-")
    if (
        args.rounds < 1
        or not 1 <= args.seconds <= 65535
        or not 0 <= args.seed <= 2**64 - args.rounds
    ):
        parser.error("invalid round count, duration or seed range")
    out = args.out.resolve()
    if args.jobs < 1:
        parser.error("jobs must be positive")
    lanes = [None] * min(args.jobs, args.rounds)
    if args.cpu_lanes is not None:
        if not sys.platform.startswith("linux"):
            parser.error("CPU lanes require Linux and taskset")
        from legacy.lanes import cpu_lanes

        try:
            lanes = cpu_lanes(args.cpu_lanes)
        except (ValueError, RuntimeError) as error:
            parser.error(str(error))
        if len({len(lane) for lane in lanes}) != 1 or (len(lanes[0]) - 1) % len(
            entries
        ):
            parser.error(
                "use equal lanes with equal CPUs per bot and one extra CPU for the server"
            )
    server = args.server.resolve()
    settings = {
        "server": str(server),
        "cwd": str(Path.cwd()),
        "entries": entries,
        "seed": args.seed,
        "seconds": args.seconds,
        "rounds": args.rounds,
        "lanes": lanes,
    }
    plan = out / "plan.json"
    pause = out / "PAUSED"
    if args.resume:
        if json.loads(plan.read_text()) != settings:
            parser.error("settings changed since the original run")
        pause.unlink(missing_ok=True)
    else:
        out.mkdir(parents=True)
        plan.write_text(json.dumps(settings, indent=2) + "\n")
    stopped = Event()

    def worker(index, lane):
        for block in range(index, args.rounds, len(lanes)):
            if stopped.is_set() or pause.exists():
                return
            seed = args.seed + block
            seats = entries.copy()
            random.Random(seed).shuffle(seats)
            folder = out / f"main-b{block:04d}"
            if folder.exists():
                if not args.resume:
                    raise FileExistsError(folder)
                marker = folder / "block.json"
                if marker.exists():
                    previous = json.loads(marker.read_text())
                    if (
                        previous["seed"] != seed
                        or previous["entries"] != seats
                        or previous["result"]["seconds"] != args.seconds
                        or previous["result"]["seed"] != seed
                        or previous["result"]["ticks"] != args.seconds * 60
                    ):
                        raise ValueError(f"inconsistent completed block {folder}")
                    continue
                attempt = 1
                while (out / f"interrupted-{block:04d}-{attempt}").exists():
                    attempt += 1
                folder.rename(out / f"interrupted-{block:04d}-{attempt}")
            result = play(server, seats, seed, args.seconds, folder, lane)
            meta = {
                "block": block,
                "slot": 0,
                "seed": seed,
                "entries": seats,
                "result": result,
                "cpus": lane,
            }
            tmp = folder / "block.tmp"
            tmp.write_text(json.dumps(meta, indent=2) + "\n")
            tmp.replace(folder / "block.json")
            print(
                seed,
                {
                    entry["name"]: player["points"]
                    for entry, player in zip(seats, result["players"])
                },
                flush=True,
            )

    with ThreadPoolExecutor(max_workers=len(lanes)) as pool:
        futures = [pool.submit(worker, i, lane) for i, lane in enumerate(lanes)]
        try:
            for future in as_completed(futures):
                future.result()
        finally:
            stopped.set()
    if pause.exists():
        print("Paused. Restart with --resume.")


if __name__ == "__main__":
    main()
