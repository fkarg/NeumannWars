#!/usr/bin/env python3
"""Reconcile history-pilot referee logs and compare mirrored layout blocks."""

import argparse
from collections import Counter, defaultdict
from itertools import combinations
import json
from pathlib import Path
import re
from statistics import correlation, mean, stdev

WIRE_COMMAND = re.compile(r'^\s*.* \((\d+)\): "(.*)"$')
PASSIVE_COMMAND = re.compile(r'(?:n .+|b [0-9]+|u)')
# NewtonWars network.c dispatches these literal first characters. All other
# nonempty commands enter the default branch and call updateAngle via atof.
NON_ANGLE_PREFIXES = frozenset("ntapvzTDFcbdfixeuqg")
SPLITS = ("opponent", "same_side", "passive")
PHASE_SECONDS = (60, 120, 180, 300)


def only(rows, kind):
    found = [fields for event, fields in rows if event == kind]
    if len(found) != 1:
        raise ValueError(f"expected exactly one {kind}, found {len(found)}")
    return found[0]


def by_slot(rows, kind):
    matching = [fields for event, fields in rows if event == kind]
    roster = {int(fields["slot"]): fields for fields in matching}
    if len(roster) != len(matching):
        raise ValueError(f"duplicate {kind} slot")
    return roster


def parse_log(path, passives=None):
    """Keep ordered referee events and angle attempts during the scored round."""
    passives = {} if passives is None else passives
    events, angles = [], Counter()
    playing = False
    with path.open(errors="replace") as log:
        for line in log:
            if line.startswith("REFEREE\t"):
                _, kind, *items = line.rstrip("\n").split("\t")
                fields = dict(item.split("=", 1) for item in items if "=" in item)
                events.append((kind, fields))
                if kind in ("round_start", "round_end"):
                    playing = kind == "round_start" and fields["round"] == "1"
            elif match := WIRE_COMMAND.match(line):
                slot, command = int(match[1]), match[2]
                if slot in passives and not PASSIVE_COMMAND.fullmatch(command):
                    raise ValueError(f"passive entrant {passives[slot]} sent unexpected wire command {command!r}")
                if playing and command and command[0] not in NON_ANGLE_PREFIXES:
                    angles[slot] += 1
    return events, angles


def check_settings(spec, server):
    if int(server["seed"]) != spec["seed"]:
        raise ValueError("referee seed does not match the manifest")
    expected = spec["settings"]
    for key in ("players", "planets", "rate", "limit", "roundtime", "boardtime", "sendplanets"):
        if key in expected and float(server[key]) != float(expected[key]):
            raise ValueError(f"referee setting {key} does not match the manifest")
    if server["sendplanets"] != "0":
        raise ValueError("referee disclosed planets")


def check_presence(events, seats):
    joined, names = {}, {}
    playing_started = False
    playing_ended = False
    for kind, fields in events:
        if kind == "round_start" and fields["round"] == "1":
            playing_started = True
            expected = {slot: seat["name"] for slot, seat in enumerate(seats)}
            if names != expected or set(joined) != set(expected):
                raise ValueError("scored round opened without the manifest roster")
        elif kind == "round_end" and fields["round"] == "1":
            playing_ended = True
        elif kind == "join" and not playing_ended:
            slot = int(fields["slot"])
            if playing_started or slot in joined or not 0 <= slot < len(seats):
                raise ValueError(f"unexpected join at slot {slot}")
            if fields["local"] != "0" or fields["ip"].removeprefix("::ffff:") != seats[slot]["address"]:
                raise ValueError(f"wrong remote binding at slot {slot}")
            joined[slot] = fields
        elif kind == "leave" and not playing_ended:
            raise ValueError(f"entrant left before round end at slot {fields['slot']}")
        elif kind == "name" and not playing_ended:
            slot = int(fields["slot"])
            if playing_started and fields["name"] != seats[slot]["name"]:
                raise ValueError(f"entrant name changed during scored play at slot {slot}")
            names[slot] = fields["name"]


