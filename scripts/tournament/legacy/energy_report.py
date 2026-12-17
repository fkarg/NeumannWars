#!/usr/bin/env python3
"""Score energy experiments only within complete paired map/roster groups."""

import argparse
from collections import defaultdict, deque
from hashlib import sha256
import json
from pathlib import Path
import sqlite3
from statistics import median

from energy_sweep import ARMS, FOCAL
from referee import check_scores, parse_fields, read_block


OPENING_MS = 20_000


def planets_and_seats(block):
    planets, seats = [], {}
    for line in (block / "server.log").read_text().splitlines():
        if not line.startswith("REFEREE\t"):
            continue
        kind, fields = parse_fields(line)
        if kind == "planet":
            planets.append([fields[k] for k in ("x", "y", "radius", "mass")])
        elif kind == "score":
            seats[fields["name"]] = int(fields["slot"])
    if len(planets) != 24:
        raise ValueError(f"{block}: expected the first round's 24 planets")
    return sha256(json.dumps(planets).encode()).hexdigest(), seats


def paid(event):
    return not (event["velocity"] == 3.0 and event["angle"] % 1 != 0.0)


def captured_costs(database, start, end, opening_end):
    own, latest_energy, launches, matched = None, None, [], []
    positions, finishes = {}, deque(maxlen=16)
    with sqlite3.connect(f"{database.resolve().as_uri()}?mode=ro", uri=True) as db:
        events = db.execute(
            """select timestamp_unix_ms,event_json from events
               where direction='inbound' order by capture_id,sequence"""
        )
        for stamp, raw in events:
            event = json.loads(raw)["event"]
            kind = event["type"]
            player = event.get("player_id")
            if kind == "own_id":
                own = player
            elif kind == "own_energy" and start <= stamp < opening_end:
                latest_energy = event["energy"]
            elif kind == "shot_begin" and player == own and start <= stamp < end and paid(event):
                launches.append((stamp, event["velocity"]))
            elif kind == "shot_fin" and event["points"]:
                finishes.append((stamp, player, event["points"][-1], len(event["points"]) - 1, paid(event)))
            elif kind == "player_leave":
                positions.pop(player, None)
            elif kind == "player_position":
                old = positions.get(player)
                position = (event["x"], event["y"])
                positions[player] = position
                if old is None or old == position or not finishes:
                    continue
                while finishes and finishes[0][0] < stamp - 250:
                    finishes.popleft()
                if not finishes:
                    continue
                distances = [(old[0] - p["x"]) ** 2 + (old[1] - p["y"]) ** 2 for _, _, p, _, _ in finishes]
                nearest = min(range(len(distances)), key=distances.__getitem__)
                if distances[nearest] <= 12.0 ** 2:
                    _, shooter, _, ticks, costs_energy = finishes[nearest]
                    del finishes[nearest]
                    if shooter == own and player != own and costs_energy and start <= stamp < end:
                        matched.append(ticks)
    if own is None:
        raise ValueError(f"{database}: missing own ID")
    return {
        "launches": len(launches),
        "energy": sum(v for _, v in launches),
        "first_launch_s": (launches[0][0] - start) / 1000 if launches else None,
        "opening_launches": sum(t < opening_end for t, _ in launches),
        "opening_energy_spent": sum(v for t, v in launches if t < opening_end),
        "last_opening_energy_report": latest_energy,
        "matched_paid_kills": len(matched),
        "median_ticks_matched_kills": median(matched) if matched else None,
    }


def game(block, case):
    meta, rounds, kills = read_block(block)
    if meta.get("missing_joins") or meta.get("unexpected_joins") or len(rounds) != 1:
        raise ValueError(f"{block}: incomplete game")
    rnd, = rounds
    planets, seats = planets_and_seats(block)
    names = {entry["name"] for entry in meta["entries"]}
    if check_scores(rounds) or rnd["full"] != names or set(seats) != names:
        raise ValueError(f"{block}: referee score or player coverage check failed")
    start, end = rnd["start_ms"], rnd["end_ms"]
    opening_end = start + OPENING_MS
    focal_kills = [k for k in kills if k["killer"] == FOCAL and k["victim"] != FOCAL]
    opposition = {
        name: {
            "kills": rnd["kills"][name], "deaths": rnd["deaths"][name],
            "opening_kills": sum(k["killer"] == name and k["victim"] != name
                                 and k["wall_ms"] < opening_end for k in kills),
        }
        for name in sorted(names - {FOCAL})
    }
    return {
        **case, "planets": planets, "seats": seats, "seconds": (end - start) / 1000,
        "points": rnd["points"][FOCAL], "kills": rnd["kills"][FOCAL], "deaths": rnd["deaths"][FOCAL],
        "opening_points": sum(k["points"] for k in focal_kills if k["wall_ms"] < opening_end),
        "opening_kills": sum(k["wall_ms"] < opening_end for k in focal_kills),
        "opening_deaths": sum(k["victim"] == FOCAL and k["wall_ms"] < opening_end for k in kills),
        "first_kill_s": (focal_kills[0]["wall_ms"] - start) / 1000 if focal_kills else None,
        "opposition": opposition,
        **captured_costs(block / f"{FOCAL}.sqlite3", start, end, opening_end),
    }


def complete_pairs(games):
    grouped = defaultdict(dict)
    for result in games:
        grouped[(result["seed"], result["condition"])][result["arm"]] = result
    paired, mismatches = [], []
    metrics = ("points", "opening_points", "kills", "deaths", "launches", "energy")
    for key, group in sorted(grouped.items()):
        if group.keys() != ARMS.keys():
            continue
        baseline = group["base"]
        if any((row["planets"], row["seats"]) != (baseline["planets"], baseline["seats"])
               for row in group.values()):
            mismatches.append(key)
            continue
        paired.append({
            "seed": key[0], "condition": key[1],
            "delta_from_base": {
                arm: {metric: row[metric] - baseline[metric] for metric in metrics}
                for arm, row in group.items() if arm != "base"
            },
        })
    return paired, mismatches


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("games", type=Path)
    args = parser.parse_args()
    cases = json.loads((args.games / "manifest.json").read_text())
    games, unavailable = [], []
    for case in cases:
        block = args.games / case["directory"] / f"{case['condition']}-{case['arm']}-b00"
        try:
            games.append(game(block, case))
        except (OSError, sqlite3.Error, ValueError, KeyError) as error:
            unavailable.append({"case": case["directory"], "reason": str(error)})
    paired, mismatches = complete_pairs(games)
    print(json.dumps({"games": games, "paired": paired, "unavailable": unavailable,
                      "pairing_mismatches": mismatches}, indent=2))


if __name__ == "__main__":
    main()
