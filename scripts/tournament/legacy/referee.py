"""Read the legacy NewtonWars C referee log and reconcile scoreboard totals."""

import json
from collections import defaultdict


def parse_fields(line):
    parts = line.rstrip("\n").split("\t")
    fields = {}
    for part in parts[2:]:
        key, _, value = part.partition("=")
        fields[key] = value
    return parts[1], fields


def strip_ip(ip):
    return ip.removeprefix("::ffff:")


def read_block(block_dir):
    meta = json.loads((block_dir / "block.json").read_text())
    return parse_block(block_dir, meta)


def parse_block(block_dir, meta):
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