def share(a, b):
    return a / (a + b) if a + b else None


def phase(seats, kills, seconds):
    sides = {
        side: {"kills": dict.fromkeys(SPLITS, 0), "points": dict.fromkeys(SPLITS, 0), "deaths": 0}
        for side in ("A", "B")
    }
    duels = {
        str(seat["duel"]): {"direct_points": {"A": 0, "B": 0}, "direct_kills": {"A": 0, "B": 0}}
        for seat in seats if seat["role"] == "active" and seat["duel"] is not None
    }
    incidental = {"kills": 0, "points": 0}
    off_duel = {side: {"kills": 0, "points": 0} for side in sides}
    for _, killer, victim, points in kills:
        killer_seat, victim_seat = seats[killer], seats[victim]
        from_side, victim_side = killer_seat["side"], victim_seat["side"]
        if victim_side in sides:
            sides[victim_side]["deaths"] += 1
        if killer == victim:
            continue
        if killer_seat["role"] == "passive":
            # The stock server emits debris owned by the dead target. It can
            # award credit to a passive player even when it never sent an angle.
            incidental["kills"] += 1
            incidental["points"] += points
            continue
        if victim_seat["role"] == "passive":
            split = "passive"
        elif from_side == victim_side:
            split = "same_side"
        else:
            split = "opponent"
        sides[from_side]["kills"][split] += 1
        sides[from_side]["points"][split] += points
        duel = killer_seat["duel"]
        if split == "opponent":
            if duel is not None and duel == victim_seat["duel"]:
                duels[str(duel)]["direct_points"][from_side] += points
                duels[str(duel)]["direct_kills"][from_side] += 1
            else:
                off_duel[from_side]["points"] += points
                off_duel[from_side]["kills"] += 1
    for stats in sides.values():
        stats["total_points_per_min"] = 60 * sum(stats["points"].values()) / seconds
        stats["total_kills_per_min"] = 60 * sum(stats["kills"].values()) / seconds
        stats["opponent_points_per_min"] = 60 * stats["points"]["opponent"] / seconds
        all_points = sum(stats["points"].values())
        stats["passive_point_fraction"] = stats["points"]["passive"] / all_points if all_points else None
    return {
        "active_share_a": share(sides["A"]["points"]["opponent"], sides["B"]["points"]["opponent"]),
        "active_kill_share_a": share(sides["A"]["kills"]["opponent"], sides["B"]["kills"]["opponent"]),
        "active_margin_a": sides["A"]["points"]["opponent"] - sides["B"]["points"]["opponent"],
        "total_share_a": share(sum(sides["A"]["points"].values()), sum(sides["B"]["points"].values())),
        "passive_incidental": incidental,
        "off_duel_opponent": off_duel,
        "sides": sides,
        "duels": {
            duel: {**counts, "direct_share_a": share(counts["direct_points"]["A"], counts["direct_points"]["B"])}
            for duel, counts in sorted(duels.items())
        },
    }


