#!/usr/bin/env bash
# check-drift.sh must pass on this tree and fail on each way of drifting from it.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
FAILS=0
verify=$ROOT/scripts/verify.sh composer=$ROOT/adapters/laravel-php/composer.json

# run <description> <want status> <verify.sh> <composer.json>
run() {
  local out rc
  out=$(bash "$HERE/check-drift.sh" "$3" "$HERE/gates.sh" "$4" 2>&1)
  rc=$?
  if [ "$rc" -eq "$2" ]; then echo "ok   $1"; else
    echo "FAIL $1: status $rc, wanted $2: $out"
    FAILS=$((FAILS + 1))
  fi
}
# broken <description> <sed expression applied to verify.sh>
broken() {
  sed -E "$2" "$verify" >"$TMP/verify.sh"
  if cmp -s "$verify" "$TMP/verify.sh"; then
    echo "FAIL $1: the edit changed nothing"
    FAILS=$((FAILS + 1))
    return
  fi
  run "$1" 1 "$TMP/verify.sh" "$composer"
}
run "this tree" 0 "$verify" "$composer"
broken "a flag added to clippy" 's/(cargo clippy --all-targets --all-features)/\1 --locked/'
broken "a new command in check 1" 's/^check1\(\) \{/&\n  cargo doc --no-deps/'
broken "a new part of check 1" 's/^check1\(\) \{/&\n  record "1k vet" PASS ""/'
broken "the real engine left out" 's,bash scripts/adapters_real_engine,true scripts/adapters_real_engine,'
broken "a new check" 's/for i in 0 1 2 3 4 5 6 7 8 9 10 11; do/for i in 0 1 2 3 4 5 6 7 8 9 10 11 12; do/'
sed -E 's/("illuminate\/bus": )"\^12\.0 \|\| \^13\.0"/\1"^12.0 || ^13.0 || ^14.0"/' "$composer" >"$TMP/composer.json"
run "another Laravel allowed" 1 "$verify" "$TMP/composer.json"
[ "$FAILS" -eq 0 ]
