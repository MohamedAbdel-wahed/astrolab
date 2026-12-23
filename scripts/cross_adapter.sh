#!/usr/bin/env bash
# Check 5 of docs/verification.md: the same input gives the same answer from Laravel PHP, Laravel
# Rust (core in-process) and Laravel Go.
#
#   specs    every document in spec/v1/examples, built with each adapter's own query builder
#   results  every fixture of spec/conformance/manifest.toml plus one with money beyond 2^53
#   daemon   the retention fixtures again, PHP and Go through a running daemon
#   errors   failing queries must give the same stable code
#
# Each adapter is driven by a helper in scripts/cross_adapter/. PHP and Go go through the real
# engine binary; all three read the same astrolab.toml. Canonical JSON means sorted keys with every
# number compared by its literal text.
#
# CA_WRAP_PHP / CA_WRAP_GO / CA_WRAP_RUST name a program that is run with the helper's command line
# as its arguments; scripts/tests/cross_adapter_can_fail.sh uses them to break one adapter.
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd) || exit 2
cd "$ROOT" || exit 2

# Left out of the result comparison, and nothing else is:
#   meta.duration_ms   wall-clock time of that run
# The helpers also leave out what only says how an answer travelled, which the in-process adapter
# does not have: PHP's and Go's meta.transport, meta.fallback_reason and the
# "transport_fallback:" warning.
EXCLUDE=(meta.duration_ms)

EXPECTED_SPECS=8
EXPECTED_RESULTS=15
# The daemon has no frozen clock, so a fixture with `now` is compared through the binary only.
EXPECTED_DAEMON=2
EXPECTED_ERRORS=7

WORK=$(mktemp -d "${TMPDIR:-/tmp}/ast-cross.XXXXXX") || exit 2
DAEMON=''
stop_daemon() {
  [ -n "$DAEMON" ] && kill "$DAEMON" 2>/dev/null && wait "$DAEMON" 2>/dev/null
  DAEMON=''
}
trap 'stop_daemon; rm -rf "$WORK"' EXIT
trap 'exit 130' INT TERM

# shellcheck source=cross_adapter/lib.sh
. scripts/cross_adapter/lib.sh
build_common
cargo build -q --locked --manifest-path scripts/cross_adapter/rust/Cargo.toml --target-dir "$TARGET" ||
  die "cargo build of the Laravel Rust helper"
RUST_HELPER=$TARGET/debug/cross-adapter-rust
[ -x "$RUST_HELPER" ] || die "no Laravel Rust helper binary"

# The engine has --now and the adapters do not, so a frozen clock is added in front of it.
cat >"$WORK/engine" <<WRAPPER
#!/bin/sh
command=\$1
shift
if [ "\$command" = query ]; then exec "$ENGINE" query --now "\$CA_NOW" "\$@"; fi
exec "$ENGINE" "\$command" "\$@"
WRAPPER
chmod +x "$WORK/engine"
export CA_BINARY=$WORK/engine CA_MODE=cli

# helper <php|go|rust> <spec|run> <case>
helper() {
  case $1 in
    php) timeout 60 ${CA_WRAP_PHP:-} php "$PHP_HELPER" "$2" "$3" ;;
    go) timeout 60 ${CA_WRAP_GO:-} "$GO_HELPER" "$2" "$3" ;;
    rust) timeout 60 ${CA_WRAP_RUST:-} "$RUST_HELPER" "$2" "$3" ;;
  esac
}

canon() { "$GO_HELPER" canon "$@"; }

# answer <adapter> <mode> <case> <dir> [canon exclusions]: writes <dir>/<adapter>.json, canonical.
# A helper that fails or says nothing is a failure.
answer() {
  local adapter=$1 mode=$2 name=$3 dir=$4
  shift 4
  if ! helper "$adapter" "$mode" "$name" >"$dir/$adapter.raw" 2>"$dir/$adapter.err" ||
    [ ! -s "$dir/$adapter.raw" ] ||
    ! canon "$@" <"$dir/$adapter.raw" >"$dir/$adapter.json" 2>>"$dir/$adapter.err"; then
    echo "    $adapter gave no answer for $name:"
    head -c 2000 "$dir/$adapter.err" | sed 's/^/      /'
    return 1
  fi
}

