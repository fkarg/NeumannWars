#!/usr/bin/env python3
"""Run paired first-round games for launch-energy and flight-time settings."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from queue import Empty, Queue
import random
from types import SimpleNamespace
import os

import run


ARMS = {
    "base": (0.0, 1.0),
    "energy": (2.0, 1.0),
    "flight": (0.0, 2.0),
    "both": (2.0, 2.0),
}
SEEDS = (41211, 41237)
CONDITIONS = [(size, savo) for size in (4, 8) for savo in (False, True)]
FOCAL = "Einstein"
HEAVY_CORES = 3


def make_lobby(size, savo, arm):
    energy, flight = ARMS[arm]
    lobby = [run.einsteinbot(FOCAL, {
        "velocity_cost_ticks": energy,
        "flight_cost_scale": flight,
    })]
    opponents = [
        {"name": f"Sample-{i}", "kind": "nwbot-py", "heavy": False}
        for i in range(1, size)
    ]
    if savo:
        opponents[0] = run.newton_bot("Savo", server_planets=False)
    return lobby + opponents


def schedule(seeds=SEEDS, selected_arms=tuple(ARMS)):
    # Shuffle policies within each roster/map group. run_block also shuffles seats,
    # with a seed and initial lobby order that stay identical within the group.
    rng = random.Random(1703)
    cases = []
    for seed in seeds:
        for size, savo in CONDITIONS:
            arms = list(selected_arms)
            rng.shuffle(arms)
            for arm in arms:
                condition = f"{size}p-{'savo' if savo else 'sample'}"
                cases.append({
                    "seed": seed, "condition": condition, "arm": arm, "size": size, "savo": savo,
                    "directory": f"{seed}/{condition}/{arm}",
                })
    return cases


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="new directory for game results")
    parser.add_argument("--bin-dir", type=Path, required=True, help="Einsteinbot and bind shim")
    parser.add_argument("--servers", type=int, default=4)
    parser.add_argument("--roundtime", type=int, default=70)
    parser.add_argument("--base-port", type=int, default=3730)
    parser.add_argument("--display-base", type=int, default=130)
    parser.add_argument("--http-base", type=int, default=8930)
    parser.add_argument("--seed", type=int, action="append", help="override paired map seed list")
    parser.add_argument("--arm", action="append", choices=ARMS, help="override policy arms")
    args = parser.parse_args()
    args.out = args.out.resolve()
    run.BIN = args.bin_dir.resolve()
    run.SERVER_SETTINGS["startpause"] = "12"
    cores = sorted(os.sched_getaffinity(0))
    cores_per_server = 2 * HEAVY_CORES
    if not 1 <= args.servers <= len(cores) // cores_per_server:
        parser.error(f"need {cores_per_server} available CPU IDs per server")
    seeds, arms = args.seed or SEEDS, args.arm or tuple(ARMS)
    if len(set(seeds)) != len(seeds) or len(set(arms)) != len(arms):
        parser.error("seed and arm lists must not contain duplicates")
    cases = schedule(seeds, arms)
    args.out.mkdir(parents=True, exist_ok=False)
    (args.out / "manifest.json").write_text(json.dumps(cases, indent=2) + "\n")

    pending = Queue()
    for case in cases:
        name = f"{case['condition']}-{case['arm']}"
        run.LEAGUES[name] = {
            "sendplanets": "0",
            "lobby": make_lobby(case["size"], case["savo"], case["arm"]),
        }
        pending.put((name, case))

    def worker(slot):
        assigned = cores[slot * cores_per_server:(slot + 1) * cores_per_server]
        failed = []
        while True:
            try:
                name, case = pending.get_nowait()
            except Empty:
                return failed
            settings = SimpleNamespace(
                out=args.out / case["directory"], base_port=args.base_port,
                display_base=args.display_base, http_base=args.http_base,
                seed_base=case["seed"] - 1000 * slot - 500000,
                roundtime=args.roundtime, rounds=1, boardtime=5, cores_heavy=HEAVY_CORES,
            )
            try:
                run.run_block(settings, name, 0, slot, assigned)
            except Exception as error:
                failed.append(case["directory"])
                print(f"{case['directory']} failed: {error!r}", flush=True)

    with ThreadPoolExecutor(max_workers=args.servers) as executor:
        if any(list(executor.map(worker, range(args.servers)))):
            raise SystemExit("one or more games failed; raw results are preserved")


if __name__ == "__main__":
    main()
