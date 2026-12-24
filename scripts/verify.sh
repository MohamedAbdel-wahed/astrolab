#!/usr/bin/env bash
# Astrolab verification suite. See docs/verification.md.
# Built incrementally: checks report SKIP with a reason until their phase lands.
# Never let a SKIP read as a PASS.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 2
ROOT=$PWD
TOOLS=$ROOT/tools/bin
export PATH=$TOOLS:$PATH
# A query is refused, not queued, when the process already runs max_concurrent_queries = 4, so with
# more test threads than that the conformance tests refuse each other.
export RUST_TEST_THREADS=${RUST_TEST_THREADS:-4}
# shellcheck source=/dev/null
source "$ROOT/scripts/go-toolchain.sh"


NAMES=(); STATES=(); DETAILS=()
# Whose checks run: php (with the engine, which only PHP and Go start and PHP is developed on now),
# rust, go, or all, which adds the comparison of the three. The scripts below read it too.
AST_FOR=php
ONLY=""; LIST=0; MUTANTS_MODE="off"; DIFF_BASE=""; DIFF_FILE=""

parse_args() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --only) ONLY="$2"; shift 2 ;;
      --only=*) ONLY="${1#*=}"; shift ;;
      --list) LIST=1; shift ;;
      --for) AST_FOR="${2:-}"; shift; [ $# -eq 0 ] || shift ;;
      --for=*) AST_FOR="${1#*=}"; shift ;;
      # Mutation testing is OPT-IN. A full sweep on 2 vCPU takes hours (every mutant is a
      # rebuild plus a test run), and a gate nobody can afford to run is a gate nobody runs.
      --with-mutants) MUTANTS_MODE="full"; shift ;;
      # The runner has no .git (sync.sh excludes it), so the diff is generated on the
      # operator side and shipped as a file.
      --mutants-diff-file) MUTANTS_MODE="in-diff"; DIFF_FILE="$2"; shift 2 ;;
      --mutants-in-diff)
        MUTANTS_MODE="in-diff"
        case "${2:-}" in ""|--*) DIFF_BASE="HEAD~1" ;; *) DIFF_BASE="$2"; shift ;; esac
        shift ;;
      *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
  done
  case "$AST_FOR" in php|rust|go|all) export AST_FOR ;; *) echo "--for takes php, rust, go or all" >&2; exit 2 ;; esac
}

# The [package] name of a crate, as `cargo -p` wants it.
package_name() {
  awk -F'"' '/^\[/ { in_pkg = ($0 == "[package]") } in_pkg && /^name[[:space:]]*=/ { print $2; exit }' "$1/Cargo.toml"
}

# Run one integration-test target and FAIL if it ran zero tests.
# `cargo test --all <filter>` exits 0 when the filter matches nothing, so a check written that
# way reports PASS having verified nothing. A check that cannot fail is worse than no check.
# AST_LOG_DIR exists so the harness test does not overwrite a real run's logs.
run_test_target() {
  local target="$1" log="${AST_LOG_DIR:-/tmp}/ast-$1.log" crate dir=""
  for crate in core engine; do
    if [ -f "$crate/tests/$target.rs" ]; then dir=$crate; break; fi
  done
  if [ -z "$dir" ]; then echo "MISSING"; return 0; fi
  if ! cargo test -p "$(package_name "$dir")" --test "$target" >"$log" 2>&1; then echo "FAILED"; return 0; fi
  # A target can print several result lines; every one of them counts.
  local n; n=$(grep -hoE '[0-9]+ passed' "$log" | awk '{s+=$1} END{print s+0}')
  if [ "$n" -eq 0 ]; then echo "VACUOUS"; else echo "$n"; fi
}

# Does this run cover one of these versions?
covers() { local it; for it; do case "$AST_FOR" in all|"$it") return 0 ;; esac; done; return 1; }

