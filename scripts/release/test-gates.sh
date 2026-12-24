#!/usr/bin/env bash
# gates.sh must fail when verify.sh fails, skips something or prints no result. Run against a
# throwaway tree with a stub verify.sh.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
FAILS=0
mkdir -p "$TMP/scripts/release" "$TMP/scripts/tests"
cp "$HERE/gates.sh" "$TMP/scripts/release/"
cp "$HERE/../go-toolchain.sh" "$TMP/scripts/"
for suite in cross_adapter daemon_kill crash_recovery concurrency; do
  printf 'exit 0\n' >"$TMP/scripts/tests/${suite}_can_fail.sh"
done
printf 'exit 0\n' >"$TMP/scripts/adapters_real_engine.sh"

run() { # description, want status, last lines of the stub, its exit code
  printf '#!/usr/bin/env bash\nprintf "%%b" "%s"\nexit %s\n' "$3" "$4" >"$TMP/scripts/verify.sh"
  chmod +x "$TMP/scripts/verify.sh"
  bash "$TMP/scripts/release/gates.sh" cross >"$TMP/log" 2>&1
  local rc=$?
  if [ "$rc" -eq "$2" ]; then echo "ok   $1"; else
    echo "FAIL $1: status $rc: $(cat "$TMP/log")"
    FAILS=$((FAILS + 1))
  fi
}
summary='=== SUMMARY ===\n'
run "all passed" 0 "${summary}5 cross-adapter     PASS   \nRESULT: OK\n" 0
run "a skip" 1 "${summary}5 cross-adapter     SKIP   2/3 adapters exist\nRESULT: OK\n" 0
run "a failure" 1 "${summary}5 cross-adapter     FAIL   see /tmp/ast-test-gates.log\nRESULT: FAILURES PRESENT\n" 1
grep -q "^== /tmp/ast-test-gates.log" "$TMP/log" || { echo "FAIL the log of the failed check is not named"; FAILS=$((FAILS + 1)); }
run "no result line" 1 "" 0
printf 'exit 1\n' >"$TMP/scripts/adapters_real_engine.sh"
run "an adapter fails over the real engine" 1 "${summary}5 cross-adapter     PASS   \nRESULT: OK\n" 0
[ "$FAILS" -eq 0 ]
