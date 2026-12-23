#!/usr/bin/env bash
# Proves scripts/daemon_kill.sh can fail: with the fallback disabled through configuration
# (mode = daemon where the script means auto), both adapters must be reported.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 2
log=$(mktemp) || exit 2
trap 'rm -f "$log"' EXIT

if DK_AUTO_MODE=daemon bash scripts/daemon_kill.sh >"$log" 2>&1; then
  cat "$log"
  echo "FAIL: daemon_kill.sh passed with the fallback disabled"
  exit 1
fi
status=0
for line in 'FAIL php query_auto' 'FAIL go query_auto' 'PASS php query_daemon_only' 'PASS go query_daemon_only'; do
  grep -qx "$line" "$log" || { echo "FAIL: no line \"$line\""; status=1; }
done
grep -E '^(FAIL|cases )' "$log"
[ "$status" = 0 ] || { cat "$log"; exit 1; }
echo "OK: daemon_kill.sh reports the disabled fallback"