wanted() { [ "$1" = 0 ] && return 0; [ -z "$ONLY" ] && return 0; case ",$ONLY," in *",$1,"*) return 0 ;; *) return 1 ;; esac; }
record() { NAMES+=("$1"); STATES+=("$2"); DETAILS+=("$3")
  case "$2" in PASS) c="\033[32m";; FAIL) c="\033[31m";; *) c="\033[33m";; esac
  printf "  [${c}%-4s\033[0m] %s %s\n" "$2" "$1" "${3:+— $3}"; }


# ------------------------------------------------- 0. harness self-test
# This suite has produced false greens twice: a name-filtered `cargo test` that matched nothing
# and exited 0, and an unbound `$2` under `set -u` that made a helper emit nothing which a
# catch-all case read as success. A check that cannot fail is worse than no check, so the harness
# now tests itself before testing the project.
check0() {
  echo "== 0. Harness self-test =="
  local fail=0
  # A target that does not exist must report MISSING, never empty and never a number.
  local r; r=$(run_test_target definitely_not_a_real_target_9f3a)
  if [ "$r" = "MISSING" ]; then record "0a absent target -> MISSING" PASS ""
  else record "0a absent target -> MISSING" FAIL "got '$r'"; fail=1; fi
  # A real target must report a POSITIVE test count, never 0 and never empty.
  local existing; existing=$(ls core/tests/*.rs 2>/dev/null | head -1)
  if [ -n "$existing" ]; then
    local t; t=$(basename "$existing" .rs)
    local n; n=$(run_test_target "$t")
    if [ -n "$n" ] && [ "$n" -gt 0 ] 2>/dev/null; then
      record "0b real target -> count" PASS "$t ran $n tests"
    else record "0b real target -> count" FAIL "$t returned '$n'"; fail=1; fi
  else record "0b real target -> count" SKIP "no integration tests yet"; fi
  # Environment sanity. A full disk made eight checks fail with unrelated-looking errors and
  # the suite gave no hint why; cargo cannot write, so tests "fail" for no visible reason.
  local avail_kb min_kb=5242880   # 5 GiB: a Polars debug tree needs real headroom
  avail_kb=$(df -Pk . | awk 'NR==2{print $4}')
  if [ "${avail_kb:-0}" -lt "$min_kb" ]; then
    record "0d free disk >= 5GiB" FAIL "only $((avail_kb/1024))MiB free — build failures below are likely disk, not code"; fail=1
  else record "0d free disk >= 5GiB" PASS "$((avail_kb/1048576))GiB free"; fi

  # A filter-style invocation must NOT be used anywhere: it exits 0 on zero matches.
  if grep -qE 'cargo test (--[a-z][a-z-]* )*[a-z_]+ ?>' "$ROOT/scripts/verify.sh"; then
    record "0c no filter-based test checks" FAIL "a name-filtered cargo test can pass vacuously"; fail=1
  else record "0c no filter-based test checks" PASS ""; fi
  # The helpers and verdicts of this script, exercised against a stub cargo.
  if bash "$ROOT/scripts/tests/verify_harness.sh" >/tmp/ast-harness.log 2>&1; then
    record "0e harness tests" PASS "$(tail -1 /tmp/ast-harness.log)"
  else record "0e harness tests" FAIL "see /tmp/ast-harness.log"; fail=1; fi
  return $fail
}

# ---------------------------------------------------------------- 1. gates
check1() {
  echo "== 1. Gates =="
  local fail=0 detail=""
  if covers php; then
  if cargo fmt --all --check >/dev/null 2>&1; then record "1a cargo fmt" PASS ""
  else record "1a cargo fmt" FAIL "formatting differs"; fail=1; fi

  if cargo clippy --all-targets --all-features -- -D warnings >/tmp/ast-clippy.log 2>&1; then
    record "1b cargo clippy -D warnings" PASS ""
  else record "1b cargo clippy -D warnings" FAIL "see /tmp/ast-clippy.log"; fail=1; fi

  if cargo test --all --no-fail-fast >/tmp/ast-test.log 2>&1; then
    detail="$(grep -hoE '[0-9]+ passed' /tmp/ast-test.log | awk -F' ' '{s+=$1} END{print s" tests"}')"
    record "1c cargo test" PASS "$detail"
  else record "1c cargo test" FAIL "see /tmp/ast-test.log"; fail=1; fi

  if [ -f adapters/laravel-php/composer.json ]; then
    # vendor/ is gitignored, so a fresh checkout has no pest binary. Install first rather
    # than reporting a dependency gap as a test failure.
    if [ ! -x adapters/laravel-php/vendor/bin/pest ]; then
      if ! (cd adapters/laravel-php && composer install --no-interaction --no-progress \
              >/tmp/ast-composer.log 2>&1); then
        record "1d pest" FAIL "composer install failed — see /tmp/ast-composer.log"; fail=1
      fi
    fi
    if [ -x adapters/laravel-php/vendor/bin/pest ]; then
      if (cd adapters/laravel-php && ./vendor/bin/pest >/tmp/ast-pest.log 2>&1); then
        local np ns
        np=$(grep -oE '[0-9]+ passed' /tmp/ast-pest.log | tail -1 | awk '{print $1}')
        ns=$(grep -oE '[0-9]+ skipped' /tmp/ast-pest.log | tail -1 | awk '{print $1}')
        record "1d pest" PASS "${np:-?} passed${ns:+, $ns skipped (engine-dependent)}"
      else record "1d pest" FAIL "see /tmp/ast-pest.log"; fail=1; fi
    fi
  else record "1d pest" SKIP "no PHP adapter yet (phase 3)"; fi
  fi

  if ! covers go; then :
  elif [ -f adapters/go/go.mod ]; then
    if ! command -v go >/dev/null 2>&1; then
      record "1e go test -race" FAIL "go not on PATH"; fail=1
    # Asked inside the module: an older Go runs the toolchain go.mod requires, and that one counts.
    elif ! (cd adapters/go && go version 2>&1) | grep -qE 'go1\.(2[7-9]|[3-9][0-9])|go[2-9]\.'; then
      record "1e go test -race" FAIL "$(go version | awk '{print $3}') < go1.27 (Laravel Go, adapters/go/go.mod)"; fail=1
    elif (cd adapters/go && go test -race ./... >/tmp/ast-go.log 2>&1); then
      record "1e go test -race" PASS "$(cd adapters/go && go version | awk '{print $3}')"
    else record "1e go test -race" FAIL "see /tmp/ast-go.log"; fail=1; fi
  else record "1e go test -race" SKIP "no Go adapter yet (phase 5)"; fi

  # Without an engine the adapters skip what needs one, so it runs here with the one just built.
  if ! { covers php || covers go; }; then :
  elif { ! covers php || [ -x adapters/laravel-php/vendor/bin/pest ]; } && { ! covers go || command -v go >/dev/null 2>&1; }; then
    if bash scripts/adapters_real_engine.sh >/tmp/ast-real.log 2>&1; then
      record "1j adapters over the real engine" PASS "$(tail -1 /tmp/ast-real.log)"
    else record "1j adapters over the real engine" FAIL "see /tmp/ast-real.log"; fail=1; fi
  else record "1j adapters over the real engine" SKIP "needs PHP and Go"; fi

  # The Laravel Rust adapter is its own workspace, so nothing above compiles it.
  if ! covers rust; then :
  elif [ -f adapters/laravel-rust/Cargo.toml ]; then
    if (cd adapters/laravel-rust && cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings &&
        cargo test --locked --no-fail-fast) >/tmp/ast-laravel-rust.log 2>&1; then
      record "1h laravel-rust adapter" PASS "$(grep -hoE '[0-9]+ passed' /tmp/ast-laravel-rust.log | awk '{s+=$1} END{print s" tests"}')"
    else record "1h laravel-rust adapter" FAIL "see /tmp/ast-laravel-rust.log"; fail=1; fi
    if command -v cargo-deny >/dev/null 2>&1; then
      if (cd adapters/laravel-rust && cargo deny check) >/tmp/ast-laravel-rust-deny.log 2>&1; then
        record "1i laravel-rust supply chain" PASS ""
      else record "1i laravel-rust supply chain" FAIL "see /tmp/ast-laravel-rust-deny.log"; fail=1; fi
    else record "1i laravel-rust supply chain" SKIP "cargo install --root ./tools cargo-deny"; fi
  else record "1h laravel-rust adapter" SKIP "no Laravel Rust adapter yet (phase 4)"; fi

  covers php || return $fail
  # Supply-chain gates (Constitution, Security Requirements item 4). Repo-local tools (A12).
  if command -v cargo-audit >/dev/null 2>&1; then
    if cargo audit >/tmp/ast-audit.log 2>&1; then record "1f cargo audit" PASS ""
    else record "1f cargo audit" FAIL "advisories: see /tmp/ast-audit.log"; fail=1; fi
  else record "1f cargo audit" SKIP "cargo install --root ./tools cargo-audit"; fi

  if command -v cargo-deny >/dev/null 2>&1; then
    if [ ! -f deny.toml ]; then record "1g cargo deny" SKIP "deny.toml not written yet"
    elif cargo deny check >/tmp/ast-deny.log 2>&1; then record "1g cargo deny" PASS ""
    else record "1g cargo deny" FAIL "see /tmp/ast-deny.log"; fail=1; fi
  else record "1g cargo deny" SKIP "cargo install --root ./tools cargo-deny"; fi
  return $fail
}

# ---------------------------------------------------------- 2. mutation testing
check2() {
  echo "== 2. Mutation testing =="
  if [ ! -d core/src/plan ] && [ ! -d core/src/exec ]; then
    record "2 cargo-mutants" SKIP "no planner/aggregation logic yet (phase 2c)"; return 0; fi
  command -v cargo-mutants >/dev/null 2>&1 || {
    record "2 cargo-mutants" SKIP "tool absent: cargo install --root ./tools cargo-mutants"; return 0; }

  local log="${AST_LOG_DIR:-/tmp}/ast-mutants.log" rc=0
  # Outcome files older than this marker belong to an earlier run. cargo-mutants rotates an
  # existing mutants.out to mutants.out.old itself, so nothing is removed here.
  local started="${AST_LOG_DIR:-/tmp}/ast-mutants.started"
  : >"$started" || { record "2 cargo-mutants" FAIL "cannot write $started"; return 1; }
  case "$MUTANTS_MODE" in
    off)
      record "2 cargo-mutants" SKIP "opt-in: --mutants-in-diff <base> per sub-phase, --with-mutants for a full sweep"
      return 0 ;;
    in-diff)
      # Per sub-phase: mutate only what this phase changed. Minutes, not hours, so it can
      # actually run every time and its result can go in the phase summary.
      local diff=/tmp/ast-phase.diff
      if [ -n "$DIFF_FILE" ]; then
        [ -s "$DIFF_FILE" ] || { record "2 cargo-mutants (in-diff)" SKIP "diff file '$DIFF_FILE' is empty or missing"; return 0; }
        diff="$DIFF_FILE"
      elif git rev-parse --git-dir >/dev/null 2>&1; then
        git rev-parse --verify --quiet "$DIFF_BASE" >/dev/null || {
          record "2 cargo-mutants (in-diff)" FAIL "base revision '$DIFF_BASE' does not exist"; return 1; }
        git diff "$DIFF_BASE" -- core/src engine/src > "$diff" 2>/dev/null
      else
        record "2 cargo-mutants (in-diff)" SKIP "no git here and no --mutants-diff-file given"; return 0
      fi
      if [ ! -s "$diff" ]; then
        record "2 cargo-mutants (in-diff)" SKIP "no source changes to mutate"; return 0; fi
      cargo mutants --in-diff "$diff" -j"$(nproc)" --timeout 120 > "$log" 2>&1 || rc=$?
      MUT_LABEL="2 cargo-mutants (in-diff)" ;;
    full)
      cargo mutants -j"$(nproc)" --timeout 120 > "$log" 2>&1 || rc=$?
      MUT_LABEL="2 cargo-mutants (full sweep, -j$(nproc))" ;;
  esac

  # Exit codes (https://mutants.rs/exit-codes.html): 0 all caught, 2 survivors, 3 timeouts.
  # Anything else (1 usage, 4 baseline failed, 5/6 bad diff, 70 internal) means it could not test.
  case "$rc" in
    0|2|3) ;;
    *) record "$MUT_LABEL" FAIL "could not test: cargo-mutants exit $rc — see /tmp/ast-mutants.log"; return 1 ;;
  esac

  # Caught mutants are not printed by default, so count the outcome files, not the log.
  local name file n caught=0 missed=0 timeout_n=0 unviable=0
  for name in caught missed timeout unviable; do
    file=mutants.out/$name.txt
    if [ ! -f "$file" ] || [ "$file" -ot "$started" ]; then
      record "$MUT_LABEL" FAIL "produced no outcomes — see /tmp/ast-mutants.log"; return 1; fi
    n=$(grep -c '' "$file")
    case "$name" in
      caught) caught=$n ;; missed) missed=$n ;; timeout) timeout_n=$n ;; unviable) unviable=$n ;;
    esac
  done
  local detail="caught=$caught missed=$missed timeout=$timeout_n unviable=$unviable"
  if [ "$caught" -eq 0 ] && [ "$missed" -eq 0 ]; then
    record "$MUT_LABEL" FAIL "produced no outcomes — see /tmp/ast-mutants.log"; return 1; fi
  if [ "$missed" -gt 0 ]; then
    head -15 mutants.out/missed.txt | sed 's/^/    /'
    record "$MUT_LABEL" FAIL "$detail — survivors must be killed or justified"; return 1; fi
  record "$MUT_LABEL" PASS "$detail"
}

# -------------------------------------------------------- 3. DuckDB oracle
check3() {
  echo "== 3. Independent oracle (DuckDB) =="
  if [ ! -x target/debug/astrolab ] && [ ! -x target/release/astrolab ]; then
    record "3 duckdb oracle" SKIP "no engine binary yet (phase 2d)"; return 0; fi
  if ! command -v uv >/dev/null 2>&1; then
    record "3 duckdb oracle" SKIP "uv absent; needed for the ephemeral duckdb env"; return 0; fi
  if [ ! -f scripts/oracle_duckdb.py ]; then
    record "3 duckdb oracle" SKIP "scripts/oracle_duckdb.py not written yet (phase 2c)"; return 0; fi
  if uv run --with duckdb python -I scripts/oracle_duckdb.py >/tmp/ast-oracle.log 2>&1; then
    record "3 duckdb oracle" PASS "$(tail -1 /tmp/ast-oracle.log)"
  else record "3 duckdb oracle" FAIL "see /tmp/ast-oracle.log"; return 1; fi
}

# ---------------------------------------------- 4. hand-calculated fixtures
check4() {
  echo "== 4. Hand-calculated fixtures =="
  local n; n=$(find spec/conformance/fixtures -mindepth 1 -maxdepth 1 -type d -not -name json-profile | wc -l)
  # Every fixture must carry a README documenting hand-derived expectations.
  local missing=0
  for d in spec/conformance/fixtures/*/; do
    # json-profile is a rejection corpus: documents that must be REFUSED, so it has
    # no spec.json/expected.json by design. Checked by 6c instead.
    case "$d" in *json-profile/) continue ;; esac
    [ -f "$d/README.md" ] || { echo "    no README: $d"; missing=$((missing+1)); }
    [ -f "$d/expected.json" ] || { echo "    no expected.json: $d"; missing=$((missing+1)); }
  done
  if [ "$missing" -gt 0 ]; then record "4a fixture completeness" FAIL "$missing missing files"; return 1; fi
  record "4a fixture completeness" PASS "$n fixtures, all documented"
  local r; r=$(run_test_target conformance)
  case "$r" in
    MISSING) record "4b conformance runner" SKIP "runner not written yet (phase 2c)" ;;
    FAILED)  record "4b conformance runner" FAIL "see /tmp/ast-conformance.log"; return 1 ;;
    VACUOUS) record "4b conformance runner" FAIL "target ran 0 tests — vacuous pass"; return 1 ;;
    "")      record "4b conformance runner" FAIL "helper returned nothing — harness bug"; return 1 ;;
    *)       record "4b conformance runner" PASS "$r fixtures executed" ;;
  esac
}

