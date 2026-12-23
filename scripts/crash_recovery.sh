#!/usr/bin/env bash
# Check 8 of docs/verification.md: the real engine is killed with SIGKILL while it compacts,
# prunes and ingests, and nothing may be lost or counted twice.
#
#   compact_kill9          at least 40 kills that hit a running compaction, ingest in between;
#                          after each, a query (CLI or daemon) gives exactly the right totals
#   final_state            a clean compact: exact totals, no orphan, a second compact does nothing
#   prune_kill9            at least 30 kills that hit a running prune, at least 4 each after the
#                          raw commit, between raw unlinks, after the parts commit and between
#                          part unlinks; after each, uncompacted events are still there and every
#                          query is exact inside the retention; a last prune finishes the job
#   ingest_kill9           acknowledged events are kept, none is stored twice
#   ingest_torn_line       a write cut off mid-line is skipped once and breaks nothing after it
#   daemon_unacknowledged  the daemon stores a batch and dies before replying: PHP and Go report
#                          engine_unavailable and do not send it again
# `aggregate` is not implemented yet, so it is not killed here.
#
# Environment: ENGINE_WRAPPER (scripts/tests/crash_recovery_can_fail.sh breaks a guarantee with it).
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd) || exit 2
cd "$ROOT" || exit 2

# Under /tmp whatever TMPDIR says: a Unix socket path has about 100 bytes.
WORK=$(mktemp -d /tmp/ast-cr.XXXXXX) || exit 2
DRIVER=''
cleanup() {
  [ -n "$DRIVER" ] && kill "$DRIVER" 2>/dev/null
  # Every engine and helper this script starts has $WORK in its command line.
  pkill -KILL -f -- "$WORK" 2>/dev/null
  wait 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# shellcheck source=cross_adapter/lib.sh
. scripts/cross_adapter/lib.sh
build_common
need python3 pgrep pkill

ENGINE=$ENGINE timeout -k 10 600 python3 -B scripts/crash/recovery.py "$WORK" "$PHP_HELPER" "$GO_HELPER" &
DRIVER=$!
wait "$DRIVER"
status=$?
DRIVER=''

# Nothing may be left running.
if pgrep -f -- "$WORK" >/dev/null; then
  echo "FAIL processes left behind:"
  pgrep -af -- "$WORK" | head
  status=1
fi
exit "$status"
