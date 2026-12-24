#!/usr/bin/env bash
# Runs the tests of the PHP and Go adapters that need a real engine, and that skip without one.
# Usage: adapters_real_engine.sh [engine binary]; without one it builds target/debug/astrolab.
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$ROOT"
engine=${1:-}
if [ -z "$engine" ]; then
  cargo build -q -p astrolab-engine --bin astrolab
  engine=$ROOT/target/debug/astrolab
fi
engine=$(realpath "$engine")
[ -x "$engine" ] || { echo "adapters_real_engine: no engine at $engine" >&2; exit 1; }
# shellcheck source=/dev/null
source "$ROOT/scripts/go-toolchain.sh"

cd "$ROOT/adapters/laravel-php"
[ -x vendor/bin/pest ] || composer install --no-interaction --no-progress
log=$(mktemp)
trap 'rm -f "$log"' EXIT
ASTROLAB_ENGINE_BIN=$engine ./vendor/bin/pest --colors=never tests/Integration tests/Feature/LogViewerEngineTest.php | tee "$log"
# One test asks for a running daemon and skips; anything more means the engine was not used.
! grep -qE '([2-9]|[1-9][0-9]+) skipped' "$log" || { echo "adapters_real_engine: PHP tests were skipped" >&2; exit 1; }

cd "$ROOT/adapters/go"
ASTROLAB_TEST_ENGINE=$engine go test -count=1 ./...
echo "PHP: $(grep -oE '[0-9]+ passed' "$log" | tail -1); Go: ok"
