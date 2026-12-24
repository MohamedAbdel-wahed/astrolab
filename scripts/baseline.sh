#!/usr/bin/env bash
# SC-006: the pure-PHP/MySQL baseline for daily revenue, on the events the engine's benchmark uses,
# checked against the engine's own answer to the last minor unit. See docs/benchmarks-baseline.md.
#
#   scripts/baseline.sh           the measurement (idle machine, Docker, sudo, about 10 GB free)
#   scripts/baseline.sh --quick   small data; proves the script, NOT a measurement
#
# Exit 1: the answers differ. Exit 2: the measurement could not be made.
# Environment: BASELINE_DATA (kept between runs; default target/baseline-data).
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd) || exit 2
cd "$ROOT" || exit 2
for tool in cargo docker python3 sudo; do
  command -v "$tool" >/dev/null 2>&1 || { echo "baseline: $tool is not available" >&2; exit 2; }
done
cargo build --release -q -p astrolab-engine || exit 2
cargo build --release -q -p laravel-astrolab-core --example generate || exit 2
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
exec python3 -I scripts/baseline/run.py \
  --engine "$TARGET/release/astrolab" --generate "$TARGET/release/examples/generate" \
  --data "${BASELINE_DATA:-$TARGET/baseline-data}" "$@"
