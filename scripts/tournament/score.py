"""Tournament scorer: per-round results from the referee log, ratings, variant effects.

Reads every OUT/<league>-bNN/ block written by run.py or the legacy C referee, keeps the rounds that ended (round_end), and writes into OUT/score-<league>/:
  rounds.csv   one row per bot per round (points, kills, deaths, self-kills, presence)
  kills.csv    one row per referee kill line, with entry names
  report.md    sanity table, Plackett-Luce ranking, paired variant effects, kill matrix
  ratings.png  forest plots of the ranking and the paired effects

Methods: batch Plackett-Luce (choix ILSR, small
regularisation) on each round's finishing order by server points, ties by fewer deaths, then
random; paired round-level differences in points per minute against a reference entry; all
intervals are percentile bootstraps over rounds (the round is the resampling unit).

Run with: uv run --with numpy --with scipy --with choix --with matplotlib python score.py OUT
"""

import argparse
import csv
import json
import math
import random
from collections import defaultdict
from pathlib import Path


def parse_fields(line):
    parts = line.rstrip("\n").split("\t")
    fields = {}
    for part in parts[2:]:
        key, _, value = part.partition("=")
        fields[key] = value
    return parts[1], fields


def strip_ip(ip):
    return ip.removeprefix("::ffff:")


def native_round(meta):
    """Use authoritative slot IDs, including self-kills and two-point bounties."""
    result = meta["result"]
    names = [entry["name"] for entry in meta["entries"]]
    players = result["players"]
    if (
        result["seed"] != meta["seed"]
        or result["ticks"] != result["seconds"] * 60
        or [p["slot"] for p in players] != list(range(len(names)))
        or len(set(names)) != len(names)
    ):
        raise ValueError("inconsistent native match metadata")
    row = {
        "block": meta["block"],
        "slot": meta["slot"],
        "seed": meta["seed"],
        "round": 1,
        "start_ms": 0,
        "end_ms": result["seconds"] * 1000,
        "present_at_start": set(names),
        "full": set(names),
        "points": defaultdict(int),
        "deaths": defaultdict(int),
        "kills": defaultdict(int),
        "self": defaultdict(int),
        "kill_pairs": defaultdict(int),
        "scores": {names[p["slot"]]: (p["points"], p["deaths"]) for p in players},
    }
    kills = []
    for hit in result["hits"]:
        if not (
            0 <= hit["step"] < result["ticks"]
            and 0 <= hit["killer"] < len(names)
            and 0 <= hit["victim"] < len(names)
        ):
            raise ValueError("invalid hit step or slot")
        k, v = names[hit["killer"]], names[hit["victim"]]
        points = hit["points"]
        if points not in ((0,) if k == v else (1, 2)):
            raise ValueError("invalid hit points")
        row["points"][k] += points
        row["deaths"][v] += 1
        if k == v:
            row["self"][v] += 1
        else:
            row["kills"][k] += 1
            row["kill_pairs"][k, v] += 1
        kills.append(
            {
                "block": meta["block"],
                "round": 1,
                "wall_ms": "",
                "step": hit["step"],
                "killer": k,
                "victim": v,
                "points": points,
                "bounty": int(points == 2),
            }
        )
    if check_scores([row]):
        raise ValueError("hit log does not match final scores")
    return meta, [row], kills


