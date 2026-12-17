"""Play seeded matches with an arbitrary roster of local NewtonWars bots."""

import argparse
import json
import random
import re
import subprocess
from contextlib import ExitStack
from pathlib import Path


def stop(child):
    if child.poll() is not None:
        return
    child.terminate()
    try:
        child.wait(timeout=3)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()


def play(server, entries, seed, seconds, folder):
    folder.mkdir()
    with ExitStack() as stack:

        def launch(argv, name, cwd, stdout=None):
            log = stack.enter_context((folder / f"{name}.log").open("w"))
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
    out.mkdir(parents=True)
    for block in range(args.rounds):
        seed = args.seed + block
        seats = entries.copy()
        random.Random(seed).shuffle(seats)
        folder = out / f"main-b{block:04d}"
        result = play(args.server.resolve(), seats, seed, args.seconds, folder)
        meta = {
            "block": block,
            "slot": 0,
            "seed": seed,
            "entries": seats,
            "result": result,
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


if __name__ == "__main__":
    main()
