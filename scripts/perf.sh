#!/usr/bin/env bash
# Check 10 of docs/verification.md: the brief's performance targets, measured.
#
#   SC-003  10 M events, daily-revenue report       under 2 s   (on the line: see Exit below)
#   SC-004  5 GB nginx log, slowest endpoints       under 15 s  (NOT met: see Exit below)
#   SC-005  peak RSS of the engine, both queries    under 1 GB
#
# Everything runs in `docker --cpus=2 --memory=2g` (no swap) with the release build and, unless a
# row says otherwise, the shipped default limits. Exit 1: a target was missed. Exit 2: the
# measurement could not be made. The last line is the one verify.sh records.
#
#   scripts/perf.sh            the real measurement (needs an idle machine and about 15 GB free)
#   scripts/perf.sh --quick    about a minute on small data; NOT a measurement
#
# Environment: PERF_DATA (kept between runs; default target/perf-data), PERF_STAGES
# (events: compaction and SC-003; nginx: SC-004; extras: raw files, daemon, funnel, threshold,
# retention; default all), PERF_COLD_RUNS, PERF_WARM_RUNS, PERF_TARGET_EVENTS_S, PERF_TARGET_NGINX_S,
# PERF_TARGET_RSS_MB (the targets; scripts/tests/perf_can_fail.sh lowers them),
# PERF_CEILING_EVENTS_S, PERF_CEILING_NGINX_S, PERF_IMAGE. SC-004 is judged with timeout_ms raised. A
# missed SC-003 or SC-004 prints TARGET MISSED and passes only under a regression ceiling (defined in
# scripts/perf.py, overridden by the PERF_CEILING_ variables).
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd) || exit 2
cd "$ROOT" || exit 2

for tool in cargo docker python3; do
  command -v "$tool" >/dev/null 2>&1 || { echo "perf: $tool is not available" >&2; exit 2; }
done
cargo build --release -q -p astrolab-engine || exit 2
cargo build --release -q -p laravel-astrolab-core --example generate || exit 2
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
exec python3 -I scripts/perf.py host \
  --engine "$TARGET/release/astrolab" --generate "$TARGET/release/examples/generate" \
  --data "${PERF_DATA:-$TARGET/perf-data}" "$@"