def read_block(block_dir):
    """Rounds of one block: list of dicts with per-entry rows, and the kill list."""
    meta = json.loads((block_dir / "block.json").read_text())
    if "result" in meta:
        return native_round(meta)
    by_address = {e["address"]: e["name"] for e in meta["entries"]}
    slot_entry = {}  # current entry per slot
    intervals = defaultdict(list)  # entry -> [join_ms, leave_ms or None] per connection
    rounds, kills = [], []
    current = None
    last_wall = None
    with (block_dir / "server.log").open(errors="replace") as log:
        for line in log:
            if not line.startswith("REFEREE\t"):
                continue
            kind, f = parse_fields(line)
            wall = int(f["wall_ms"]) if "wall_ms" in f else last_wall
            last_wall = wall
            if kind == "join":
                name = by_address.get(strip_ip(f["ip"]), f"?{f['ip']}")
                slot_entry[int(f["slot"])] = name
                intervals[name].append([wall, None])
            elif kind == "leave":
                name = slot_entry.pop(int(f["slot"]), None)
                if name:
                    intervals[name][-1][1] = wall
            elif kind == "round_start":
                current = {
                    "block": meta["block"],
                    "slot": meta["slot"],
                    "seed": meta["seed"],
                    "round": int(f["round"]),
                    "start_ms": wall,
                    "present_at_start": set(slot_entry.values()),
                    "points": defaultdict(int),
                    "kills": defaultdict(int),
                    "deaths": defaultdict(int),
                    "self": defaultdict(int),
                    "kill_pairs": defaultdict(int),
                    "scores": {},
                }
            elif kind == "kill" and current is not None:
                killer = slot_entry.get(int(f["killer"]), f"?slot{f['killer']}")
                victim = slot_entry.get(int(f["victim"]), f"?slot{f['victim']}")
                points = int(f["points"])
                current["points"][killer] += points
                current["deaths"][victim] += 1
                if killer == victim:
                    current["self"][victim] += 1
                else:
                    current["kills"][killer] += 1
                    current["kill_pairs"][(killer, victim)] += 1
                kills.append(
                    {
                        "block": meta["block"],
                        "round": current["round"],
                        "wall_ms": wall,
                        "step": f["step"],
                        "killer": killer,
                        "victim": victim,
                        "points": points,
                        "bounty": f["bounty"],
                    }
                )
            elif kind == "round_end" and current is not None:
                current["end_ms"] = wall
                rounds.append(current)
            elif kind == "score" and rounds and rounds[-1] is current:
                current["scores"][slot_entry.get(int(f["slot"]))] = (
                    int(f["kills"]),
                    int(f["deaths"]),
                )
    finished = {r["round"] for r in rounds}
    kills = [hit for hit in kills if hit["round"] in finished]
    # presence: entries connected for the whole round (one connection spanning start to end)
    for r in rounds:
        r["full"] = {
            name
            for name, spans in intervals.items()
            if any(
                a <= r["start_ms"] and (b is None or b >= r["end_ms"]) for a, b in spans
            )
        }
    return meta, rounds, kills


def check_scores(rounds):
    """The server's own end-of-round score (kills field = points incl. bounty) must equal the sum
    of the kill lines for entries present at the end; returns mismatches."""
    bad = []
    for r in rounds:
        for name, (score, deaths) in r["scores"].items():
            if name is None:
                continue
            if score != r["points"][name] or deaths != r["deaths"][name]:
                bad.append(
                    (
                        r["block"],
                        r["round"],
                        name,
                        score,
                        r["points"][name],
                        deaths,
                        r["deaths"][name],
                    )
                )
    return bad


def ranking(r, rng):
    """Finishing order of the entries present for the whole round."""
    names = sorted(r["full"])
    rng.shuffle(names)  # random tie break
    return sorted(names, key=lambda n: (-r["points"][n], r["deaths"][n]))


def fit_pl(rankings, items, alpha):
    import choix

    index = {n: i for i, n in enumerate(items)}
    data = [tuple(index[n] for n in order) for order in rankings if len(order) >= 2]
    params = choix.ilsr_rankings(len(items), data, alpha=alpha)
    return params - params.mean()


RESAMPLE = "round"


def resample(values, keys, rng):
    """One bootstrap sample: rounds with replacement, or whole blocks (RESAMPLE == "block",
    keys give each value's block) when rounds within a block may be correlated."""
    if RESAMPLE == "round":
        return [values[rng.randrange(len(values))] for _ in values]
    groups = defaultdict(list)
    for v, k in zip(values, keys):
        groups[k].append(v)
    groups = list(groups.values())
    return [v for _ in groups for v in groups[rng.randrange(len(groups))]]


def bootstrap(values, stat, n, rng, keys=None):
    values = list(values)
    keys = keys or [None] * len(values)
    import numpy as np

    return np.percentile(
        [stat(resample(values, keys, rng)) for _ in range(n)], [2.5, 97.5], axis=0
    )


def block_key(r):
    return (r["run"], r["block"])


