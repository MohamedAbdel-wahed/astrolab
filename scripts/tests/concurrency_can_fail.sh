#!/usr/bin/env bash
# Proves scripts/concurrency.sh can fail: an engine that stores every CLI batch twice must be
# reported.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 2
work=$(mktemp -d) || exit 2
trap 'rm -rf "$work"' EXIT

cat >"$work/engine" <<'WRAPPER'
#!/bin/sh
[ "$1" = ingest ] || exec "$REAL_ENGINE" "$@"
batch=$(mktemp) || exit 2
cat >"$batch"
"$REAL_ENGINE" "$@" <"$batch" >/dev/null
"$REAL_ENGINE" "$@" <"$batch"
status=$?
rm -f "$batch"
exit "$status"
WRAPPER
chmod +x "$work/engine"

if ENGINE_WRAPPER=$work/engine bash scripts/concurrency.sh >"$work/log" 2>&1; then
  cat "$work/log"
  echo "FAIL: concurrency.sh passed although batches were stored twice"
  exit 1
fi
status=0
for line in '^FAIL writers_no_loss_no_duplicate$' '^FAIL queries_valid$' '^FAIL final_totals$' '^PASS seq_unique_increasing$' '^cases 7/7, '; do
  grep -q "$line" "$work/log" || { echo "FAIL: no line matching \"$line\""; status=1; }
done
grep -E '^(PASS|FAIL|cases )' "$work/log"
[ "$status" = 0 ] || { cat "$work/log"; exit 1; }
echo "OK: concurrency.sh reports a repeated batch"
