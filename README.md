# NeumannWars

A headless Rust arena for NewtonWars bots, with a separate read-only browser viewer. Each round generates 24 planets. Players spawn in a common gravitational potential range, at least 208 units apart. The server sends bots the planet layout on connection and at round changes.

## Run locally

```sh
cargo run --release --locked
```

Connect bots to `127.0.0.1:3490` and open <http://127.0.0.1:8080/> to watch. The full view shows the wells and active shots. Bot view shows player positions and completed trajectories. Full live viewing is an honor system. Keep the projector view away from bots that are playing.

The default round lasts 300 seconds and the end card lasts 10 seconds. Bots can launch shots and spend energy during the end card. Flight pauses and the next round clears outstanding shots. For a short arena with the longer end card, run:

```sh
cargo run --release --locked -- --round-seconds 60 --end-card-seconds 20
```

Use `--bot-view-only` to disable the full live endpoint. The **Last round** button plays a full recording as soon as the round ends. The server keeps the latest recording in memory. Set `--bots` and `--web` to the addresses the host should listen on. Both default to loopback. Run with `--help` for the available settings.

## Bot connections and game rules

The server supports the legacy v8 and v9 handshakes and gameplay messages. Each connection, including loopback, has a separate 512-byte input budget that refills by one byte every three network ticks. Exceeding it disconnects only that bot. The server reads up to 128 bytes per bot each tick.

Probes start at 20 energy and refill 2 per second up to 200.01, including during the end card. Hitting another probe grants half its energy before it respawns. A hit normally earns one point. Whenever the remaining tick count is divisible by 64, the server marks the highest scorers with the fewest deaths. Hitting a marked player earns an extra point. Players with zero points and zero deaths are never marked. Hitting yourself counts as a death without awarding points.

Each probe rotates through 16 shot slots. Reusing an occupied slot replaces the shot still in flight. After a hit the victim respawns with 20 energy and releases ten debris flights from the old position. These use the same shot slots and can score.

Shots can travel up to 500 units beyond the visible board. Traces hold up to 2,000 points. Shots use 25 integration steps per tick and record one point at the end of each tick or at the first integration sample inside a target.

The simulation owns the 60 Hz round clock. A separate worker encodes snapshots for the browser streams and replay recorder. A short stall can trigger up to five ticks of catch-up. A longer backlog is discarded.

## Host an arena

Build from this checkout on the host. The image runs the headless server as an unprivileged user.

```sh
docker build -t neumannwars .
docker run -d --name neumannwars --restart unless-stopped --read-only \
  -p 3490:3490/tcp -p 127.0.0.1:8080:8080/tcp neumannwars
```

Bots connect directly to TCP port 3490 on the host. For public browser viewing, route an HTTPS hostname at its root to HTTP on `127.0.0.1:8080`. Keep response buffering off for the server-sent event streams under `/watch/`. The bot port and browser hostname serve separate protocols.

Append server flags after the image name. For example, append `--bot-view-only --end-card-seconds 20` to restrict the live view and use a longer end card. The latest replay is in memory and expires when the server restarts.

## Verify

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The Rust motion tests compare position, velocity, and acceleration bits for a
fixed scene with the original NewtonWars integrator. The arena test also checks
the published trace after rounding to the bot protocol's coordinates. The
[fixture generator](scripts/newtonwars_motion_reference.c) pins the C revision
and uses GCC on Linux ARM64 with floating-point contraction disabled. The Rust
tests run from the recorded values. Other tests cover layout constraints, impact coordinates, debris, bonus scoring,
round transitions and TCP message order.

The Rust server uses its own random generator. Layouts and debris angles differ
between runs. Debris inherits the last acceleration of a reused slot. Rust uses
zero for a fresh slot where C leaves the value uninitialized. If a crowded map
has no valid spawn after random sampling and a grid search, Rust preserves
clearance and picks the closest sampled potential. The server supports multiple
bots behind one IP and omits local C administration commands.

## Compare the legacy bot protocol

Start an empty NewtonWars instance on localhost port 3490. Use `-roundtime 4 -sendplanets 1` for a short reference round with planet broadcasts. Start NeumannWars on a different port, then run the probe from another terminal.

```sh
cargo run --release --locked -- --bots 127.0.0.1:3491 --round-seconds 4
```

```sh
python3 scripts/compare_bot_protocol.py --reference 3490 --candidate 3491
```

The probe checks v8 and v9 handshakes, planet data, player positions, an energy poll followed by a launch, completed trace delivery to both bots, round rollover, disconnects, and commands spanning two reads. It checks each server independently. The launch direction and trace measurements depend on each arena's geometry.

## Run with the original NewtonWars core

On macOS or Linux, build against the current files in a local NewtonWars
checkout. This picks up uncommitted changes. The build leaves that checkout
untouched and uses the upstream MIT license in `legacy/LICENSE`.

```sh
scripts/build_newtonwars_core.sh ../NewtonWars target/newtonwars-core
cargo run --release --locked -- --newtonwars-core target/newtonwars-core
```

Rust binds the bot socket and serves the browser and replays. The original C
process handles bot connections, physics, and game rules. Bounded snapshots
cross a private pipe to the viewer. For this backend, the C source controls the
end-card duration. The local compatibility checkout uses seven seconds.
The default Docker build still starts the standalone Rust arena. To build
a container with the original core, pass the sibling checkout as a named
build context.

```sh
docker build -f legacy/Dockerfile --build-context newtonwars=../NewtonWars \
  -t neumannwars:original-core .
```

To check the C backend and Rust viewer together, run this from NeumannWars.

```sh
python3 scripts/check_newtonwars_core.py target/release/neumannwars target/newtonwars-core
```
