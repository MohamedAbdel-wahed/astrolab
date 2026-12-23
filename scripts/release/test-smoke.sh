#!/usr/bin/env bash
# smoke.sh must fail on a binary that answers wrongly. The passing case needs a real engine and
# runs in release.yml after each build.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
FAILS=0
cat >"$TMP/engine" <<'STUB'
#!/bin/sh
case $1 in
  version) echo "astrolab 1.2.3" ;;
  query) echo '{"rows":[]}' ;;
  compact) echo '{"rows":3}' ;;
esac
STUB
expect() { # description, version, message
  local out rc
  out=$(bash "$HERE/smoke.sh" "$TMP/engine" "$2" 2>&1)
  rc=$?
  if [ "$rc" -eq 1 ] && grep -q "$3" <<<"$out"; then echo "ok   $1"; else
    echo "FAIL $1: status $rc: $out"
    FAILS=$((FAILS + 1))
  fi
}
expect "a wrong version" 9.9.9 "version printed"
expect "wrong rows" 1.2.3 "rows from raw events"
[ "$FAILS" -eq 0 ]
