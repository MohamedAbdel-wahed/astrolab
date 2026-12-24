#!/usr/bin/env bash
# Fails when scripts/verify.sh has a gate that CI does not run. gates.sh repeats the commands of
# verify.sh check 1 so that they can run as parallel jobs; this is what keeps the two together.
# Usage: check-drift.sh [verify.sh [gates.sh [composer.json]]]
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
VERIFY=${1:-$ROOT/scripts/verify.sh}
GATES=${2:-$ROOT/scripts/release/gates.sh}
COMPOSER=${3:-$ROOT/adapters/laravel-php/composer.json}
status=0
drift() { echo "check-drift: $*" >&2; status=1; }

# The command lines of a stretch of shell: comments and result messages removed.
commands() {
  grep -v '^[[:space:]]*#' | sed -E 's/(record|echo|die) ".*$//' |
    grep -oE '(\b(cargo|go|composer|php|npm|uv|uvx) [a-z][^>;&|)"\\]*|\./vendor/bin/[a-z]+[^>;&|)"\\]*)' |
    grep -vE '^go version' | sed -E 's/[[:space:]]+$//' | sort -u
}

gate1=$(sed -n '/^check1() {/,/^}/p' "$VERIFY")
[ -n "$gate1" ] || drift "no check1 in verify.sh"
want=$(commands <<<"$gate1")
[ -n "$want" ] || drift "no commands found in check1"
have=$(commands <"$GATES")
while IFS= read -r command; do
  grep -qxF -- "$command" <<<"$have" || drift "gates.sh does not run: $command"
done <<<"$want"

for file in "$VERIFY" "$GATES"; do
  grep -qE '^[^#]*bash scripts/adapters_real_engine\.sh' "$file" || drift "$file does not run the adapters over the real engine"
done

# A new part of check 1, or a new check, must be placed in a job.
ids=$(grep -oE 'record "1[a-z]' <<<"$gate1" | grep -oE '1[a-z]' | sort -u | tr '\n' ' ')
[ "$ids" = "1a 1b 1c 1d 1e 1f 1g 1h 1i 1j " ] || drift "check 1 now has the parts: $ids"
grep -qE '^[[:space:]]*for i in 0 1 2 3 4 5 6 7 8 9 10 11; do$' "$VERIFY" || drift "the list of checks changed"

# The PHP job runs the lock file, which covers Laravel 12, and then Laravel 13.
other=$(grep -E '"illuminate/' "$COMPOSER" | grep -vE '"\^12\.0 \|\| \^13\.0",?$' || true)
[ -z "$other" ] || drift "composer.json allows another Laravel; add it to the php group of gates.sh"
exit $status