def score_game(path, spec, result, windows):
    seats = result["seats"]
    if result["game"] != spec or len(seats) != len(spec["seats"]) or any(
        actual["slot"] != index or any(actual[key] != value for key, value in planned.items())
        for index, (actual, planned) in enumerate(zip(seats, spec["seats"], strict=True))
    ):
        raise ValueError("result roster does not match the frozen game")
    passives = {slot: seat["name"] for slot, seat in enumerate(seats) if seat["role"] == "passive"}
    events, angles = parse_log(path / "server.log", passives)
    server = only(events, "start")
    check_settings(spec, server)
    check_presence(events, seats)
    only(events, "round_start")
    only(events, "round_end")
    active = [(kind, fields) for kind, fields in events if fields.get("round") == "1"]
    start = int(only(active, "round_start")["wall_ms"])
    end = int(only(active, "round_end")["wall_ms"])
    seconds = int(spec["settings"]["roundtime"])
    wall = (end - start) / 1000
    if seconds <= 0 or wall <= 0:
        raise ValueError("invalid scored duration")
    slots = set(range(len(seats)))
    official = by_slot(active, "score")
    spawns = by_slot(active, "spawn")
    planets = sorted(
        tuple(fields[k] for k in ("x", "y", "radius", "mass"))
        for kind, fields in active if kind == "planet"
    )
    if slots != set(official) or slots != set(spawns) or len(planets) != int(server["planets"]):
        raise ValueError("incomplete scoreboard, spawn or planet fingerprint")
    points, deaths, kills = Counter(), Counter(), []
    for kind, fields in active:
        if kind != "kill":
            continue
        step, killer, victim, value = (int(fields[key]) for key in ("step", "killer", "victim", "points"))
        if not 0 <= step < seconds * 60 or value < 0 or killer not in slots or victim not in slots:
            raise ValueError("kill has an invalid step, score or slot")
        points[killer] += value
        deaths[victim] += 1
        kills.append((step, killer, victim, value))
    for slot, fields in official.items():
        if (fields["name"], int(fields["kills"]), int(fields["deaths"])) != (
            seats[slot]["name"], points[slot], deaths[slot]
        ):
            raise ValueError(f"referee score mismatch at slot {slot}")
    times = sorted({seconds, *(t for t in windows if 0 < t <= seconds)})
    return {
        "state": "complete",
        "wall_seconds": wall,
        "active_compute": {
            seat["name"]: {"cpus": seat.get("cpus"), "process_cpu_seconds": result.get("scored_cpu_seconds", {}).get(str(slot))}
            for slot, seat in enumerate(seats) if seat["role"] == "active"
        },
        "warnings": (
            (["pace outside 5% of nominal duration"] if abs(wall - seconds) > max(.6, .05 * seconds) else [])
            + [f"active entrant {seat['name']} sent no angle command"
               for slot, seat in enumerate(seats) if seat["role"] == "active" and not angles[slot]]
        ),
        "fingerprint": {"planets": planets, "spawns": {k: (v["x"], v["y"]) for k, v in spawns.items()}},
        "angle_commands": {seat["name"]: angles[slot] for slot, seat in enumerate(seats)},
        "official": {seats[slot]["name"]: {"points": points[slot], "deaths": deaths[slot]} for slot in slots},
        "phases": {str(t): phase(seats, [event for event in kills if event[0] < t * 60], t) for t in times},
    }


def measure_game(root, spec, windows):
    path = root / spec["id"]
    try:
        result = json.loads((path / "result.json").read_text())
    except FileNotFoundError:
        return {**spec, "state": "pending", "reason": "no finished result"}
    except (OSError, ValueError) as error:
        return {**spec, "state": "invalid", "reason": str(error)}
    if result.get("state") not in ("complete", "failed", "running"):
        return {**spec, "state": "invalid", "reason": "unrecognized runner state"}
    if result["state"] != "complete":
        return {**spec, "state": result["state"], "reason": result.get("reason")}
    try:
        return {**spec, **score_game(path, spec, result, windows)}
    except (OSError, ValueError, KeyError, TypeError) as error:
        return {**spec, "state": "invalid", "reason": str(error)}


def fingerprint_issues(first, second):
    a, b = first["fingerprint"], second["fingerprint"]
    issues = []
    if a["planets"] != b["planets"]:
        issues.append("planet mismatch")
    common = a["spawns"].keys() & b["spawns"].keys()
    if any(a["spawns"][slot] != b["spawns"][slot] for slot in common):
        issues.append("spawn mismatch")
    return issues


def avg(values):
    known = [value for value in values if value is not None]
    return mean(known) if known else None


