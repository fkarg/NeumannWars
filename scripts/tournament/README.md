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
differ. The scorer checks the hit ledger against final points and deaths.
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
