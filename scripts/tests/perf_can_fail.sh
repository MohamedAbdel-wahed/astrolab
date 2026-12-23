#!/usr/bin/env bash
# Proves scripts/perf.sh can fail: with impossible targets for the events query and for memory it
# must exit 1 and report exactly those two as missed, while the untouched nginx target is met.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 2
log=$(mktemp) || exit 2
trap 'rm -f "$log"' EXIT

PERF_TARGET_EVENTS_S=0.000001 PERF_TARGET_RSS_MB=1 PERF_TARGET_NGINX_S=600 \
  bash scripts/perf.sh --quick >"$log" 2>&1
code=$?
if [ "$code" != 1 ]; then
  cat "$log"
  echo "FAIL: perf.sh exited $code with impossible targets, not 1"
  exit 1
fi
status=0
for pattern in '^| SC-003 | .* | MISS |$' '^| SC-004 | .* | met |$' '^| SC-005 | .* | MISS |$' \
  '^QUICK (not a measurement): SC-003 MISS'; do
  grep -q -- "$pattern" "$log" || { echo "FAIL: no line matching \"$pattern\""; status=1; }
done
[ "$status" = 0 ] || { cat "$log"; exit 1; }
tail -1 "$log"
echo "OK: perf.sh reports the missed targets"
