#!/usr/bin/env bash
# The CI gates, one group per job: gates.sh <group>. The groups root, checks, oracle, lint,
# php and supply-chain are what a PHP release needs; laravel-rust and go are the others' own, and
# cross compares the three. `supply-chain` takes php, rust or go; without one it audits all.
# Groups: root laravel-rust php go supply-chain checks cross oracle lint
# Where verify.sh can run a gate by itself, it does (--only). Check 1 has no such selector, so its
# commands are repeated here and check-drift.sh fails if the two differ.
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$ROOT"
HERE=$ROOT/scripts/release

# Every query takes one of limits.max_concurrent_queries = 4 process-wide slots and is refused,
# not queued, when none is free. cargo runs one test per CPU, so on more than 4 CPUs the core's
# conformance tests fail with "the engine is at max_concurrent_queries". Keep this at 4 or less.
export RUST_TEST_THREADS=4
# shellcheck source=/dev/null
source "$ROOT/scripts/go-toolchain.sh"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/ast-gates.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

# Runs checks of verify.sh. A SKIP is a failure here unless its name matches $2: in CI a missing
# tool must not look like a pass.
verify() {
  local ids=$1 allowed=${2:-'^$'} skipped
  if ! ./scripts/verify.sh --for "${3:-php}" --only "$ids" | tee "$WORK/verify.log"; then
    # The logs that the failed checks point to.
    grep FAIL "$WORK/verify.log" | grep -oE '/tmp/ast-[A-Za-z_-]+\.log' | sort -u |
      while IFS= read -r log; do echo "== $log"; tail -n 60 "$log" || true; done
    exit 1
  fi
  grep -q '^RESULT: OK' "$WORK/verify.log" || { echo "gates: verify.sh printed no result" >&2; exit 1; }
  skipped=$(sed -n '/ SUMMARY /,$p' "$WORK/verify.log" | grep -E ' SKIP ' | grep -vE "$allowed" || true)
  [ -z "$skipped" ] || { echo "gates: skipped in CI, which counts as a failure:" >&2; echo "$skipped" >&2; exit 1; }
}

# verify.sh calls `uvx check-jsonschema` and `uv run --with duckdb`. Fill a private cache with
# exactly the hashed versions of python-tools.txt, then forbid uv the network.
python_tools() {
  export UV_CACHE_DIR=$WORK/uv-cache
  UV_PYTHON=$(command -v python3)
  export UV_PYTHON UV_PYTHON_DOWNLOADS=never
  uv venv --quiet "$WORK/venv"
  uv pip install --quiet --python "$WORK/venv/bin/python" --require-hashes -r "$HERE/python-tools.txt"
  export UV_OFFLINE=1
}

case ${1-} in
  root)
    cargo fmt --all --check
    # The release build is --locked: a stale Cargo.lock has to fail before the tag does.
    cargo metadata --locked --format-version 1 >/dev/null
    cargo clippy --all-targets --all-features -- -D warnings
    cargo test --all --no-fail-fast
    ;;
  laravel-rust)
    cd adapters/laravel-rust
    cargo fmt --all --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked --no-fail-fast
    ;;
  php)
    cd adapters/laravel-php
    composer install --no-interaction --no-progress
    ./vendor/bin/pest
    # The lock file has Laravel 12. The same suite on Laravel 13, in a copy, so nothing here changes.
    mkdir "$WORK/l13"
    tar -C "$ROOT" --exclude=.git --exclude=target --exclude=vendor --exclude=node_modules --exclude=.worktrees -cf - . | tar -C "$WORK/l13" -xf -
    cd "$WORK/l13/adapters/laravel-php"
    composer config --unset platform.php
    composer update --no-interaction --no-progress -W --with "laravel/framework:^13.0" --with "orchestra/testbench:^11.0"
    ./vendor/bin/pest
    ;;
  go)
    cd adapters/go
    go version
    go test -race ./...
    ;;
  supply-chain)
    of=${2:-all}
    case $of in php|rust|go|all) ;; *) echo "supply-chain takes php, rust or go" >&2; exit 2 ;; esac
    for_it() { [ "$of" = all ] || [ "$of" = "$1" ]; }
    # govulncheck can only read a module with the Go that the module asks for, both to build it and
    # as the `go` it finds when it runs. The version is pinned; the Go checksum database verifies
    # the download.
    if for_it go; then
      goroot=$(cd adapters/go && go env GOROOT)
      PATH=$goroot/bin:$PATH GOTOOLCHAIN=local GOBIN=$WORK/bin go install golang.org/x/vuln/cmd/govulncheck@v1.11.0
    fi
    # Every audit runs, so that one run reports everything.
    failed=''
    audit() {
      echo "== $1: ${*:2}"
      (cd "$1" && "${@:2}") || failed="$failed [$1: ${*:2}]"
    }
    if for_it php; then
      audit . cargo audit
      audit . cargo deny check
      audit adapters/laravel-php composer audit --locked --no-interaction
      audit examples/laravel-demo composer audit --locked --no-interaction
      # A release must be able to write its notices: found out here, not at the tag.
      audit . bash scripts/release/notices.sh "$WORK/notices.txt"
    fi
    if for_it rust; then
      audit adapters/laravel-rust cargo audit
      audit adapters/laravel-rust cargo deny check
    fi
    ! for_it go || audit adapters/go env PATH="$goroot/bin:$PATH" GOTOOLCHAIN=local "$WORK/bin/govulncheck" ./...
    [ -z "$failed" ] || { echo "gates: failed:$failed" >&2; exit 1; }
    ;;
  checks)
    python_tools
    verify 0,4,6,7
    ;;
  cross)
    verify 0,5,8,9,11 '^$' all
    bash scripts/adapters_real_engine.sh
    # Each suite must still be able to fail.
    bash scripts/tests/cross_adapter_can_fail.sh
    bash scripts/tests/daemon_kill_can_fail.sh
    bash scripts/tests/crash_recovery_can_fail.sh
    bash scripts/tests/concurrency_can_fail.sh
    ;;
  oracle)
    python_tools
    # Check 3 runs only when an engine binary is there.
    cargo build -q -p astrolab-engine
    verify 0,3
    ;;
  lint)
    actionlint .github/workflows/*.yml
    shellcheck "$HERE"/*.sh "$HERE/../../install.sh"
    bash "$HERE/check-drift.sh"
    for test in "$HERE"/test-*.sh; do bash "$test"; done
    ;;
  *)
    echo "usage: gates.sh root|laravel-rust|php|go|supply-chain|checks|cross|oracle|lint" >&2
    exit 2
    ;;
esac
