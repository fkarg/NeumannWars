"""Compare two native tournaments, reporting candidate minus baseline per minute."""

import argparse
import json
import statistics
from collections import defaultdict
from pathlib import Path

from score import read_block


def matches(root):
    games = {}
    for folder in root.glob("main-b*"):
        meta, [row], _ = read_block(folder)
        seed = meta["seed"]
        if seed in games:
            raise ValueError(f"duplicate seed {seed} in {root}")
        games[seed] = (
            [entry["name"] for entry in meta["entries"]],
            meta["result"],
            row,
        )
    plan = root / "plan.json"
    if plan.exists() and len(games) != json.loads(plan.read_text())["rounds"]:
        raise ValueError(f"incomplete tournament in {root}")
    return games


def compare(baseline, candidate):
    old, new = matches(baseline), matches(candidate)
    if not old or old.keys() != new.keys():
        raise ValueError("need identical nonempty seed sets")
    deltas = defaultdict(lambda: defaultdict(list))
    for seed, (names, a, before) in old.items():
        seats, b, after = new[seed]
        if seats != names:
            raise ValueError(f"seat mismatch for seed {seed}")
        for key in ("seconds", "wells", "spawns"):
            if a[key] != b[key]:
                raise ValueError(f"{key} mismatch for seed {seed}")
        for name in names:
            for metric in ("kills", "points"):
                deltas[name][metric].append(
                    (after[metric][name] - before[metric][name]) * 60 / a["seconds"]
                )
    report = {}
    for name, metrics in deltas.items():
        report[name] = {}
        for metric, values in metrics.items():
            report[name][metric] = {
                "mean": statistics.mean(values),
                "median": statistics.median(values),
                "sample_sd": statistics.stdev(values) if len(values) > 1 else None,
                "wins": sum(v > 0 for v in values),
                "ties": values.count(0),
                "losses": sum(v < 0 for v in values),
            }
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    print(json.dumps(compare(args.baseline, args.candidate), indent=2, sort_keys=True))
