#!/usr/bin/env python3
"""Check whether causal lobby signals predict a target being taken before impact."""

import argparse
from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
import json
from pathlib import Path
import sqlite3

import numpy as np

from energy_report import FOCAL, paid, planets_and_seats
from reconstruct import reconstructed, referee
from referee import parse_fields


WINDOW_MS = 20_000
PRIOR_SECONDS = 10.0
BOUNDARY_SLACK_MS = 50
MODELS = {
    "geometry_phase": 2,
    "plus_count": 3,
    "plus_pressure": 5,
    "plus_target_deaths": 6,
}


def risk_window(deaths, start_ms, end_ms, own, victim):
    """Stop exposure at the first new life. Only a third-party kill is an event."""
    times = [stamp for stamp, _ in deaths]
    if bisect_left(times, start_ms - BOUNDARY_SLACK_MS) != bisect_right(
        times, start_ms + BOUNDARY_SLACK_MS
    ):
        return None
    index = bisect_right(times, start_ms)
    if index == len(deaths) or deaths[index][0] > end_ms:
        return (end_ms - start_ms) / 1000, False, False
    stamp, killer = deaths[index]
    external = killer not in (own, victim)
    return (stamp - start_ms) / 1000, external, not external


def game_rows(directory, case):
    block = directory / case["directory"] / f"{case['condition']}-{case['arm']}-b00"
    rounds, _ = referee(block)
    _, seats = planets_and_seats(block)
    if len(rounds) != 1 or len(seats) != case["size"]:
        raise ValueError(f"{block}: incomplete game")
    own = seats[FOCAL]
    (_, start, end), = rounds
    deaths = defaultdict(list)
    for line in (block / "server.log").read_text().splitlines():
        if line.startswith("REFEREE\tkill\t"):
            _, fields = parse_fields(line)
            deaths[int(fields["victim"])].append((int(fields["wall_ms"]), int(fields["killer"])))
    for events in deaths.values():
        events.sort()
    db_path = block / f"{FOCAL}.sqlite3"
    past_kills = sorted(reconstructed(db_path, 1))
    with sqlite3.connect(f"{db_path.resolve().as_uri()}?mode=ro", uri=True) as db:
        past_launches = sorted(
            (stamp, event["player_id"])
            for stamp, raw in db.execute(
                """select timestamp_unix_ms,event_json from events
                   where direction='inbound' and event_type='shot_begin'"""
            )
            if paid(event := json.loads(raw)["event"])
        )
        decisions = db.execute("select data_json from diagnostics where kind='target_decision'")
        for (raw,) in decisions:
            decision = json.loads(raw)
            snapshot = decision.get("bot_state") or {}
            now = snapshot.get("clock_ms")
            roster = {int(p): point for p, point in snapshot.get("player_positions", {}).items()}
            if now is None or own not in roster or not start <= now < end:
                continue
            step_rate = snapshot.get("step_rate") or 60.0
            longest = {}
            for shot in (decision.get("decision") or {}).get("top_hits", []):
                victim = shot["victim"]
                if victim in roster and victim != own:
                    longest[victim] = max(longest.get(victim, 0), shot["flight_ticks"] - 1)
            window = max(start, now - WINDOW_MS)
            past = [(killer, victim) for t, killer, victim in past_kills if window <= t < now]
            shots = Counter(player for t, player in past_launches if window <= t < now)
            seconds = (now - window) / 1000 + PRIOR_SECONDS
            age = (now - start) / 1000
            for victim, ticks in longest.items():
                horizon = min(now + 1000 * ticks / step_rate, end)
                if horizon <= now:
                    continue
                exposure = risk_window(deaths[victim], now, horizon, own, victim)
                if exposure is None:
                    continue
                others = set(roster) - {own, victim}
                attack_kills = sum(killer in others and killer != target for killer, target in past)
                target_deaths = sum(killer in others and target == victim for killer, target in past)
                launch_rate = sum(shots[p] for p in others) / (seconds * max(1, len(others)))
                kill_rate = attack_kills / (seconds * max(1, len(others)))
                dx = roster[own]["x"] - roster[victim]["x"]
                dy = roster[own]["y"] - roster[victim]["y"]
                yield {
                    "seed": case["seed"], "condition": case["condition"], "arm": case["arm"],
                    "age": age, "seconds": exposure[0], "event": exposure[1], "censored": exposure[2],
                    "features": [
                        float(np.hypot(dx, dy)), np.log1p(age), len(others),
                        launch_rate, kill_rate, target_deaths / seconds,
                    ],
                }


def fit_hazard(rows, width):
    inputs = np.asarray([row["features"][:width] for row in rows])
    mean, scale = inputs.mean(axis=0), inputs.std(axis=0)
    scale[scale == 0] = 1.0
    x = np.column_stack((np.ones(len(inputs)), (inputs - mean) / scale))
    t = np.asarray([row["seconds"] for row in rows])
    y = np.asarray([row["event"] for row in rows], dtype=float)
    if not y.any():
        raise ValueError("the training fold has no observed external removals")
    weights = np.zeros(x.shape[1])
    weights[0] = np.log(y.sum() / t.sum())
    # Regularized exponential survival likelihood. An observed preemption contributes
    # log(rate); each row contributes its observed at-risk exposure until censoring.
    ridge = np.diag([0.0] + [1.0] * width)
    for _ in range(25):
        fitted = t * np.exp(np.clip(x @ weights, -20.0, 10.0))
        gradient = x.T @ (fitted - y) + ridge @ weights
        hessian = (x.T * fitted) @ x + ridge
        step = np.linalg.solve(hessian, gradient)
        weights -= step
        if np.max(np.abs(step)) < 1e-8:
            break
    return mean, scale, weights


def validate(rows):
    results = {}
    seeds = sorted({row["seed"] for row in rows})
    if len(seeds) < 2:
        raise ValueError("at least two distinct seeds are needed to hold one out")
    for seed in seeds:
        train = [row for row in rows if row["seed"] != seed]
        test = [row for row in rows if row["seed"] == seed]
        t = np.asarray([row["seconds"] for row in test])
        y = np.asarray([row["event"] for row in test])
        folds = {}
        for name, width in MODELS.items():
            mean, scale, weights = fit_hazard(train, width)
            inputs = np.asarray([row["features"][:width] for row in test])
            log_rate = np.clip(weights[0] + ((inputs - mean) / scale) @ weights[1:], -20.0, 10.0)
            expected = t * np.exp(log_rate)
            folds[name] = {
                "loss_per_100_rows": float(100 * np.mean(expected - y * log_rate)),
                "expected_events": float(expected.sum()),
            }
        results[seed] = {"events": int(y.sum()), "rows": len(test), "models": folds}
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("games", type=Path)
    parser.add_argument("--baseline-only", action="store_true")
    args = parser.parse_args()
    cases = json.loads((args.games / "manifest.json").read_text())
    rows = [
        row for case in cases if not args.baseline_only or case["arm"] == "base"
        for row in game_rows(args.games, case)
    ]
    strata = defaultdict(lambda: {"rows": 0, "events": 0, "censored": 0, "exposure_s": 0.0})
    for row in rows:
        phase = "opening" if row["age"] < 20.0 else "later"
        group = strata[f"{row['condition']}:{phase}"]
        group["rows"] += 1
        group["events"] += row["event"]
        group["censored"] += row["censored"]
        group["exposure_s"] += row["seconds"]
    print(json.dumps({"strata": strata, "leave_seed_out": validate(rows)}, indent=2))


if __name__ == "__main__":
    main()
