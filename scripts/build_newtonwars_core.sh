#!/bin/sh
# Build the original C core from the given checkout, including local changes.
set -eu

source_dir=${1:-../NewtonWars}
output=${2:-target/newtonwars-core}
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT HUP INT TERM
mkdir -p "$(dirname -- "$output")"

"${CC:-cc}" -O2 -pthread -I "$source_dir" \
  -Dmain=nw_main -DstepSimulation=nw_step_simulation \
  -c "$source_dir/main.c" -o "$scratch/main.o"
"${CC:-cc}" -O2 -pthread -I "$source_dir" -Dbind=nw_bind \
  -c "$source_dir/network.c" -o "$scratch/network.o"
"${RUSTC:-rustc}" --edition 2024 --crate-type staticlib -O \
  "$root/legacy/snapshot_sink.rs" -o "$scratch/snapshot_sink.a"
case $(uname -s) in
  Darwin) set -- -framework CoreFoundation -framework Security -liconv ;;
  Linux) set -- -ldl -lrt -lutil ;;
  *) printf 'The original-core build supports macOS and Linux.\n' >&2; exit 1 ;;
esac
"${CC:-cc}" -O2 -pthread -I "$source_dir" "$scratch/main.o" "$scratch/network.o" \
  "$source_dir/config.c" "$source_dir/simulation.c" "$source_dir/vector.c" "$source_dir/color.c" \
  "$root/legacy/headless.c" "$scratch/snapshot_sink.a" "$@" -lm -o "$output"
