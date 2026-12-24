#!/usr/bin/env bash
# Tests for scripts/verify.sh itself, run against a throwaway tree and a stub `cargo`.
# No real cargo is ever invoked. Exits non-zero if any expectation fails. Check 0e runs this.
set -uo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT

# Sourcing a verify.sh without the guard would run the whole suite, so refuse to.
grep -qF 'if [ "${BASH_SOURCE[0]}" = "$0" ]; then main' "$REPO/scripts/verify.sh" || {
  echo "verify.sh has no BASH_SOURCE guard; cannot source it safely" >&2; exit 2; }

TREE=$TMP/tree
BIN=$TMP/bin
export STUB_LOG=$TMP/cargo.log AST_LOG_DIR=$TMP/logs
mkdir -p "$BIN" "$AST_LOG_DIR"

cat >"$BIN/cargo" <<'STUB'
#!/usr/bin/env bash
echo "$*" >>"$STUB_LOG"
if [ "${1:-}" = mutants ]; then
  if [ -n "${STUB_OUTCOMES:-}" ]; then
    read -r c m t u <<<"$STUB_OUTCOMES"
    mkdir -p mutants.out
    for pair in caught:"$c" missed:"$m" timeout:"$t" unviable:"$u"; do
      f=mutants.out/${pair%:*}.txt; : >"$f"
      for ((i = 0; i < ${pair#*:}; i++)); do echo "src/lib.rs:$i: ${pair%:*} mutant" >>"$f"; done
    done
  fi
  exit "${STUB_MUT_RC:-0}"
fi
printf '%b' "${STUB_TEST_OUT-test result: ok. 3 passed; 0 failed\\n}"
exit "${STUB_TEST_RC:-0}"
STUB
printf '#!/usr/bin/env bash\nexit 0\n' >"$BIN/cargo-mutants"
chmod +x "$BIN/cargo" "$BIN/cargo-mutants"
export PATH=$BIN:$PATH
[ "$(command -v cargo)" = "$BIN/cargo" ] || { echo "stub cargo is not first on PATH" >&2; exit 2; }

new_tree() {
  rm -rf "$TREE"; : >"$STUB_LOG"
  mkdir -p "$TREE"/{scripts,core/tests,core/src/plan,engine/tests} \
           "$TREE"/spec/conformance/fixtures/{one,json-profile}
  cp "$REPO/scripts/verify.sh" "$TREE/scripts/"
  printf '[package]\nname = "laravel-astrolab-core"\n' >"$TREE/core/Cargo.toml"
  printf '[package]\nname = "astrolab-engine"\n\n[[bin]]\nname = "astrolab"\n' >"$TREE/engine/Cargo.toml"
  touch "$TREE"/core/src/paths.rs "$TREE"/core/tests/{conformance,refusals,wire_profile}.rs \
        "$TREE"/engine/tests/{secret_leak,attacks}.rs \
        "$TREE"/spec/conformance/fixtures/one/{README.md,expected.json} \
        "$TREE"/spec/conformance/fixtures/json-profile/dup.json
}

# Run a snippet with the tree's verify.sh sourced; print what it recorded, then its exit code.
in_suite() {
  ( source "$TREE/scripts/verify.sh"
    eval "$1" >"$TMP/out" 2>&1; rc=$?
    for i in "${!NAMES[@]}"; do echo "${STATES[$i]}|${NAMES[$i]}|${DETAILS[$i]}"; done
    echo "rc=$rc" )
}

FAILS=0; RUNS=0
expect() { # description, actual, extended regex that must match a line of it
  RUNS=$((RUNS + 1))
  if grep -qE -- "$3" <<<"$2"; then echo "ok   $1"
  else echo "FAIL $1"; echo "       wanted: $3"; sed 's/^/       got: /' <<<"$2"; FAILS=$((FAILS + 1)); fi
}

target() { in_suite "run_test_target $1" >/dev/null; cat "$TMP/out"; }

echo "-- item 1: where a test target is found"
new_tree
expect "engine target is found" "$(target secret_leak)" '^3$'
expect "engine target runs in its package" "$(cat "$STUB_LOG")" '^test -p astrolab-engine --test secret_leak$'
: >"$STUB_LOG"
expect "core target is found" "$(target refusals)" '^3$'
expect "core target runs in its package" "$(cat "$STUB_LOG")" '^test -p laravel-astrolab-core --test refusals$'
expect "absent target is MISSING" "$(target nope)" '^MISSING$'
rm "$TREE/engine/tests/secret_leak.rs"
r=$(in_suite check7)
expect "7b fails when the engine exists and the leak test does not" "$r" '^FAIL\|7b '
expect "check 7 returns failure then" "$r" '^rc=1$'
rm "$TREE/engine/Cargo.toml"
expect "7b skips before there is an engine" "$(in_suite check7)" '^SKIP\|7b '

echo "-- item 2: check 6d"
new_tree
r=$(in_suite check6)
expect "6d passes with a count" "$r" '^PASS\|6d [^|]*\|3 '
expect "6d runs the attacks target" "$(cat "$STUB_LOG")" '^test -p astrolab-engine --test attacks$'
rm "$TREE/engine/tests/attacks.rs"
r=$(in_suite check6)
expect "6d fails when the engine exists and attacks does not" "$r" '^FAIL\|6d '
expect "check 6 returns failure then" "$r" '^rc=1$'
rm -r "$TREE/engine"
expect "6d skips before there is an engine" "$(in_suite check6)" '^SKIP\|6d '

echo "-- item 3: test counts"
new_tree
export STUB_TEST_OUT='test result: ok. 0 passed;\ntest result: ok. 7 passed;\ntest result: ok. 2 passed;\n'
expect "all 'N passed' values are summed" "$(target refusals)" '^9$'
export STUB_TEST_OUT='test result: ok. 0 passed;\ntest result: ok. 0 passed;\n'
expect "zero in total is VACUOUS" "$(target refusals)" '^VACUOUS$'
export STUB_TEST_OUT='nothing to count\n'
expect "no count at all is VACUOUS" "$(target refusals)" '^VACUOUS$'
export STUB_TEST_RC=101
expect "a failing run is FAILED" "$(target refusals)" '^FAILED$'
unset STUB_TEST_OUT STUB_TEST_RC

echo "-- item 4: mutation outcomes"
mutate() { in_suite 'MUTANTS_MODE=full; check2'; }
new_tree; export STUB_OUTCOMES="4 0 0 1" STUB_MUT_RC=0
expect "outcomes are counted from the files" "$(mutate)" '^PASS\|2 [^|]*\|caught=4 missed=0 timeout=0 unviable=1$'
export STUB_OUTCOMES="4 2 1 0" STUB_MUT_RC=2
r=$(mutate)
expect "survivors fail with their counts" "$r" '^FAIL\|2 [^|]*\|caught=4 missed=2 timeout=1 unviable=0 '
expect "survivors are printed" "$(cat "$TMP/out")" 'missed mutant'
export STUB_OUTCOMES="4 0 1 0" STUB_MUT_RC=3
expect "exit 3 (timeouts) is a completed run" "$(mutate)" '^PASS\|2 '
for code in 1 4 5 6 70 101; do
  new_tree; export STUB_OUTCOMES="4 0 0 0" STUB_MUT_RC=$code
  r=$(mutate)
  expect "exit $code means it could not test" "$r" "^FAIL\|2 [^|]*\|.*exit(ed)? $code"
  expect "exit $code fails check 2" "$r" '^rc=1$'
done
new_tree; export STUB_OUTCOMES="" STUB_MUT_RC=0
expect "no outcome files fails" "$(mutate)" '^FAIL\|2 [^|]*\|produced no outcomes'
new_tree
mkdir "$TREE/mutants.out"
for f in caught missed timeout unviable; do echo old >"$TREE/mutants.out/$f.txt"; done
touch -d '1 hour ago' "$TREE"/mutants.out/*.txt
expect "outcome files from an earlier run fail" "$(mutate)" '^FAIL\|2 [^|]*\|produced no outcomes'
expect "an existing mutants.out is left alone" "$(ls "$TREE/mutants.out")" '^caught.txt$'
new_tree; export STUB_OUTCOMES="0 0 0 0"
expect "empty outcome files fail" "$(mutate)" '^FAIL\|2 [^|]*\|produced no outcomes'
unset STUB_OUTCOMES STUB_MUT_RC

echo "-- item 5: an empty helper result is a failure"
new_tree
empty_for() { in_suite "run_test_target() { [ \"\$1\" = $1 ] || echo 3; }; $2"; }
for spec in "4b conformance check4" "6b refusals check6" "6c wire_profile check6" \
            "6d attacks check6" "7b secret_leak check7"; do
  read -r id tgt fn <<<"$spec"
  r=$(empty_for "$tgt" "$fn")
  expect "$id records FAIL" "$r" "^FAIL\|$id [^|]*\|helper returned nothing"
  expect "$id makes $fn fail" "$r" '^rc=1$'
done
expect "no duplicated empty-result case arm" \
  "$(grep -cE '^ *""\)' "$REPO/scripts/verify.sh")" '^5$'

echo
echo "$((RUNS - FAILS))/$RUNS expectations met"
[ "$FAILS" -eq 0 ]
