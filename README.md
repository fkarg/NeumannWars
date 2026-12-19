# VonNeumannWars

A headless Rust arena for NewtonWars bots, with a separate read-only browser viewer. Each round generates 24 planets. Players spawn in a common gravitational potential range, at least 208 units apart. By default, the server withholds the planet layout during play from both bots and live viewers.

## Run locally

```sh
cargo run --release --locked
```

Connect bots to `127.0.0.1:3490` and open <http://127.0.0.1:8080/> to watch. The default live view shows player positions and completed trajectories.

| Mode | Bot protocol | Live viewer |
| --- | --- | --- |
| Default | Roster without planets | Bot view only |
| `--reveal-on-end-card` | Send the finished map when the end card starts, including to bots negotiating during it. No reveal if the end card is skipped. | Bot view only |
| `--send-planets` | Training with planets on negotiation and rollover | Full view with planets and active shots, plus bot view |

Choose at most one map flag. Add `--bot-view-only` to training to disable the full live endpoint. Completed replays always include the map.

The default round lasts 300 seconds and the end card lasts 10 seconds. Bots can launch shots and spend energy during the end card. Flight pauses and the next round clears outstanding shots. For a short arena with the longer end card, run:

```sh
cargo run --release --locked -- --round-seconds 60 --end-card-seconds 20
```

Set `--bots` and `--web` to the addresses the host should listen on. Both default to loopback. Run with `--help` for the available settings.

## History and replays

**Last round** opens the most recent saved game. **History** lists completed games with at least one deliberate launch during play, even a zero-speed shot. Empty rounds, pending aims and end-card launches alone leave no entry. Expand a game for scores or open its replay to change speed, seek and share a link such as `/?game=42&tick=1800`. A linked tick opens paused. The amber replay view always includes the full map, even with `--bot-view-only`. Return to **Live** for the current round.

**Records** links each high score to its exact replay tick. Records cover games with a retained replay. All-time totals also include expired games, grouped by display name, format, live map visibility and configured round length. Earlier summaries use visible-map arena rules and elapsed duration. Names are unverified. A session uses its name at first launch or death, or its last playing name if neither occurred. Reconnecting starts another session. Anonymous and blank names appear in game results only.

- Accuracy divides deliberate opponent hits by deliberate launches. Debris kills contribute to kills and points. Self-hits count as deaths.
- Rates use connected playing time. Global ratios use pooled counts. A dash means the denominator was zero. Opponents, time played and player counts affect comparisons.
- Distance sums deliberate shots' travel over physics substeps. Hit rewards track energy received from opponents. Replaced, disconnected and still-flying shots count toward shots fired.

Select a player in a game or the records table for details. Each deliberate shot belongs to the quarter in which it launched, even if it landed later. Quarters follow scheduled time, including in games cut short by disconnects. Check the shot counts before comparing percentages. In-flight and replaced shots have only travelled part of their potential distance.

Per-game details include accuracy by speed and distance, shot outcomes, energy lost at the cap, opponent sessions, time to first kill, best streak and fastest revenge against the last killer before another death. Mean and median lifetimes include only lives ending in death. Posthumous kills count deliberate shots that outlive the shooter. The Pacifist record measures peak end-of-tick energy in a session with no deliberate launches.

### Storage and HTTP

The interactive server opens `neumannwars.sqlite3` in its working directory. Use `--history PATH` to choose another file or `--history :memory:` for a temporary archive. The worker compresses each completed game with zstd before one SQLite transaction. The arena keeps pending events in memory. A crash can lose a pending game. A full worker queue or write failure logs an error and drops that game.

The oldest replay data expires first once compressed blobs would exceed 1.5 GB. This leaves roughly 500 MB of a 2 GB target for summaries, indexes and SQLite overhead. Summaries remain indefinitely, so monitor actual disk use. An individual replay larger than the budget keeps only its summary.

Recordings store the map, roster changes and launches in order, including origin, angle, speed, slot, substep counts and outcome. Debris can inherit acceleration from before the game. The first use of a slot preserves that value when needed. The server reconstructs paths with the same Rust physics and checks the motion checksum before serving them. Keep the same architecture and physics version for playback. The archive stores neither velocity vectors nor sampled flight paths.

| GET | Result |
| --- | --- |
| `/api/games` | Up to 50 newest summaries. Pass `?before=ID` for older entries. |
| `/api/records` | Best named sessions with game IDs and ticks |
| `/api/totals` | Cumulative counts by display name and round length |
| `/api/games/{id}/replay` | Gzip-compressed JSON with reconstructed paths, launch parameters, distance and outcomes |
| `/watch/replay/latest` | Same JSON for the newest available replay. This replaces the previous newline-delimited frames. |

A missing or expired replay returns 404. One game can render at a time to bound memory use. A concurrent request gets 503 and can retry.

## Bot connections and game rules

The server supports the legacy v8 and v9 handshakes and gameplay messages. Each connection, including loopback, has a separate 512-byte input budget that refills by one byte every three network ticks. Exceeding it disconnects only that bot. The server reads up to 128 bytes per bot each tick.

Probes start at 20 energy and refill 2 per second up to 200.01, including during the end card. Hitting another probe grants half its energy before it respawns. A hit normally earns one point. Whenever the remaining tick count is divisible by 64, the server marks the highest scorers with the fewest deaths. Hitting a marked player earns an extra point. Players with zero points and zero deaths are never marked. Hitting yourself counts as a death without awarding points.