def summarize_phase(group, seconds):
    phases = [game["phases"][seconds] for game in group]
    full_duels = phases[0]["duels"]
    return {
        **{key: avg(entry[key] for entry in phases)
           for key in ("active_share_a", "active_kill_share_a", "active_margin_a", "total_share_a")},
        "scoreless_orientations": sum(entry["active_share_a"] is None for entry in phases),
        "sides": {
            side: {key: avg(entry["sides"][side][key] for entry in phases)
                   for key in ("total_points_per_min", "opponent_points_per_min", "total_kills_per_min",
                               "passive_point_fraction")}
            for side in ("A", "B")
        },
        "direct_duel_share_a": {
            duel: avg(entry["duels"][duel]["direct_share_a"] for entry in phases)
            for duel in full_duels
        },
        "opponent_duel_interaction": {
            metric: {
                "off_duel": sum(entry["off_duel_opponent"][side][metric] for entry in phases for side in ("A", "B")),
                "all": sum(entry["sides"][side][metric]["opponent"] for entry in phases for side in ("A", "B")),
            }
            for metric in ("kills", "points")
        },
    }


def optional_correlation(pairs):
    pairs = [(a, b) for a, b in pairs if a is not None and b is not None]
    if len(pairs) < 3 or any(len(set(values)) < 2 for values in zip(*pairs)):
        return {"layout_count": len(pairs), "pearson": None}
    return {"layout_count": len(pairs), "pearson": correlation(*zip(*pairs))}


def agreement(pairs):
    paired = [(a, b) for a, b in pairs if a is not None and b is not None]
    non_tied = [(a, b) for a, b in paired if a != .5 and b != .5]
    return {
        "layout_count": len(paired),
        "non_tied_layouts": len(non_tied),
        "reversals": sum((a < .5) != (b < .5) for a, b in non_tied),
        "mean_absolute_share_delta": avg(abs(a - b) for a, b in paired),
    }


def remaining_margin_comparison(group, seconds, final):
    observations = []
    for block in group:
        phases = block["phases"]
        if seconds in phases and final in phases:
            early = phases[seconds]["active_margin_a"]
            rest = phases[final]["active_margin_a"] - early
            observations.append((early, rest))
    both = [(early, rest) for early, rest in observations if early and rest]
    return {
        "layout_count": len(observations),
        "non_tied_layouts": len(both),
        "same_direction": sum((early > 0) == (rest > 0) for early, rest in both),
        "opposite_direction": sum((early > 0) != (rest > 0) for early, rest in both),
    }


def has_mirrored_slots(first, second):
    a, b = first["seats"], second["seats"]
    if len(a) != len(b):
        return False
    for slot, seat in enumerate(a):
        if seat["role"] == "passive":
            expected = seat
        else:
            partner = [other for other in a if other["role"] == "active"
                       and other["duel"] == seat["duel"] and other["side"] != seat["side"]]
            if len(partner) != 1:
                return False
            expected = partner[0]
        if b[slot] != expected:
            return False
    return True


def blocks(games):
    by_seed, groups = defaultdict(list), defaultdict(list)
    for game in games:
        if game["state"] == "complete":
            by_seed[game["seed"]].append(game)
        key = (game["seed"], game["format"], game["passive_count"], game.get("matchup", ""))
        groups[key].append(game)
    issues = defaultdict(set)
    for same_seed in by_seed.values():
        for a, b in combinations(same_seed, 2):
            for issue in fingerprint_issues(a, b):
                issues[a["id"]].add(f"{issue} with {b['id']}")
                issues[b["id"]].add(f"{issue} with {a['id']}")
    for (seed, format_, count, matchup), group in groups.items():
        notes = [
            f"{game['id']}: {game['state']}" for game in group if game["state"] != "complete"
        ] + sorted({msg for game in group for msg in issues[game["id"]]})
        if sorted(game["orientation"] for game in group) != [0, 1]:
            notes.append("layout block requires both mirrored orientations")
        elif not has_mirrored_slots(*group):
            notes.append("assignments were not mirrored within nominal duels")
        yield {
            "seed": seed, "format": format_, "passive_count": count, "matchup": matchup,
            "games": [game["id"] for game in group], "eligible": not notes, "issues": notes,
            "phases": {sec: summarize_phase(group, sec) for sec in group[0]["phases"]} if not notes else {},
        }


