#!/usr/bin/env bash
# Proves scripts/perf.sh can fail: with impossible targets for the events query and for memory it
# must exit 1 and report exactly those two as missed, while the untouched nginx target is met.
# Then, with an impossible nginx target, that its regression ceiling passes and fails as it should.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 2
log=$(mktemp) || exit 2
trap 'rm -f "$log"' EXIT

PERF_TARGET_EVENTS_S=0.000001 PERF_CEILING_EVENTS_S=0.000001 PERF_TARGET_RSS_MB=1 PERF_TARGET_NGINX_S=600 \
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

# A missed SC-004 is never printed as met: under its ceiling it passes as TARGET MISSED, over the
# ceiling it fails.
for case in "600 0 TARGET MISSED" "0.000001 1 MISS"; do
  read -r ceiling expected word <<<"$case"
  PERF_STAGES=nginx PERF_TARGET_NGINX_S=0.000001 PERF_CEILING_NGINX_S=$ceiling \
    bash scripts/perf.sh --quick >"$log" 2>&1
  code=$?
  if [ "$code" != "$expected" ] || ! grep -q -- "^| SC-004 | .* | $word |$" "$log" ||
    grep -q -- 'SC-004 met\|^| SC-004 | .* | met |$' "$log"; then
    cat "$log"
    echo "FAIL: ceiling $ceiling: exit $code, expected $expected with SC-004 $word"
    exit 1
  fi
  tail -1 "$log"
done
echo "OK: perf.sh reports the missed targets"