# --------------------------------------------------- 5. cross-adapter identity
check5() {
  echo "== 5. Cross-adapter identity =="
  [ "$AST_FOR" = all ] || { record "5 cross-adapter" SKIP "compares the three versions: --for all"; return 0; }
  local have=0
  [ -f adapters/laravel-php/composer.json ] && have=$((have+1))
  [ -f adapters/laravel-rust/Cargo.toml ]   && have=$((have+1))
  [ -f adapters/go/go.mod ]                 && have=$((have+1))
  if [ "$have" -lt 3 ]; then
    record "5 cross-adapter" SKIP "$have/3 adapters exist (phase 3,4,5)"; return 0; fi
  if [ -f scripts/cross_adapter.sh ] && bash scripts/cross_adapter.sh >/tmp/ast-cross.log 2>&1; then
    record "5 cross-adapter" PASS ""
  else record "5 cross-adapter" FAIL "see /tmp/ast-cross.log"; return 1; fi
}

# ------------------------------------------------------------ 6. attack suite
check6() {
  echo "== 6. Attack suite =="
  local fail=0
  # Schema-level: every negative example and every json-profile document must be REJECTED.
  if command -v uvx >/dev/null 2>&1; then
    local bad=0 total=0
    for f in spec/v1/examples/invalid/*.json; do
      [ -e "$f" ] || continue; total=$((total+1))
      if uvx check-jsonschema --schemafile spec/v1/astrolab-spec-1.0.json "$f" >/dev/null 2>&1; then
        echo "    ACCEPTED but must be rejected: $f"; bad=$((bad+1)); fi
    done
    if [ "$bad" -eq 0 ]; then record "6a schema refusals" PASS "$total documents rejected"
    else record "6a schema refusals" FAIL "$bad of $total wrongly accepted"; fail=1; fi
  else record "6a schema refusals" SKIP "uvx absent"; fi
  # 6c: the §14 JSON wire profile is a RUST-layer gate by design — JSON Schema cannot detect
  # duplicate keys, a BOM, comments, or an integral float where an integer is required.
  if [ -d spec/conformance/fixtures/json-profile ]; then
    local r np; r=$(run_test_target wire_profile); np=$(ls spec/conformance/fixtures/json-profile/*.json 2>/dev/null | wc -l)
    case "$r" in
      MISSING) record "6c json wire profile (rust)" SKIP "core/tests/wire_profile.rs absent" ;;
      FAILED)  record "6c json wire profile (rust)" FAIL "see /tmp/ast-wire_profile.log"; fail=1 ;;
      VACUOUS) record "6c json wire profile (rust)" FAIL "target ran 0 tests — vacuous pass"; fail=1 ;;
      "")      record "6c json wire profile (rust)" FAIL "helper returned nothing — harness bug"; fail=1 ;;
      *)       record "6c json wire profile (rust)" PASS "$r tests, $np documents refused" ;;
    esac
  else record "6c json wire profile (rust)" SKIP "corpus not present"; fi
  # Runtime: traversal, symlink escape, cardinality, OOM/hang — need the engine.
  if [ -f core/src/paths.rs ]; then
    local r; r=$(run_test_target refusals)
    case "$r" in
      MISSING) record "6b runtime refusals" FAIL "core/tests/refusals.rs required once paths.rs exists"; fail=1 ;;
      FAILED)  record "6b runtime refusals" FAIL "see /tmp/ast-refusals.log"; fail=1 ;;
      VACUOUS) record "6b runtime refusals" FAIL "target ran 0 tests — vacuous pass"; fail=1 ;;
      "")      record "6b runtime refusals" FAIL "helper returned nothing — harness bug"; fail=1 ;;
      *)       record "6b runtime refusals" PASS "$r attack tests" ;;
    esac
  else record "6b runtime refusals" SKIP "no source/path layer yet (phase 2b)"; fi
  # The engine's attack tests otherwise run only inside `cargo test --all`.
  if [ -f engine/Cargo.toml ]; then
    local r; r=$(run_test_target attacks)
    case "$r" in
      MISSING) record "6d engine attacks" FAIL "engine/tests/attacks.rs required once the engine exists"; fail=1 ;;
      FAILED)  record "6d engine attacks" FAIL "see /tmp/ast-attacks.log"; fail=1 ;;
      VACUOUS) record "6d engine attacks" FAIL "target ran 0 tests — vacuous pass"; fail=1 ;;
      "")      record "6d engine attacks" FAIL "helper returned nothing — harness bug"; fail=1 ;;
      *)       record "6d engine attacks" PASS "$r attack tests" ;;
    esac
  else record "6d engine attacks" SKIP "no engine yet (phase 2d)"; fi
  return $fail
}

# -------------------------------------------------------------- 7. secret leak
check7() {
  echo "== 7. Secret leak =="
  local SENT=SENTINEL_SECRET_9f3a
  # Nothing in the tracked tree may ever contain the sentinel outside this script.
  local hits
  # The sentinel legitimately appears in the files that IMPLEMENT the leak test, and in the
  # doc that specifies it. Everything else containing it is a real leak. An allowlist is used
  # rather than a blanket --exclude, so a sentinel that appeared in core/src or an adapter
  # would still be caught.
  local allowed='^\./(docs/|scripts/verify\.sh$|engine/src/testkit\.rs$|engine/tests/secret_leak\.rs$)'
  local stray
  stray=$(grep -rl "$SENT" --exclude-dir=target --exclude-dir=.git --exclude-dir=vendor \
            --exclude-dir=node_modules . 2>/dev/null | grep -vE "$allowed" || true)
  if [ -n "$stray" ]; then
    echo "$stray" | sed 's/^/    leaked into: /'
    record "7a sentinel only in allowed files" FAIL "$(echo "$stray" | wc -l) unexpected file(s)"; return 1
  fi
  record "7a sentinel only in allowed files" PASS "allowlisted: leak-test impl + docs"
  local r; r=$(run_test_target secret_leak)
  case "$r" in
    MISSING)
      if [ -f engine/Cargo.toml ]; then
        record "7b error-path leak test" FAIL "engine/tests/secret_leak.rs required once the engine exists"; return 1; fi
      record "7b error-path leak test" SKIP "harness lands with the engine (phase 2d)" ;;
    FAILED)  record "7b error-path leak test" FAIL "see /tmp/ast-secret_leak.log"; return 1 ;;
    VACUOUS) record "7b error-path leak test" FAIL "target ran 0 tests — vacuous pass"; return 1 ;;
    "")      record "7b error-path leak test" FAIL "helper returned nothing — harness bug"; return 1 ;;
    *)       record "7b error-path leak test" PASS "$r error paths checked" ;;
  esac
}

# --------------------------------------------------------- 8. crash recovery
check8() {
  echo "== 8. Crash recovery =="
  if [ ! -f scripts/crash_recovery.sh ]; then
    record "8 crash recovery" SKIP "needs compaction (phase 2e)"; return 0; fi
  if bash scripts/crash_recovery.sh >/tmp/ast-crash.log 2>&1; then record "8 crash recovery" PASS ""
  else record "8 crash recovery" FAIL "see /tmp/ast-crash.log"; return 1; fi
}

# ------------------------------------------------------------- 9. concurrency
check9() {
  echo "== 9. Concurrency =="
  if [ ! -f scripts/concurrency.sh ]; then
    record "9 concurrency" SKIP "needs ingest + compaction (phase 2e)"; return 0; fi
  if bash scripts/concurrency.sh >/tmp/ast-conc.log 2>&1; then record "9 concurrency" PASS ""
  else record "9 concurrency" FAIL "see /tmp/ast-conc.log"; return 1; fi
}

# ------------------------------------------------------------- 10. performance
# SC-005 gates on its target. A missed SC-003 or SC-004 prints TARGET MISSED with its figure and gates
# on the regression ceiling in scripts/perf.py.
check10() {
  echo "== 10. Performance (docker 2 vCPU / 2 GB) =="
  if [ ! -f scripts/perf.sh ]; then
    record "10 performance" SKIP "needs the engine and data generator (phase 2e)"; return 0; fi
  command -v docker >/dev/null 2>&1 || { record "10 performance" SKIP "docker absent"; return 0; }
  if bash scripts/perf.sh >/tmp/ast-perf.log 2>&1; then
    record "10 performance" PASS "$(tail -1 /tmp/ast-perf.log)"
  else record "10 performance" FAIL "see /tmp/ast-perf.log"; return 1; fi
}

# ----------------------------------------------------------------- 11. daemon
check11() {
  echo "== 11. Daemon resilience =="
  if [ ! -f scripts/daemon_kill.sh ]; then
    record "11 daemon fallback" SKIP "needs the daemon (phase 2d) and an adapter (phase 3)"; return 0; fi
  if bash scripts/daemon_kill.sh >/tmp/ast-daemon.log 2>&1; then record "11 daemon fallback" PASS ""
  else record "11 daemon fallback" FAIL "see /tmp/ast-daemon.log"; return 1; fi
}

main() {
  parse_args "$@"
  if [ "$LIST" = 1 ]; then
    sed -n '/^| # | Check/,/^$/p' docs/verification.md; exit 0; fi

  echo "Astrolab verification suite, for: $AST_FOR — $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo
  RC=0
  for i in 0 1 2 3 4 5 6 7 8 9 10 11; do
    wanted "$i" || continue
    # The rest is the engine, which is tested with PHP; 11 starts it for Go too.
    covers php || case "$i" in 0|1|5) ;; 11) covers go || continue ;; *) continue ;; esac
    "check$i" || RC=1
    echo
  done

  echo "================================ SUMMARY ================================"
  printf "%-38s %-6s %s\n" "CHECK" "STATE" "DETAIL"
  printf -- "-------------------------------------------------------------------------\n"
  P=0; F=0; S=0
  for i in "${!NAMES[@]}"; do
    printf "%-38s %-6s %s\n" "${NAMES[$i]}" "${STATES[$i]}" "${DETAILS[$i]}"
    case "${STATES[$i]}" in PASS) P=$((P+1));; FAIL) F=$((F+1));; SKIP) S=$((S+1));; esac
  done
  printf -- "-------------------------------------------------------------------------\n"
  printf "%d passed, %d failed, %d skipped (not yet applicable)\n" "$P" "$F" "$S"
  [ "$F" -eq 0 ] && echo "RESULT: OK" || echo "RESULT: FAILURES PRESENT"
  exit $RC
}

# Sourcing this file defines the checks without running them (scripts/tests/verify_harness.sh).
if [ "${BASH_SOURCE[0]}" = "$0" ]; then main "$@"; fi