show_diff() { diff -u --label "$1" --label "$2" "$3" "$4" | head -40 | sed 's/^/      /'; }

# agree <dir> <suffix>: compares go and rust with php, printing who agreed.
agree() {
  local dir=$1 suffix=$2 other with="php" ok=0
  for other in go rust; do
    if cmp -s "$dir/php$suffix" "$dir/$other$suffix"; then
      with="$with $other"
    else
      ok=1
      show_diff php "$other" "$dir/php$suffix" "$dir/$other$suffix"
    fi
  done
  AGREED=$with
  return $ok
}

# A config with every source the cases name. $1 = directory, $2 = events queryable list,
# $3 = extra TOML appended.
write_config() {
  local dir=$1
  mkdir -p "$dir/storage" "$dir/logs"
  cat >"$dir/astrolab.toml" <<TOML
[storage]
root = "$dir/storage"
export_dir = "$dir/storage/exports"

[sources.events]
kind = "events"
queryable = $2
on_invalid_money = "error"

[sources.events.money.amount]
currency = "EGP"
scale = 2

[sources.nginx]
kind = "logs"
parser = "nginx_combined_request_time"
base_dir = "$dir/logs"
glob = "nginx.log"
timezone = "UTC"
unmatched_endpoint = "(other)"

[[sources.nginx.endpoint_rules]]
match = "/users/:id"
[[sources.nginx.endpoint_rules]]
match = "/orders/:id/items/:item_id"

[sources.auth]
kind = "logs"
parser = "jsonl"
base_dir = "$dir/logs"
glob = "auth.ndjson"

$3
TOML
}

# events <dir> <day> : stdin becomes that day's partition.
events() { mkdir -p "$1/storage/events/raw/dt=$2" && cat >"$1/storage/events/raw/dt=$2/events.ndjson"; }

