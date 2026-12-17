#!/usr/bin/env bash
# Prepares the tournament root on the tournament host (jolly, NixOS): server fork, opponent
# bots, Einsteinbot release binary and the bind shim. Idempotent. Run as
#   bash setup.sh [EINSTEINBOT_SRC]
# EINSTEINBOT_SRC: an Einsteinbot checkout already copied to the host (default
# $ROOT/einsteinbot-src, for example rsync'ed from the worktree; its git revision is passed as
# EINSTEINBOT_REV because the copy has no .git).
# The server fork branch is copied in by hand (it is not pushed): rsync the local
# NewtonWars-fork checkout (branch referee) to $ROOT/NewtonWars-fork.
set -euo pipefail
ROOT=${NW_TOURNAMENT_ROOT:-$HOME/nw-tournament}
HERE=$(cd "$(dirname "$0")" && pwd)
SRC=${1:-$ROOT/einsteinbot-src}
mkdir -p "$ROOT/bin" "$ROOT/bots/upstream" "$ROOT/runs"

# Server: GL/GLUT from nix; nw must run from its own directory (it reads font24.raw).
cd "$ROOT/NewtonWars-fork"
[ -f shell.nix ] || cat > shell.nix <<'NIX'
{ pkgs ? import <nixpkgs> {} }:
pkgs.mkShell { packages = with pkgs; [ gcc freeglut libGL libGLU ]; }
NIX
nix-shell --run "sh build-linux.sh"

gcc -shared -fPIC -O2 -o "$ROOT/bin/bindshim.so" "$HERE/bindshim.c" -ldl

cd "$SRC"
CARGO_TARGET_DIR="$ROOT/target" nice cargo build --release --bin einsteinbot
cp "$ROOT/target/release/einsteinbot" "$ROOT/bin/einsteinbot"
echo "${EINSTEINBOT_REV:-unknown}" > "$ROOT/bin/einsteinbot.rev"

cd "$ROOT/bots"
[ -d newton-bot ] || git clone -q https://github.com/Savo2610/newton-bot
[ -d appleBot ] || git clone -q https://github.com/LinuxlasGNUleaf/appleBot
cd appleBot
[ -d .venv ] || { uv venv -q -p 3.12 .venv && VIRTUAL_ENV=.venv uv pip install -q numpy numba scipy cursor spinners; }
sed 's/^PORT = 3490/PORT = int(__import__("os").environ["NW_PORT"])/' main.py > main_tournament.py

# Upstream example bot (nwbot_oop.py) with port and name from the command line (port name).
UP="$ROOT/NewtonWars-fork/bots"
sed 's/self.s.connect((ip, 3490))/self.s.connect((ip, int(sys.argv[1])))/; s/Network(self, "Stupobot OOP", ip)/Network(self, sys.argv[2], ip)/' \
  "$UP/nwbot_oop.py" > "$ROOT/bots/upstream/nwbot_oop.py"
grep -q 'sys.argv\[2\]' "$ROOT/bots/upstream/nwbot_oop.py"
echo "setup done in $ROOT"
