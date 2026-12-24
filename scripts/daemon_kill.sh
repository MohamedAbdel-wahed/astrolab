#!/usr/bin/env bash
# Check 11 of docs/verification.md: the real daemon is SIGKILLed in the middle of a request.
#
# For Laravel PHP and Laravel Go:
#   auto mode, query     falls back to the engine binary once and returns exactly the right rows
#   daemon mode, query   the typed engine_unavailable error, and the binary is never run
#   auto mode, no binary the typed engine_unavailable error
#   stale socket         the file the killed daemon left does not stop a new daemon
#   ingest, mid-request  the batch is never sent a second time; the caller gets engine_unavailable
#   ingest, stale socket nothing was delivered, so the binary receives the batch exactly once
# Laravel Rust runs the core in-process and has no daemon.
#
# Environment: AST_FOR (php or go: only that one), DK_EVENTS (size of the generated input), DK_AUTO_MODE (what "auto mode" is
# configured as; scripts/tests/daemon_kill_can_fail.sh disables the fallback with it).
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd) || exit 2
cd "$ROOT" || exit 2

# Under /tmp whatever TMPDIR says: a Unix socket path has about 100 bytes.
WORK=$(mktemp -d /tmp/ast-dk.XXXXXX) || exit 2
DAEMON='' CLIENT=''
cleanup() {
  [ -n "$CLIENT" ] && kill "$CLIENT" 2>/dev/null
  [ -n "$DAEMON" ] && kill -KILL "$DAEMON" 2>/dev/null
  # Every process this script starts has $WORK in its command line or is one of the two above.
  pkill -KILL -f -- "$WORK" 2>/dev/null
  wait 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# shellcheck source=cross_adapter/lib.sh
. scripts/cross_adapter/lib.sh
build_common
need pgrep pkill awk

EVENTS=${DK_EVENTS:-400000}
case ${AST_FOR:-all} in all) ADAPTERS=(php go) ;; *) ADAPTERS=("$AST_FOR") ;; esac
EXPECTED_CASES=$((6 * ${#ADAPTERS[@]}))
CASES=0 FAILED=0
SOCKET=$WORK/a.sock
DATA=$WORK/storage/events/raw/dt=2026-11-10
mkdir -p "$DATA"

cat >"$WORK/astrolab.toml" <<TOML
[engine]
socket = "$SOCKET"

[storage]
root = "$WORK/storage"
export_dir = "$WORK/storage/exports"

[limits]
timeout_ms = 60000

[sources.events]
kind = "events"
queryable = []
on_invalid_money = "error"

[sources.events.money.amount]
currency = "EGP"
scale = 2
TOML

# A large input, so a query takes long enough to be caught, and the rows it must give.
awk -v n="$EVENTS" -v out="$DATA/big.ndjson" 'BEGIN {
  for (i = 0; i < n; i++) {
    c = i % 5; a = i % 7 + 1; count[c]++; sum[c] += a
    printf "{\"ts\":\"2026-11-10T%02d:%02d:%02dZ\",\"event\":\"order_paid\",\"user_id\":\"u%d\",\"city\":\"C%d\",\"amount\":%d}\n", int(i / 3600) % 24, int(i / 60) % 60, i % 60, i % 1000, c, a > out
  }
  printf "{\"rows\":["
  for (c = 0; c < 5; c++) printf "%s{\"city\":\"C%d\",\"n\":%d,\"amount_sum\":\"%d\"}", (c ? "," : ""), c, count[c], sum[c]
  print "]}"
}' >"$WORK/expected.raw" || die "cannot generate the input"
python3 scripts/cross_adapter/canon.py <"$WORK/expected.raw" >"$WORK/expected.json" || die "cannot write the expected rows"

# The adapters' engine binary: records each run, then is the real engine.
cat >"$WORK/engine" <<WRAPPER
#!/bin/sh
echo "\$1" >>"$WORK/cli.log"
exec "$ENGINE" "\$@"
WRAPPER
chmod +x "$WORK/engine"
export CA_CONFIG=$WORK/astrolab.toml CA_SOCKET=$SOCKET

cli_runs() { grep -cx -- "$1" "$WORK/cli.log" 2>/dev/null || true; }

start_daemon() {
  local i
  : >"$WORK/daemon.log"
  "$ENGINE" daemon --config "$WORK/astrolab.toml" >/dev/null 2>"$WORK/daemon.log" &
  DAEMON=$!
  for ((i = 0; i < 200; i++)); do
    grep -q listening "$WORK/daemon.log" && return 0
    kill -0 "$DAEMON" 2>/dev/null || break
    sleep 0.05
  done
  echo "    daemon did not start: $(head -c 400 "$WORK/daemon.log")"
  DAEMON=''
  return 1
}

kill_daemon() {
  [ -n "$DAEMON" ] || return 0
  kill -KILL "$DAEMON" 2>/dev/null
  wait "$DAEMON" 2>/dev/null
  DAEMON=''
}

# start_client <php|go> <mode> <binary> <op> [argument]: in the background, never longer than 90 s.
start_client() {
  local adapter=$1 mode=$2 binary=$3
  shift 3
  : >"$WORK/cli.log"
  local -a command
  if [ "$adapter" = php ]; then command=(php "$PHP_HELPER" "$@"); else command=("$GO_HELPER" "$@"); fi
  CA_MODE=$mode CA_BINARY=$binary timeout -k 5 90 "${command[@]}" >"$WORK/out" 2>"$WORK/err" &
  CLIENT=$!
}

# Waits for the client; its status is 124 when it hung.
finish_client() {
  wait "$CLIENT"
  local status=$?
  CLIENT=''
  if [ "$status" -ne 0 ] || [ ! -s "$WORK/out" ]; then
    echo "    client status $status (124 = hung): $(head -c 400 "$WORK/out") $(head -c 600 "$WORK/err")"
    return 1
  fi
}

# Kills the daemon while it has the input file open and before it has logged an answer.
kill_mid_query() {
  local i
  for ((i = 0; i < 3000; i++)); do
    if ls -l "/proc/$DAEMON/fd" 2>/dev/null | grep -q big.ndjson; then
      kill -STOP "$DAEMON"
      if ls -l "/proc/$DAEMON/fd" 2>/dev/null | grep -q big.ndjson && ! grep -q 'op=query' "$WORK/daemon.log"; then
        kill_daemon
        return 0
      fi
      break
    fi
    kill -0 "$CLIENT" 2>/dev/null || break
    sleep 0.01
  done
  echo "    the daemon was never caught mid-query (raise DK_EVENTS?)"
  return 1
}

# Kills a stopped daemon once the client's request is waiting on its socket. /proc/net/unix lists
# the path once for the listener and once more for each connection not yet accepted.
kill_mid_request() {
  local i
  for ((i = 0; i < 2000; i++)); do
    if [ "$(grep -c -- " $SOCKET\$" /proc/net/unix)" -ge 2 ]; then
      sleep 0.5 # the client writes its one small frame straight after connecting
      kill -0 "$CLIENT" 2>/dev/null || break
      kill_daemon
      return 0
    fi
    kill -0 "$CLIENT" 2>/dev/null || break
    sleep 0.01
  done
  echo "    the client's request was never seen on the socket"
  return 1
}

# The answer in $WORK/out has exactly the expected rows and came over transport $1.
right_rows() {
  grep -q "\"transport\":\"$1\"" "$WORK/out" || { echo "    not answered over $1: $(head -c 400 "$WORK/out")"; return 1; }
  python3 scripts/cross_adapter/canon.py transport <"$WORK/out" >"$WORK/got.json" || return 1
  cmp -s "$WORK/expected.json" "$WORK/got.json" ||
    { echo "    wrong rows:"; diff "$WORK/expected.json" "$WORK/got.json" | head -20; return 1; }
}

unavailable() {
  grep -qx '{"error":"engine_unavailable"}' "$WORK/out" ||
    { echo "    expected only engine_unavailable, got: $(head -c 400 "$WORK/out")"; return 1; }
}

runs() {
  local got
  got=$(cli_runs "$1")
  [ "$got" = "$2" ] || { echo "    the engine binary ran $1 $got time(s), expected $2"; return 1; }
}

# --- the cases; each returns non-zero on the first thing that did not hold ----------------------

query_auto() {
  start_daemon && start_client "$1" "${DK_AUTO_MODE:-auto}" "$WORK/engine" dk-query &&
    kill_mid_query && finish_client && right_rows cli && runs query 1
}

query_daemon_only() {
  start_daemon && start_client "$1" daemon "$WORK/engine" dk-query &&
    kill_mid_query && finish_client && unavailable && runs query 0
}

query_no_binary() {
  start_daemon && start_client "$1" auto "$WORK/no-such-binary" dk-query &&
    kill_mid_query && finish_client && unavailable
}

stale_socket() {
  start_daemon || return 1
  kill_daemon
  [ -S "$SOCKET" ] || { echo "    the killed daemon left no socket file: nothing was tested"; return 1; }
  start_daemon && start_client "$1" daemon "$WORK/engine" dk-query && finish_client &&
    right_rows socket && runs query 0
}

stored() { grep -rhF -- "\"$1\"" "$WORK/storage" 2>/dev/null | grep -c . || true; }

reports_unavailable() {
  local pattern
  if [ "$1" = php ]; then pattern='batch dropped: engine_unavailable'; else pattern='"error":"engine_unavailable"'; fi
  grep -q "$pattern" "$WORK/out" ||
    { echo "    the caller was not told engine_unavailable: $(head -c 400 "$WORK/out")"; return 1; }
}

ingest_mid_request() {
  local marker="midrequest$1"
  start_daemon || return 1
  kill -STOP "$DAEMON"
  start_client "$1" auto "$WORK/engine" dk-ingest "$marker" && kill_mid_request && finish_client &&
    reports_unavailable "$1" && runs ingest 0 || return 1
  [ "$(stored "$marker")" -le 1 ] || { echo "    the batch is stored $(stored "$marker") times"; return 1; }
}

ingest_stale_socket() {
  local marker="stalesocket$1"
  start_daemon || return 1
  kill_daemon
  [ -S "$SOCKET" ] || { echo "    no stale socket"; return 1; }
  start_client "$1" auto "$WORK/engine" dk-ingest "$marker" && finish_client && runs ingest 1 || return 1
  if grep -q engine_unavailable "$WORK/out"; then echo "    reported a failure: $(cat "$WORK/out")"; return 1; fi
  [ "$(stored "$marker")" = 1 ] || { echo "    the batch is stored $(stored "$marker") times, not once"; return 1; }
}

for adapter in "${ADAPTERS[@]}"; do
  for case in query_auto query_daemon_only query_no_binary stale_socket ingest_mid_request ingest_stale_socket; do
    CASES=$((CASES + 1))
    rm -f "$SOCKET"
    if "$case" "$adapter"; then
      echo "PASS $adapter $case"
    else
      echo "FAIL $adapter $case"
      FAILED=$((FAILED + 1))
    fi
    [ -n "$CLIENT" ] && { kill "$CLIENT" 2>/dev/null; wait "$CLIENT" 2>/dev/null; CLIENT=''; }
    kill_daemon
  done
done

# Nothing may be left running.
if pgrep -f -- "$WORK" >/dev/null; then
  echo "FAIL processes left behind:"
  pgrep -af -- "$WORK" | head
  FAILED=$((FAILED + 1))
fi

echo
echo "cases $CASES/$EXPECTED_CASES, failures $FAILED"
[ "$CASES" -eq "$EXPECTED_CASES" ] || die "fewer or more cases ran than expected"
[ "$FAILED" -eq 0 ] || die "$FAILED case(s) failed"
echo "OK: the daemon can die at any point"