def summarize_blocks(layouts, by_matchup=False):
    groups = defaultdict(list)
    for block in layouts:
        key = (block["format"], block["passive_count"], block["matchup"] if by_matchup else None)
        groups[key].append(block)
    for (format_, count, matchup), scheduled in groups.items():
        group = [block for block in scheduled if block["eligible"]]
        times = sorted({sec for block in group for sec in block["phases"]}, key=int)
        final = times[-1] if times else None
        yield {
            "format": format_, "passive_count": count, "matchup": matchup,
            "scheduled_layouts": len(scheduled), "complete_layouts": len(group),
            "phases": {
                sec: summarize_layout_phase(group, sec, final)
                for sec in times
            },
        }


def summarize_layout_phase(blocks, seconds, final):
    window = [block["phases"][seconds] for block in blocks if seconds in block["phases"]]
    shares = [p["active_share_a"] for p in window if p["active_share_a"] is not None]
    return {
        "mean_active_share_a": avg(shares),
        "active_share_layout_sd": stdev(shares) if len(shares) >= 2 else None,
        "active_share_informative_layouts": len(shares),
        "mean_active_kill_share_a": avg(p["active_kill_share_a"] for p in window),
        "mean_total_share_a": avg(p["total_share_a"] for p in window),
        "relative_to_final": agreement(
            (block["phases"][seconds]["active_share_a"], block["phases"][final]["active_share_a"])
            for block in blocks if seconds in block["phases"] and final in block["phases"]
        ),
        "relative_to_remaining_margin": (
            remaining_margin_comparison(blocks, seconds, final) if seconds != final else None
        ),
        "nominal_duel_correlation": optional_correlation(
            tuple(p["direct_duel_share_a"].values()) for p in window if len(p["direct_duel_share_a"]) == 2
        ),
    }


def compare_passive_counts(layouts):
    groups = defaultdict(list)
    for block in layouts:
        if block["eligible"]:
            groups[(block["seed"], block["format"], block["matchup"])].append(block)
    observations = defaultdict(list)
    for match in groups.values():
        for low, high in combinations(sorted(match, key=lambda x: x["passive_count"]), 2):
            final = max(low["phases"].keys() & high["phases"].keys(), key=int, default=None)
            if final is None:
                continue
            a, b = low["phases"][final], high["phases"][final]
            row = {
                "low_share_a": a["active_share_a"], "high_share_a": b["active_share_a"],
                "delta_total_ppm": sum(
                    b["sides"][s]["total_points_per_min"] - a["sides"][s]["total_points_per_min"]
                    for s in ("A", "B")
                ),
                "delta_active_ppm": sum(
                    b["sides"][s]["opponent_points_per_min"] - a["sides"][s]["opponent_points_per_min"]
                    for s in ("A", "B")
                ),
            }
            observations[low["format"], low["passive_count"], high["passive_count"], int(final)].append(row)
    return [
        {
            "format": format_, "low_passive_count": low, "high_passive_count": high, "seconds": seconds,
            "complete_layouts": len(rows),
            "active_share_agreement": agreement((row["low_share_a"], row["high_share_a"]) for row in rows),
            "mean_delta_total_points_per_min": mean(row["delta_total_ppm"] for row in rows),
            "mean_delta_active_points_per_min": mean(row["delta_active_ppm"] for row in rows),
        }
        for (format_, low, high, seconds), rows in sorted(observations.items())
    ]


def compare_formats(layouts):
    """Compare direct nominal duel 1 with its standalone game on the same layout."""
    ffa, duels = defaultdict(list), defaultdict(list)
    for block in layouts:
        if not block["eligible"]:
            continue
        (ffa if block["format"] == "ffa4" else duels)[block["seed"]].append(block)
    grouped = defaultdict(list)
    for seed in ffa.keys() & duels.keys():
        for large in ffa[seed]:
            for duel in duels[seed]:
                for sec in large["phases"].keys() & duel["phases"].keys():
                    primary = large["phases"][sec]["direct_duel_share_a"].get("1")
                    standalone = duel["phases"][sec]["active_share_a"]
                    grouped[(large["passive_count"], duel["passive_count"], int(sec))].append((primary, standalone))
    return [
        {"ffa4_passive_count": ffa_count, "duel_passive_count": duel_count, "seconds": seconds, **agreement(pairs)}
        for (ffa_count, duel_count, seconds), pairs in sorted(grouped.items())
    ]


