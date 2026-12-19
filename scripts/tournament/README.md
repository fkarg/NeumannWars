# Seeded local tournaments

Run these commands from the NeumannWars root. Use two to twelve trusted local
bot programs. The runner needs Python 3.9 or newer. It executes each argv
directly and saves the roster with the results, so keep credentials out of it.

```sh
cargo build --release --locked --bin tournament
python3 scripts/tournament/run.py roster.json runs/pilot --seed 9203 --rounds 4 --seconds 60
uv run --no-project --with numpy --with scipy --with choix python scripts/tournament/score.py runs/pilot --reference Ada
```

For a smoke test with Einsteinbot, build its release binary in the sibling
checkout. Save this as `roster.json`. Replace either command to compare
different builds or bots. Each bot must open one TCP connection and enter
bot mode. Use a foreground program that exits when the server disconnects.

```json
[
  {"name":"Ada","cwd":"../Einsteinbot","argv":["./target/release/einsteinbot","--host","127.0.0.1","--port","{port}","--name","{name}","--no-tui","--db-path","{out}/{name}.sqlite3"]},
  {"name":"Max","cwd":"../Einsteinbot","argv":["./target/release/einsteinbot","--host","127.0.0.1","--port","{port}","--name","{name}","--no-tui","--db-path","{out}/{name}.sqlite3"]}
]
```

The optional working directory is relative to the invocation directory.
It defaults to the match directory. The runner expands `{out}` to its absolute
path. Use distinct names up to 15 characters. Each new run needs a fresh
output directory.

## Match rules

Each block starts a fresh server on an ephemeral loopback port and one process
per entrant. The seed increases by one per round. It determines the shuffled
seat order in the runner and the random stream for layout, spawns and debris
in the server. Keep the same server build and roster order when repeating a
layout. Network timing and changed commands can still change play.

The tournament uses the arena's normal physics, 60 Hz simulation, scoring,
energy and per-connection byte budget. It withholds planet frames and waits
for every bot to negotiate before releasing the roster. There is no viewer
or end card. The server rejects a missing connection after 30 seconds and
allows 30 seconds for negotiation after the last connection. A disconnect
during play fails the match. The runner stops on failure, leaving logs and
preserving earlier completed blocks. Only completed blocks have `block.json`.
This harness assumes trusted programs on the same host. It provides no
isolation against a bot inspecting the seed or other processes.

## Results

Each `main-bNNNN` directory records the ordered roster, initial positions, final referee planet layout,
seed, elapsed time, tick count, final scores and every hit with its zero-based
step and points. Slot numbers identify entrants even if their wire names
differ. The result also contains a `summary` with the arena's per-session
statistics in slot order. It is null if nobody fired. Use the ordered roster
for entrant identity, since the summary uses unverified in-game names.
The scorer checks the hit ledger against final points, deaths and summary
combat counts. `rounds.csv` includes deliberate shots and hits for the whole
round and each quarter, energy, distance, shot outcomes and timing. Fields
unavailable in older results and rounds without a summary are blank.
Native rates use simulated playing minutes. The report directory
`score-main` contains per-round rows, a hit CSV and a Markdown report with
rates, Plackett–Luce rankings, paired point differences and a kill matrix.
Add `--with matplotlib` to the uv invocation for plots. On small samples,
tied scores and the random tie break can dominate the rankings.

The scorer also reads earlier Einsteinbot league directories with
`block.json` and C referee logs. Use a separate invocation for those games
and specify the original reference entry. Their rates use wall time.
The scorer rejects duplicate native seeds in a pooled report. To repeat a
layout with a new lineup, score the two runs separately.

```sh
python3 -B -m unittest discover -s scripts/tournament
cargo test --locked
```

## Parallel runs and paired comparisons

Add `--jobs 2` to run two matches concurrently. Each uses its own loopback
port and working directory. No display, viewer, virtual framebuffer or
interactive terminal is required. Choose headless commands for the bots too.

For pinned Linux runs with two bots, use `--cpu-lanes '0,1,2;3,4,5'`
in place of `--jobs`. Each list runs one game at a time. The server uses
the last CPU and seats split the preceding CPUs equally in order. Pick
distinct physical cores from the supervisor's affinity mask. Pinning needs
`taskset` and Linux CPU topology data.

Create `runs/pilot/PAUSED` to drain active games and stop scheduling.
Wait for the runner to exit. Repeat the original command with `--resume`
to clear the marker and finish the run. Only run one supervisor per output
directory. The runner checks the roster, working directory, server path,
schedule and CPU allocation against `plan.json`. Keep the executables
unchanged yourself. It preserves incomplete attempts under `interrupted-*`
and skips completed matches.

For a paired experiment, change the executable or arguments while keeping
entrant names and order fixed. Run the same schedule in a fresh directory.

```sh
python3 scripts/tournament/compare.py runs/pilot runs/candidate
```

The JSON shows candidate minus baseline for each entrant in kills and points
per simulated minute. Wins count positive differences, ties count zeroes and
losses count negative differences. The comparison checks the scores and
requires matching seed sets, seats, durations, planet layouts and spawns.
Keep CPU budgets and server builds consistent across runs.

## Historical tools

The [legacy folder](legacy/README.md) contains the original C referee
campaigns and their analysis tools. Only those historical matches need the
C server and its display infrastructure.
