#!/usr/bin/env python3
"""Freeze the seeded format and duration pilot before any games are played."""

import argparse
import json
from pathlib import Path


ACTIVE_PAIRS = (
    (("current", "savo"), ("anchor", "gravitoast")),
    (("current", "gravitoast"), ("anchor", "savo")),
    (("anchor", "savo"), ("current", "gravitoast")),
    (("anchor", "gravitoast"), ("current", "savo")),
)
ACTIVE_NAMES = {
    "current": "EinsteinNow",
    "anchor": "EinsteinOld",
    "savo": "Savo",
    "gravitoast": "Gravitoast",
}
COMPUTE_PAIRINGS = (("current", "anchor"), ("current", "gravitoast"),
                    ("anchor", "savo"), ("savo", "gravitoast"))
COMPUTE_BUDGETS = ((2, 2), (1, 1), (4, 4), (1, 2), (4, 2), (2, 1), (2, 4))


def match_games(seed, pairs, passives, roundtime, rate, *, budgets=None):
    format_ = "ffa4" if len(pairs) == 2 else "duel"
    matchup = ",".join(f"{a}-{b}" for a, b in pairs)
    if budgets is not None:
        matchup += f"-cpu{budgets[0]}v{budgets[1]}"
    active = [
        dict(name=ACTIVE_NAMES.get(entrant, entrant), entrant=entrant, role="active",
             side=side, duel=duel)
        for duel, pairing in enumerate(pairs, 1)
        for side, entrant in zip(("A", "B"), pairing)
    ]
    if budgets is not None:
        for seat, cores in zip(active, budgets, strict=True):
            seat["cores"] = cores
    idle = [dict(name=f"Idle{i}", entrant="passive", role="passive", side=None, duel=None)
            for i in range(1, passives + 1)]
    for orientation in (0, 1):
        yield dict(
            id=f"s{seed}-{format_}-p{passives}-{matchup.replace(',', '.')}-m{orientation}",
            seed=seed, format=format_, passive_count=passives, orientation=orientation,
            matchup=matchup, seats=[active[i ^ orientation] for i in range(len(active))] + idle,
            settings=dict(rate=str(rate), limit="200.01", planets="24", players="8",
                          roundtime=str(roundtime), boardtime="7", startpause="12",
                          extrapoints="best", sendplanets="0"),
        )


def campaign_schedule(stage, seed_base, layouts, roundtime, rate, candidates):
    """Keep arm order balanced and mirror within a fixed planet/spawn layout."""
    for index in range(layouts):
        seed = seed_base + index
        if stage == "compute":
            # Reverse and rotate so the same budget does not always run at the same time.
            budgets = COMPUTE_BUDGETS if index % 2 == 0 else COMPUTE_BUDGETS[::-1]
            for pairing_index, pair in enumerate(COMPUTE_PAIRINGS):
                offset = (index + pairing_index) % len(budgets)
                for budget in budgets[offset:] + budgets[:offset]:
                    yield from match_games(seed, (pair,), 2, roundtime, rate, budgets=budget)
        else:
            order = candidates[index % len(candidates):] + candidates[:index % len(candidates)]
            external = ("savo", "gravitoast") if index % 2 == 0 else ("gravitoast", "savo")
            for candidate in order:
                pairs = ((candidate, external[0]), ("anchor", external[1]))
                if index % 4 >= 2:
                    pairs = pairs[::-1]
                yield from match_games(seed, pairs, 4, roundtime, rate)


def fixture_schedule(seed_base, layouts, roundtime, rate, *, smoke=False):
    """Use one matched planet/spawn draw for every condition of each block."""
    games = []
    for index in range(layouts):
        seed = seed_base + index
        roster = ACTIVE_PAIRS[index % len(ACTIVE_PAIRS)]
        if smoke:
            conditions = [("ffa4", 4), ("duel", 2)]
        else:
            conditions = [("ffa4", count) for count in (2, 3, 4)]
            conditions.append(("duel", 2))
            if index < len(ACTIVE_PAIRS):
                conditions.append(("duel", 0))
            # Change condition order by layout so time of day is less confounded.
            shift = index % len(conditions)
            conditions = conditions[shift:] + conditions[:shift]

        for condition, (format_, passive_count) in enumerate(conditions):
            pairs = roster if format_ == "ffa4" else roster[:1]
            active = [
                dict(name=ACTIVE_NAMES[entrant], entrant=entrant, role="active",
                     side=side, duel=duel)
                for duel, pairing in enumerate(pairs, 1)
                for side, entrant in zip(("A", "B"), pairing)
            ]
            passives = [
                dict(name=f"Idle{number}", entrant="passive", role="passive",
                     side=None, duel=None)
                for number in range(1, passive_count + 1)
            ]
            mirror = [active[index ^ 1] for index in range(len(active))]
            first_orientation = (index + condition) % 2
            for orientation in (first_orientation, 1 - first_orientation):
                games.append(dict(
                    id=f"s{seed}-{format_}-p{passive_count}-m{orientation}",
                    seed=seed, format=format_, passive_count=passive_count,
                    orientation=orientation,
                    matchup=",".join(f"{a}-{b}" for a, b in pairs),
                    seats=(active if orientation == 0 else mirror) + passives,
                    settings=dict(
                        rate=str(rate), limit="200.01", planets="24",
                        players="8", roundtime=str(roundtime), boardtime="7",
                        startpause="12", extrapoints="best", sendplanets="0",
                    ),
                ))
    return games


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--entrants", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--seed-base", required=True, type=int)
    parser.add_argument("--layouts", type=int)
    parser.add_argument("--roundtime", type=int)
    parser.add_argument("--rate", type=float, default=3)
    stage_group = parser.add_mutually_exclusive_group()
    stage_group.add_argument("--smoke", action="store_true")
    stage_group.add_argument("--campaign", choices=("ladder", "compute"))
    args = parser.parse_args()
    layouts = args.layouts if args.layouts is not None else (1 if args.smoke else 12)
    roundtime = args.roundtime if args.roundtime is not None else (75 if args.smoke else 300)
    if not 1 <= layouts or not 1 <= args.seed_base <= 2**32 - layouts:
        parser.error("layout count and server seed range must be positive")
    if not 1 <= roundtime or not 0.1 <= args.rate <= 10:
        parser.error("provide a positive round length and regeneration rate 0.1–10")
    entrants = json.loads(args.entrants.read_text())
    required = {*ACTIVE_NAMES, "passive"}
    if not required <= entrants.keys() or (args.campaign != "ladder" and set(entrants) != required):
        parser.error("entrants must specify current, anchor, savo, gravitoast and passive")

    if args.campaign:
        candidates = [name for name in entrants if name not in required or name == "current"]
        games = list(campaign_schedule(args.campaign, args.seed_base, layouts, roundtime, args.rate, candidates))
    else:
        games = fixture_schedule(args.seed_base, layouts, roundtime, args.rate, smoke=args.smoke)
    manifest = dict(version=1, stage=args.campaign or ("smoke" if args.smoke else "format-pilot"),
                    scoring_windows=[second for second in (60, 120, 180, 300) if second < roundtime]
                    + [roundtime], entrants=entrants, games=games)
    with args.out.open("x") as output:
        json.dump(manifest, output, indent=2)
        output.write("\n")
    print(f"{len(games)} matches across {layouts} layout seeds")


if __name__ == "__main__":
    main()
