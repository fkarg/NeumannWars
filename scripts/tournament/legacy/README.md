# Historical NewtonWars C referee campaigns

These scripts reproduce the Einsteinbot league and history experiments.
Use [the native runner](../README.md) for new headless NeumannWars matches.
The C referee has different settings and timing, requires Xvfb on Linux
and uses the source-address shim in `bindshim.c`. Its builds and bot
commands depend on the revisions used for those campaigns.

Copy the entire tournament directory when staging these tools. The league
runner uses `setup.sh` and `run.py`. The shared scorer one directory up
reads the original block directories via `referee.py`. From NeumannWars,
score the historical main league with

```sh
uv run --no-project --with numpy --with scipy --with choix python scripts/tournament/score.py OUT --reference E-full
```

Use `history_plan.py` to generate fixtures, `history_run.py` with
`lanes.py` to supervise pinned matches and `history_score.py` to report
results. The energy sweep, pressure checks and reconstruction scripts use
Einsteinbot captures. The sibling Einsteinbot checkout documents the original
settings, deployment commands and results in `docs/tournament.md`.

Run the historical tests separately from the native suite.

```sh
uv run --no-project --with numpy python -B -m unittest discover -s scripts/tournament/legacy
```