def compute_curves(layouts, games):
    """Keep opponents and budgets explicit, with deltas on matched layout seeds."""
    by_id = {game["id"]: game for game in games}
    cells = defaultdict(dict)
    for block in layouts:
        if not block["eligible"]:
            continue
        first = by_id[block["games"][0]]
        active = sorted((s for s in first["seats"] if s["role"] == "active"), key=lambda s: s["side"])
        pairing = tuple(seat["entrant"] for seat in active)
        budgets = tuple(seat["cores"] for seat in active)
        seconds = max(block["phases"], key=int)
        phase = block["phases"][seconds]
        observations = []
        for side, seat in zip(("A", "B"), active, strict=True):
            minutes = int(seconds) / 60
            cpu = avg(by_id[game_id]["active_compute"][seat["name"]]["process_cpu_seconds"]
                      for game_id in block["games"])
            points = phase["sides"][side]["opponent_points_per_min"]
            share_a = phase["active_share_a"]
            observations.append({
                "opponent_points_per_min": points,
                "opponent_point_share": (share_a if side == "A" else 1 - share_a) if share_a is not None else None,
                "cpu_seconds_per_scored_min": cpu / minutes if cpu is not None else None,
                "opponent_points_per_cpu_second": points * minutes / cpu if cpu else None,
            })
        cells[pairing, budgets][block["seed"]] = observations

    curves = []
    for (pairing, budgets), samples in sorted(cells.items()):
        baseline = cells.get((pairing, (2, 2)), {})
        paired_seeds = sorted(samples.keys() & baseline.keys())
        for index, (entrant, opponent) in enumerate((pairing, pairing[::-1])):
            changes = [
                samples[seed][index]["opponent_points_per_min"] - baseline[seed][index]["opponent_points_per_min"]
                for seed in paired_seeds
            ]
            readings = [row[index] for row in samples.values()]
            curves.append({
                "entrant": entrant, "opponent": opponent, "entrant_cores": budgets[index],
                "opponent_cores": budgets[1 - index], "layout_count": len(readings),
                "cpu_layout_count": sum(row["cpu_seconds_per_scored_min"] is not None for row in readings),
                **{key: avg(row[key] for row in readings) for key in readings[0]},
                "paired_layout_count_vs_2v2": len(changes),
                "opponent_points_per_min_delta_vs_2v2": avg(changes),
            })
    return curves


def make_report(manifest, root):
    if manifest["version"] != 1:
        raise ValueError("unsupported history manifest version")
    windows = manifest.get("scoring_windows", PHASE_SECONDS)
    games = [measure_game(root, spec, windows) for spec in manifest["games"]]
    layouts = list(blocks(games))
    report = {
        "games": games,
        "blocks": layouts,
        "availability": dict(Counter(game["state"] for game in games)),
        "summary": list(summarize_blocks(layouts, by_matchup=manifest.get("stage") in {"compute", "ladder"})),
        "by_matchup": list(summarize_blocks(layouts, by_matchup=True)),
        "passive_count_sensitivity": compare_passive_counts(layouts),
        "nominal_vs_standalone": compare_formats(layouts),
    }
    if manifest.get("stage") == "compute":
        report["compute_curves"] = compute_curves(layouts, games)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="directory containing the frozen manifest and game results")
    parser.add_argument("--require-complete", action="store_true", help="exit nonzero unless every mirrored block is valid")
    args = parser.parse_args()
    report = make_report(json.loads((args.out / "manifest.json").read_text()), args.out)
    print(json.dumps(report, indent=2))
    return int(args.require_complete and (not report["blocks"] or not all(b["eligible"] for b in report["blocks"])))


if __name__ == "__main__":
    raise SystemExit(main())
