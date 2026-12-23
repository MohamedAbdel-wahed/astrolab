#!/usr/bin/env bash
# Proves scripts/cross_adapter.sh can fail: one run with each adapter broken in one way, by
# altering what that adapter answers, and the script must report all three.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 2
WORK=$(mktemp -d "${TMPDIR:-/tmp}/ast-cross-test.XXXXXX") || exit 2
trap 'rm -rf "$WORK"' EXIT

# breaker <name> <sed expression> [sed expression over the daemon only]: a CA_WRAP_* program.
breaker() {
  printf '#!/usr/bin/env bash\nextra=%q\n[ "$CA_MODE" = daemon ] || extra=\n"$@" | sed -e %q -e "$extra"\n' \
    "${3:-}" "$2" >"$WORK/$1"
  chmod +x "$WORK/$1"
}
# PHP given a different bucket and, over the daemon only, other retention counts; one money string
# and the retention censoring flag altered in Go; another error code from Rust.
breaker php 's/"bucket":"day"/"bucket":"hour"/' 's/"returned":/"returned":1/g'
breaker go 's/"9007199254740995"/"9007199254740994"/;s/"censored":true/"censored":false/g'
breaker rust 's/"source_unknown"/"io_error"/'

if CA_WRAP_PHP=$WORK/php CA_WRAP_GO=$WORK/go CA_WRAP_RUST=$WORK/rust \
  bash scripts/cross_adapter.sh >"$WORK/log" 2>&1; then
  cat "$WORK/log"
  echo "FAIL: cross_adapter.sh passed with three broken adapters"
  exit 1
fi
status=0
for line in 'FAIL spec daily-revenue:' 'FAIL result money-beyond-2-53:' 'FAIL error error-source-unknown:' \
  'FAIL result retention-censored:' 'FAIL daemon retention-first-ever:' \
  'PASS spec funnel-checkout:' 'PASS result funnel-three-step:'; do
  grep -q "^$line" "$WORK/log" || { echo "FAIL: no line \"$line\""; status=1; }
done
grep -E '^(FAIL|specs )' "$WORK/log"
[ "$status" = 0 ] || { cat "$WORK/log"; exit 1; }
echo "OK: cross_adapter.sh reports each breakage"
