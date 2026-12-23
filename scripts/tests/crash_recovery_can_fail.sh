#!/usr/bin/env bash
# Proves scripts/crash_recovery.sh can fail: an engine that loses a committed part (it deletes one
# listed part before answering a query) must be reported.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 2
work=$(mktemp -d) || exit 2
trap 'rm -rf "$work"' EXIT

cat >"$work/engine" <<'WRAPPER'
#!/bin/sh
# $1 is the subcommand, $3 the configuration.
if [ "$1" = query ]; then
  root=$(sed -n 's/^root = "\(.*\)"$/\1/p' "$3")
  find "$root/events/parquet" -name '*.parquet' 2>/dev/null | head -n 1 | xargs -r rm -f
fi
exec "$REAL_ENGINE" "$@"
WRAPPER
chmod +x "$work/engine"

if ENGINE_WRAPPER=$work/engine bash scripts/crash_recovery.sh >"$work/log" 2>&1; then
  cat "$work/log"
  echo "FAIL: crash_recovery.sh passed although parts were being lost"
  exit 1
fi
status=0
for line in '^FAIL compact_kill9$' '^FAIL final_state$' '^PASS daemon_unacknowledged_go$' '^cases 6/6, '; do
  grep -q "$line" "$work/log" || { echo "FAIL: no line matching \"$line\""; status=1; }
done
grep -E '^(PASS|FAIL|cases )' "$work/log"
[ "$status" = 0 ] || { cat "$work/log"; exit 1; }
echo "OK: crash_recovery.sh reports a lost part"