# day_events <dir> <file>: each line goes to the partition of its `ts`, in order.
day_events() {
  local line day
  while IFS= read -r line; do
    day=${line#*\"ts\":\"}
    mkdir -p "$1/storage/events/raw/dt=${day:0:10}" &&
      printf '%s\n' "$line" >>"$1/storage/events/raw/dt=${day:0:10}/events.ndjson"
  done <"$2"
}

SPECS=0 RESULTS=0 DAEMONS=0 ERRORS=0 FAILED=0
pass() { echo "PASS $1 $2: agreed: $3"; }
fail() {
  echo "FAIL $1 $2: $3"
  FAILED=$((FAILED + 1))
}

echo "== specs =="
write_config "$WORK/specs" '[]' '[security]
source = "auth"'
export CA_CONFIG=$WORK/specs/astrolab.toml CA_SECURITY=auth CA_NOW=2027-01-01T00:00:00Z
for example in spec/v1/examples/*.json; do
  [ -f "$example" ] || die "no examples in spec/v1/examples"
  name=$(basename "$example" .json)
  dir=$WORK/specs/$name
  mkdir -p "$dir"
  SPECS=$((SPECS + 1))
  ok=1
  for adapter in php go rust; do
    if ! answer "$adapter" spec "$name" "$dir" || grep -q '"error"' "$dir/$adapter.json"; then
      cat "$dir/$adapter.json" 2>/dev/null
      ok=0
      continue
    fi
    # Rust's public spec is the core's typed Spec, which writes the schema's defaults out. All
    # three go through the same core types, so only what a document MEANS can differ.
    if ! "$RUST_HELPER" normalise <"$dir/$adapter.raw" >"$dir/$adapter.core" 2>"$dir/$adapter.err" ||
      ! canon <"$dir/$adapter.core" >"$dir/$adapter.meaning"; then
      echo "    the core refused the $adapter spec: $(head -c 500 "$dir/$adapter.err")"
      ok=0
    fi
  done
  if [ "$ok" = 0 ]; then
    fail spec "$name" "an adapter did not produce a valid spec"
    continue
  fi
  # PHP and Go both write plain documents, so those must also be equal exactly as written.
  if ! cmp -s "$dir/php.json" "$dir/go.json"; then
    show_diff php go "$dir/php.json" "$dir/go.json"
    fail spec "$name" "PHP and Go documents differ as written"
  elif agree "$dir" .meaning; then
    note=""
    cmp -s "$dir/php.json" "$dir/rust.json" || note=" (rust writes schema defaults the others omit)"
    pass spec "$name" "$AGREED$note"
  else fail spec "$name" "agreed only: $AGREED"; fi
done

echo "== results =="
# run_result <case> <dir> <expected row count>
run_result() {
  local name=$1 dir=$2 want=$3 adapter got ok=1
  RESULTS=$((RESULTS + 1))
  export CA_CONFIG=$dir/astrolab.toml
  for adapter in php go rust; do
    if ! answer "$adapter" run "$name" "$dir" "${EXCLUDE[@]}"; then
      ok=0
      continue
    fi
    if ! got=$("$GO_HELPER" rows <"$dir/$adapter.json" 2>/dev/null) || [ "$got" != "$want" ]; then
      echo "    $adapter: expected $want rows, got: $(tr -d '\n' <"$dir/$adapter.json" | head -c 600)"
      ok=0
    fi
  done
  if ! agree "$dir" .json; then fail result "$name" "agreed only: $AGREED"
  elif [ "$ok" = 0 ]; then fail result "$name" "wrong or missing rows"
  else pass result "$name" "$AGREED ($want rows)"; fi
}

# run_daemon <case> <dir>: PHP and Go ask a daemon, with no binary to fall back to, and must give
# what run_result saw them and Laravel Rust give.
run_daemon() {
  local name=$1 dir=$2 adapter ok=1 i
  DAEMONS=$((DAEMONS + 1))
  mkdir -p "$dir/daemon"
  # A Unix socket path has about 100 bytes.
  local socket=$WORK/$DAEMONS.sock
  printf '\n[engine]\nsocket = "%s"\n' "$socket" >>"$dir/astrolab.toml"
  "$ENGINE" daemon --config "$dir/astrolab.toml" >/dev/null 2>"$dir/daemon/log" &
  DAEMON=$!
  for ((i = 0; i < 200; i++)); do
    grep -q listening "$dir/daemon/log" && break
    kill -0 "$DAEMON" 2>/dev/null || break
    sleep 0.05
  done
  for adapter in php go; do
    if ! CA_MODE=daemon CA_SOCKET=$socket CA_BINARY=$WORK/no-such-binary \
      answer "$adapter" run "$name" "$dir/daemon" "${EXCLUDE[@]}"; then
      ok=0
    elif ! cmp -s "$dir/rust.json" "$dir/daemon/$adapter.json"; then
      show_diff rust "$adapter over the daemon" "$dir/rust.json" "$dir/daemon/$adapter.json"
      ok=0
    fi
  done
  stop_daemon
  if [ "$ok" = 1 ]; then pass daemon "$name" "php go (daemon) with rust"
  else fail daemon "$name" "the daemon's answer differs"; fi
}

unset CA_SECURITY
MANIFEST=spec/conformance/manifest.toml
# "<path> <now>" per fixture; absolute fixtures get the late instant the conformance runners use.
awk -F'"' '
  /^\[\[fixture\]\]/ { if (path != "") print path, now; path = ""; now = "2027-01-01T00:00:00Z" }
  /^path *=/ { path = $2 }
  /^now *=/ { now = $2 }
  /^\[capabilities\]/ { exit }
  END { if (path != "") print path, now }' "$MANIFEST" >"$WORK/fixtures"
[ -s "$WORK/fixtures" ] || die "no fixtures found in $MANIFEST"
while read -r path now <&3; do
  name=${path#fixtures/}
  source=spec/conformance/$path
  dir=$WORK/results/$name
  write_config "$dir" '[]' ''
  export CA_NOW=$now
  by_day=''
  grep -q '"day_partitions"' "$source/fixture.toml" && by_day=1
  if [ -n "$by_day" ]; then
    day_events "$dir" "$source/input/events.ndjson"
  elif [ -f "$source/input/events.ndjson" ]; then
    day=$(tr -d ' \n' <"$source/expected.json" | grep -o '"effective_window":{"from":"[0-9-]*')
    [ -n "$day" ] || day=$(tr -d ' \n' <"$source/spec.json" | grep -o '"time":{"from":"[0-9-]*')
    events "$dir" "${day##*\"}" <"$source/input/events.ndjson"
  else
    cp "$source"/input/*.log "$dir/logs/" || die "no input for $name"
  fi
  want=$("$GO_HELPER" rows <"$source/expected.json") || die "cannot read $name expected.json"
  run_result "$name" "$dir" "$want"
  if [[ $name == retention-* ]] && ! grep -q '^now *=' "$source/fixture.toml"; then
    run_daemon "$name" "$dir"
  fi
done 3<"$WORK/fixtures"

dir=$WORK/results/money-beyond-2-53
write_config "$dir" '[]' ''
export CA_NOW=2027-01-01T00:00:00Z
events "$dir" 2026-01-01 <<'NDJSON'
{"ts":"2026-01-01T01:00:00Z","event":"order_paid","city":"Cairo","amount":9007199254740993}
{"ts":"2026-01-01T02:00:00Z","event":"order_paid","city":"Cairo","amount":2}
{"ts":"2026-01-01T03:00:00Z","event":"order_paid","city":"Giza","amount":-9223372036854775807}
{"ts":"2026-01-01T04:00:00Z","event":"order_paid","city":"Giza","amount":-1}
NDJSON
run_result money-beyond-2-53 "$dir" 2
# Agreement is not enough for money: the exact strings must be these.
for value in 9007199254740995 -9223372036854775808; do
  grep -q "\"amount_sum\": \"$value\"" "$dir/php.json" ||
    fail result money-beyond-2-53 "amount_sum \"$value\" is not in the answer"
done

echo "== errors =="
# run_error <code> <case> <queryable> <extra TOML> <NDJSON line>...
run_error() {
  local code=$1 name=$2 queryable=$3 extra=$4 dir=$WORK/errors/$2 adapter ok=1
  shift 4
  ERRORS=$((ERRORS + 1))
  write_config "$dir" "$queryable" "$extra"
  printf '%s\n' "$@" | events "$dir" 2026-01-01
  export CA_CONFIG=$dir/astrolab.toml
  printf '{\n "error": "%s"\n}\n' "$code" >"$dir/expected"
  for adapter in php go rust; do
    if ! answer "$adapter" run "$name" "$dir" "${EXCLUDE[@]}"; then
      ok=0
    elif ! cmp -s "$dir/expected" "$dir/$adapter.json"; then
      echo "    $adapter: expected $code, got: $(tr -d '\n' <"$dir/$adapter.json" | head -c 600)"
      ok=0
    fi
  done
  if ! agree "$dir" .json; then fail error "$name" "agreed only: $AGREED"
  elif [ "$ok" = 0 ]; then fail error "$name" "not $code"
  else pass error "$name" "$AGREED ($code)"; fi
}

EVENT='{"ts":"2026-01-01T01:00:00Z","event":"order_paid","city":"Cairo","user_id":"u1","amount":1}'
MAX='{"ts":"2026-01-01T01:00:00Z","event":"order_paid","amount":9223372036854775807}'
run_error source_unknown error-source-unknown '[]' '' "$EVENT"
run_error field_not_allowed error-field-not-allowed '["city"]' '' "$EVENT"
run_error security_not_configured error-security-not-configured '[]' '' "$EVENT"
run_error limit_exceeded error-limit-exceeded '[]' '[limits]
max_rows_scanned = 1' "$EVENT" "$EVENT" "$EVENT"
run_error money_must_be_minor_units error-money-not-minor-units '[]' '' \
  '{"ts":"2026-01-01T01:00:00Z","event":"order_paid","amount":1.5}'
run_error arithmetic_overflow error-arithmetic-overflow '[]' '' "$MAX" "$MAX"
run_error spec_invalid error-bad-timezone '[]' '' "$EVENT"

echo
echo "specs $SPECS/$EXPECTED_SPECS, results $RESULTS/$EXPECTED_RESULTS, daemon $DAEMONS/$EXPECTED_DAEMON, errors $ERRORS/$EXPECTED_ERRORS, failures $FAILED"
[ "$SPECS" -eq "$EXPECTED_SPECS" ] && [ "$RESULTS" -eq "$EXPECTED_RESULTS" ] &&
  [ "$DAEMONS" -eq "$EXPECTED_DAEMON" ] && [ "$ERRORS" -eq "$EXPECTED_ERRORS" ] || die "fewer or more cases ran than expected"
[ "$FAILED" -eq 0 ] || die "$FAILED case(s) disagreed"
echo "OK: PHP, Laravel Rust and Go agree"