Each probe rotates through 16 shot slots. Reusing an occupied slot replaces the shot still in flight. After a hit the victim respawns with 20 energy and releases ten debris flights from the old position. These use the same shot slots and can score.

Shots can travel up to 500 units beyond the visible board. Traces hold up to 2,000 points. Shots use 25 integration steps per tick and record one point at the end of each tick or at the first integration sample inside a target.

The first TCP player starts the 60 Hz clock. When the last player leaves, the server saves any played portion of the round, prepares a fresh map and suspends the simulation at tick zero. An open spectator stream alone keeps the latest frame and does not advance play. Separate workers encode live snapshots and archive completed games. A short stall can trigger up to five ticks of catch-up. A longer backlog is discarded.

## Run a tournament

The [local tournament runner](scripts/tournament/README.md) starts a separate
seeded server for each round, launches a roster of bots and checks the final
scores against individual hits. Tournament games withhold planet data and
start when all bots have negotiated. The referee includes the same player statistics in played match results.

### Roadmap

The interactive archive currently covers one arena. The tournament runner retains its own results.

1. Add session and admin controls for concurrent practice, duels and tournaments. Return a bot connection address and viewer link per session. Configure dummy count and strength. Keep map disclosure for training and experiments, with optional post-game disclosure.
2. Connect tournament results to replay IDs. Reserve space for protected tournament games, records and selected outliers before enabling pinning.
3. Benchmark bots against versioned reference opponents on shared seeds. Separate rankings by rules and map visibility, preserve ties and show rating uncertainty.
4. Offer optional verified identities alongside anonymous play. Explore alternative bot transports and experimental maps with independent planet count, mass, radius or teleport events.

## Host an arena

Build from this checkout on the host. The image runs the headless server as an unprivileged user.

```sh
docker build -t neumannwars .
docker run -d --name neumannwars --restart unless-stopped --read-only \
  -v neumannwars-history:/data \
  -p 3490:3490/tcp -p 127.0.0.1:8080:8080/tcp neumannwars
```

Bots connect directly to TCP port 3490 on the host. For public browser viewing, route an HTTPS hostname at its root to HTTP on `127.0.0.1:8080`. Keep response buffering off for the server-sent event streams under `/watch/`. The bot port and browser hostname serve separate protocols.

Append server flags after the image name. For example, append `--reveal-on-end-card --end-card-seconds 20` to show bots the finished map during a longer end card. The named volume persists history across container replacements.

### Kubernetes deployment and scale-to-zero

**Before publishing the SQLite image**, mount a persistent volume at `/data` for the production pod and a disposable `emptyDir` there for the image preflight pod. Both mounts must be writable by UID/GID 65532 with the root filesystem read-only. Keep one writer per database.

Use `/healthz` for HTTP liveness and `/readyz` for admission readiness. On SIGTERM or SIGINT the server returns 503 for readiness, closes the bot listener, finishes the current playing phase and waits for queued history writes. Allow the configured play duration plus write time for termination. A forced kill can still lose an unfinished game.

`GET /metrics` exposes Prometheus text on the viewer port. Restrict its public ingress if required.

| Metric | Meaning |
| --- | --- |
| `neumannwars_connected_players` | Open player slots, including TCP clients negotiating bot mode |
| `neumannwars_active_matches` | 1 during play with connected players, 0 during idle or the end card |
| `neumannwars_pending_replays` | Queued and in-progress archive writes |
| `neumannwars_replay_failures_total` | Dropped or failed archive writes since startup |
| `neumannwars_busy` | 1 while any player is connected or a replay write is outstanding |

Keep a replica available while bots connect directly. Use `neumannwars_busy` as a scale-down guard alongside an independent wake signal from an always-on TCP gateway or lobby. At zero replicas the application cannot publish metrics or accept a connection. HTTP interception alone cannot wake the bot listener.

## Verify

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The Rust motion tests compare position, velocity and acceleration bits against
values recorded from NewtonWars revision `da43e8ffbd9aa1f4a50be76d1358479cc370ead3`
on Linux ARM64 with GCC 14.3.0 and `-ffp-contract=off`. The arena test checks
the published trace after rounding to the bot protocol's coordinates. The
fixtures live in `src/trajectory.rs` and `src/arena.rs` and require no NewtonWars
checkout. Other tests cover layout constraints, impact coordinates, debris,
bonus scoring, round transitions and TCP message order.

The Rust server uses its own random generator. Layouts and debris angles differ
between runs. Debris inherits the last acceleration of a reused slot. Rust uses
zero for a fresh slot where C leaves the value uninitialized. If a crowded map
has no valid spawn after random sampling and a grid search, Rust preserves
clearance and picks the closest sampled potential. The server supports multiple
bots behind one IP and omits local C administration commands.

## Compare the legacy bot protocol

Start an empty NewtonWars instance on localhost port 3490. Use `-roundtime 4 -sendplanets 1` for a short reference round with planet broadcasts. Start VonNeumannWars on a different port, then run the probe from another terminal.

```sh
cargo run --release --locked -- --bots 127.0.0.1:3491 --round-seconds 4 --send-planets
```

```sh
python3 scripts/compare_bot_protocol.py --reference 3490 --candidate 3491
```

The probe checks v8 and v9 handshakes, planet data, player positions, an energy poll followed by a launch, completed trace delivery to both bots, round rollover, disconnects, and commands spanning two reads. It checks each server independently. The launch direction and trace measurements depend on each arena's geometry.
