#!/usr/bin/env bash
# Proves scripts/crash_recovery.sh can fail. An engine that loses a committed part (it deletes one
# listed part before answering a query) must be reported, and so must a prune that deletes data
# that was never compacted.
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
for line in '^FAIL compact_kill9$' '^FAIL final_state$' '^PASS daemon_unacknowledged_go$' '^cases 7/7, '; do
  grep -q "$line" "$work/log" || { echo "FAIL: no line matching \"$line\""; status=1; }
done
grep -E '^(PASS|FAIL|cases )' "$work/log"
[ "$status" = 0 ] || { cat "$work/log"; exit 1; }
echo "OK: crash_recovery.sh reports a lost part"

cat >"$work/engine" <<'WRAPPER'
#!/bin/sh
if [ "$1" = prune ]; then
  root=$(sed -n 's/^root = "\(.*\)"$/\1/p' "$3")
  # The raw files of the oldest day that has any, whatever has been compacted of them.
  oldest=$(find "${root:?}/events/raw" -name '*.ndjson' 2>/dev/null | sort | head -n 1)
  day=${oldest%/*}
  [ -n "$day" ] && rm -f "${day:?}"/*.ndjson
fi
exec "$REAL_ENGINE" "$@"
WRAPPER

if ENGINE_WRAPPER=$work/engine bash scripts/crash_recovery.sh >"$work/log" 2>&1; then
  cat "$work/log"
  echo "FAIL: crash_recovery.sh passed although prune was losing uncompacted events"
  exit 1
fi
for line in '^FAIL prune_kill9$' 'never-compacted events are gone' '^PASS compact_kill9 ' \
  '^cases 7/7, failures 1$'; do
  grep -q "$line" "$work/log" || { echo "FAIL: no line matching \"$line\""; status=1; }
done
grep -E '^(PASS|FAIL|cases )' "$work/log"
[ "$status" = 0 ] || { cat "$work/log"; exit 1; }
echo "OK: crash_recovery.sh reports a prune that loses data"