def main():
    import numpy as np

    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("out", nargs="+", help="run directories (several are pooled)")
    parser.add_argument("--league", default="main")
    parser.add_argument(
        "--reference",
        help="entry the paired effects compare to (default: first alphabetically)",
    )
    parser.add_argument("--bootstrap", type=int, default=2000)
    parser.add_argument("--alpha", type=float, default=0.05, help="PL regularisation")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--report-dir", default=None)
    parser.add_argument(
        "--resample",
        choices=["round", "block"],
        default="round",
        help="bootstrap unit; block when there are enough blocks (>= 10)",
    )
    args = parser.parse_args()
    global RESAMPLE
    RESAMPLE = args.resample
    rng = random.Random(args.seed)

    rounds, kills, metas = [], [], []
    for out in args.out:
        for block_dir in sorted(Path(out).glob(f"{args.league}-b*")):
            if not (block_dir / "block.json").exists():
                continue
            meta, rs, ks = read_block(block_dir)
            for r in rs:
                r["run"] = out
            metas.append(meta)
            rounds += rs
            kills.extend({"run": out, **k} for k in ks)
    if not rounds:
        raise SystemExit("no finished rounds")
    report_dir = Path(args.report_dir or Path(args.out[0]) / f"score-{args.league}")
    report_dir.mkdir(parents=True, exist_ok=True)
    items = sorted({n for r in rounds for n in r["present_at_start"]})

    if len({"result" in m for m in metas}) > 1:
        raise SystemExit("score native and legacy matches separately")
    if "result" in metas[0] and len({m["seed"] for m in metas}) != len(metas):
        raise SystemExit("repeated native seeds would count the same layout twice")
    if args.reference is None:
        args.reference = items[0]
    if args.reference not in items:
        raise SystemExit("reference not in roster")
    with open(report_dir / "rounds.csv", "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(
            [
                "run",
                "block",
                "round",
                "seed",
                "entry",
                "full_round",
                "minutes",
                "points",
                "kills",
                "deaths",
                "self_kills",
                "server_score",
                "server_deaths",
            ]
        )
        for r in rounds:
            minutes = (r["end_ms"] - r["start_ms"]) / 60000
            for n in sorted(r["present_at_start"]):
                s = r["scores"].get(n, ("", ""))
                w.writerow(
                    [
                        r["run"],
                        r["block"],
                        r["round"],
                        r["seed"],
                        n,
                        int(n in r["full"]),
                        f"{minutes:.3f}",
                        r["points"][n],
                        r["kills"][n],
                        r["deaths"][n],
                        r["self"][n],
                        s[0],
                        s[1],
                    ]
                )
    with open(report_dir / "kills.csv", "w", newline="") as f:
        w = csv.DictWriter(
            f,
            fieldnames=[
                "run",
                "block",
                "round",
                "wall_ms",
                "step",
                "killer",
                "victim",
                "points",
                "bounty",
            ],
        )
        w.writeheader()
        w.writerows(kills)

    lines = [f"# Tournament report: league {args.league}", ""]
    durations = [(r["end_ms"] - r["start_ms"]) / 1000 for r in rounds]
    lines.append(
        f"{len(rounds)} finished rounds from {len(metas)} blocks; round duration "
        f"{min(durations):.1f}-{max(durations):.1f} s. "
        f"{len(kills)} deaths including self-kills. Intervals: 95% percentile bootstrap over rounds "
        f"({args.bootstrap} resamples, unit: {args.resample})."
    )
    bad = check_scores(rounds)
    lines.append(
        f"Referee self-check: server end-of-round scores vs summed kill lines: "
        f"{'all match' if not bad else f'{len(bad)} mismatches: {bad[:5]}'}."
    )
    partial = [
        (r["block"], r["round"], sorted(r["present_at_start"] - r["full"]))
        for r in rounds
        if r["present_at_start"] - r["full"]
    ]
    missing = [
        (r["block"], r["round"], sorted(set(items) - r["present_at_start"]))
        for r in rounds
        if set(items) - r["present_at_start"]
    ]
    lines.append(
        f"Partial presence (left during the round): {partial or 'none'}; "
        f"absent at round start: {missing or 'none'}."
    )
    lines.append("")

    # Sanity table
    lines += [
        "## Per-entry rates (full rounds only)",
        "",
        "| entry | rounds | points/min | kills/min | deaths/min | self-kills/round | mean rank |",
        "|---|---|---|---|---|---|---|",
    ]
    orders = [ranking(r, rng) for r in rounds]
    for n in items:
        rs = [r for r in rounds if n in r["full"]]
        if not rs:
            continue

        def rates(sample, n=n):
            mins = sum((r["end_ms"] - r["start_ms"]) / 60000 for r in sample)
            return [
                sum(r["points"][n] for r in sample) / mins,
                sum(r["kills"][n] for r in sample) / mins,
                sum(r["deaths"][n] for r in sample) / mins,
                sum(r["self"][n] for r in sample) / len(sample),
            ]

        point = rates(rs)
        lo, hi = bootstrap(rs, rates, args.bootstrap, rng, [block_key(r) for r in rs])
        ranks = [order.index(n) + 1 for order in orders if n in order]
        cells = [f"{p:.2f} [{a:.2f}, {b:.2f}]" for p, a, b in zip(point, lo, hi)]
        lines.append(
            f"| {n} | {len(rs)} | " + " | ".join(cells) + f" | {np.mean(ranks):.2f} |"
        )
    lines.append("")

    # Plackett-Luce
    strength = fit_pl(orders, items, args.alpha)
    boot = []
    for _ in range(args.bootstrap):
        sample = resample(rounds, [block_key(r) for r in rounds], rng)
        boot.append(fit_pl([ranking(r, rng) for r in sample], items, args.alpha))
    lo, hi = np.percentile(boot, [2.5, 97.5], axis=0)
    order = np.argsort(-strength)
    lines += [
        "## Plackett-Luce ranking",
        "",
        (
            f"Log-worth, centred on the mean (choix ILSR, alpha {args.alpha}); a difference of d means "
            f"exp(d) times as likely to finish ahead in a pairwise comparison."
        ),
        "",
        "| rank | entry | log-worth [95% CI] |",
        "|---|---|---|",
    ]
    for rank, i in enumerate(order, 1):
        lines.append(
            f"| {rank} | {items[i]} | {strength[i]:+.2f} [{lo[i]:+.2f}, {hi[i]:+.2f}] |"
        )
    lines.append("")

    # Paired effects
    paired = {}
    lines += [
        f"## Paired effects against {args.reference}",
        "",
        (
            "Per round where both played the whole round: entry minus reference, points per minute. "
            "Rounds needed: for a 95% interval of half-width h, about (1.96 sd / h)^2."
        ),
        "",
        "| entry | rounds | mean diff [95% CI] | sd per round | rounds for h=0.25 | for h=0.1 |",
        "|---|---|---|---|---|---|",
    ]
    for n in items:
        if n == args.reference:
            continue
        both = [r for r in rounds if n in r["full"] and args.reference in r["full"]]
        diffs = [
            (r["points"][n] - r["points"][args.reference])
            / ((r["end_ms"] - r["start_ms"]) / 60000)
            for r in both
        ]
        if len(diffs) < 2:
            continue
        mean = float(np.mean(diffs))
        sd = float(np.std(diffs, ddof=1))
        lo_d, hi_d = bootstrap(
            diffs,
            lambda s: float(np.mean(s)),
            args.bootstrap,
            rng,
            [block_key(r) for r in both],
        )
        paired[n] = (mean, lo_d, hi_d)
        need = [math.ceil((1.96 * sd / h) ** 2) for h in (0.25, 0.1)]
        lines.append(
            f"| {n} | {len(diffs)} | {mean:+.2f} [{lo_d:+.2f}, {hi_d:+.2f}] | {sd:.2f} | "
            f"{need[0]} | {need[1]} |"
        )
    lines.append("")

    # Kill matrix
    lines += [
        "## Kills (row killed column), all rounds",
        "",
        "| killer \\ victim | " + " | ".join(items) + " |",
        "|---|" + "---|" * len(items),
    ]
    totals = defaultdict(int)
    for r in rounds:
        for (k, v), c in r["kill_pairs"].items():
            totals[(k, v)] += c
        for v, c in r["self"].items():
            totals[(v, v)] += c
    for k in items:
        lines.append(
            f"| {k} | " + " | ".join(str(totals[(k, v)]) for v in items) + " |"
        )
    lines.append("")
    lines.append("Diagonal: self-kills (deaths without points).")
    (report_dir / "report.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))

    try:
        import matplotlib

        matplotlib.use("Agg")
        import matplotlib.pyplot as plt
    except ImportError:
        return
    fig, axes = plt.subplots(
        1, 2, figsize=(11, 0.45 * len(items) + 1.6), constrained_layout=True
    )
    ink, mark = "#3a3a3a", "#2a6fdb"
    ax = axes[0]
    ys = range(len(order))
    for y, i in zip(ys, order[::-1]):
        ax.plot([lo[i], hi[i]], [y, y], color=mark, lw=2, solid_capstyle="round")
        ax.plot(strength[i], y, "o", color=mark, ms=8, mec="white", mew=2)
    ax.set_yticks(list(ys), [items[i] for i in order[::-1]], color=ink)
    ax.axvline(0, color="#bbbbbb", lw=1)
    ax.set_title(
        "Plackett-Luce log-worth (95% bootstrap CI)", color=ink, fontsize=10, loc="left"
    )
    ax = axes[1]
    names = sorted(paired, key=lambda n: paired[n][0])
    for y, n in enumerate(names):
        m, a, b = paired[n]
        ax.plot([a, b], [y, y], color=mark, lw=2, solid_capstyle="round")
        ax.plot(m, y, "o", color=mark, ms=8, mec="white", mew=2)
    ax.set_yticks(range(len(names)), names, color=ink)
    ax.axvline(0, color="#bbbbbb", lw=1)
    ax.set_title(
        f"Points/min minus {args.reference}, paired by round",
        color=ink,
        fontsize=10,
        loc="left",
    )
    for ax in axes:
        for side in ("top", "right"):
            ax.spines[side].set_visible(False)
        ax.grid(axis="x", color="#eeeeee")
    fig.savefig(report_dir / "ratings.png", dpi=130)


if __name__ == "__main__":
    main()
