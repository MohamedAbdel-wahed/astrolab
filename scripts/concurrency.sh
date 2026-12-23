#!/usr/bin/env bash
# Check 9 of docs/verification.md: 50 writers ingest through the CLI and the daemon while queries
# and compactions run.
#
#   compaction_locked_*           of two simultaneous compactions, exactly one is refused
#   compaction_takes_no_query_slot  with one query slot, a daemon query is answered during a
#                                 daemon compaction
#   queries_valid                 every answer holds at least what was acknowledged before it,
#                                 at most what was sent, and counts nothing twice
#   writers_no_loss_no_duplicate  every event stored exactly once, no corrupted line
#   seq_unique_increasing         per writer id, ingest_seq never repeats and grows in each log
#   final_totals                  after a last compaction, exact totals and no orphan
#
# Environment: ENGINE_WRAPPER (scripts/tests/concurrency_can_fail.sh breaks a guarantee with it).
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd) || exit 2
cd "$ROOT" || exit 2

# Under /tmp whatever TMPDIR says: a Unix socket path has about 100 bytes.
WORK=$(mktemp -d /tmp/ast-cc.XXXXXX) || exit 2
DRIVER=''
cleanup() {
  [ -n "$DRIVER" ] && kill "$DRIVER" 2>/dev/null
  # Every engine this script starts has $WORK in its command line.
  pkill -KILL -f -- "$WORK" 2>/dev/null
  wait 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# shellcheck source=cross_adapter/lib.sh
. scripts/cross_adapter/lib.sh
need cargo python3 pgrep pkill timeout
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
cargo build -q -p astrolab-engine --target-dir "$TARGET" || die "cargo build of the engine"
[ -x "$TARGET/debug/astrolab" ] || die "no engine binary at target/debug/astrolab"

ENGINE=$TARGET/debug/astrolab timeout -k 10 600 python3 -B scripts/crash/concurrency.py "$WORK" &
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
