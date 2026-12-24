#!/usr/bin/env bash
# Walks docs/TRY-IT.md with the REAL engine: install, doctor, seed, dashboard, compaction, failure,
# recovery, daemon, prune. Usage: scripts/demo_e2e.sh path/to/astrolab   (needs PHP, Composer and public/build).
# It deletes and recreates the demo's storage/astrolab and storage/app/nginx.
set -uo pipefail
BIN=$(realpath "${1:?path to the engine binary}")
cd "$(dirname "$0")/../examples/laravel-demo" || exit 2
PORT=${PORT:-18765}; URL=http://127.0.0.1:$PORT/demo; TMP=$(mktemp -d); FAILS=0; PIDS=()
cleanup() { for p in "${PIDS[@]}"; do pkill -P "$p" 2>/dev/null; kill "$p" 2>/dev/null; done; rm -rf "$TMP"; }
trap cleanup EXIT
check() { # name, condition result, detail
  if [ "$2" = 0 ]; then echo "PASS $1 ${3:-}"; else echo "FAIL $1 ${3:-}"; FAILS=$((FAILS + 1)); fi; }
eq() { [ "$2" = "$3" ]; check "$1" $? "got '$2' want '$3'"; }

[ -f public/build/manifest.json ] || { echo "FAIL no public/build: run npm ci && npm run build in examples/laravel-demo first"; exit 1; }
composer install --quiet --no-interaction || { echo "FAIL composer install"; exit 1; }
[ -f .env ] || cp .env.example .env
sed -i 's/^ASTROLAB_MODE=.*/ASTROLAB_MODE=cli/' .env
grep -q '^APP_KEY=base64' .env || php artisan key:generate --quiet
rm -rf storage/astrolab storage/app/nginx; : > storage/logs/laravel.log
mkdir -p storage/astrolab/bin && cp "$BIN" storage/astrolab/bin/astrolab

php artisan astrolab:install --no-publish >"$TMP/install" 2>&1; check install $? "$(tail -2 "$TMP/install" | tr -s ' \n' ' ')"
php artisan demo:seed >"$TMP/seed" 2>&1; check demo:seed $?; cat "$TMP/seed"
php artisan demo:nginx >"$TMP/nginx" 2>&1; check demo:nginx $?
php artisan astrolab:doctor >"$TMP/doctor" 2>&1; check "doctor has no failures" $?; grep -iE 'warn|fail' "$TMP/doctor"
php artisan demo:seed >/dev/null 2>&1; [ $? != 0 ]; check "a second seed is refused" $?

# The seeder's own totals against the engine's.
SEED_NUMBERS=$(tr -d ',.' <"$TMP/seed" | grep -oE '[0-9]+' | tr '\n' ' ')
TOTALS=$(php artisan tinker --execute='$r = Astrolab\Facades\Astrolab::report("daily-revenue")->lastDays(120)->get()->rows; echo $r->sum("orders"), " ", $r->sum("revenue");' 2>&1 | tail -1)
echo "engine totals: $TOTALS; numbers printed by demo:seed: $SEED_NUMBERS"
for n in $TOTALS; do case " $SEED_NUMBERS " in *" $n "*) check "total $n printed by the seeder" 0;; *) check "total $n printed by the seeder" 1;; esac; done

# track() with no properties and with an unlisted one, through PHP to disk and back.
# An absolute window: a relative one ends at the last full minute (decision A8), just before them.
eq "event with no properties, and a free property" "$(php artisan tinker --execute='use Astrolab\Facades\Astrolab; Astrolab::track("e2e_ping"); Astrolab::track("e2e_ping", ["coupon" => "X"]); Astrolab::flush(); $n = fn ($q) => $q->count()->between(now()->subHour(), now()->addHour())->get()->rows->first()["count"]; echo $n(Astrolab::events("e2e_ping")), "/", $n(Astrolab::events("e2e_ping")->where("coupon", "X"));' 2>&1 | tail -1)" "2/1"

panel() { # name -> JSON of one deferred panel, as the browser asks for it
  curl -s -m 60 -H 'X-Inertia: true' -H "X-Inertia-Version: $VER" -H 'X-Inertia-Partial-Component: Dashboard' \
    -H "X-Inertia-Partial-Data: $1" "$URL"; }
field() { php -r '$v = json_decode(stream_get_contents(STDIN), true)["props"] ?? []; foreach (explode(".", $argv[1]) as $k) { $v = $v[$k] ?? null; } echo is_array($v) ? json_encode($v) : $v;' "$1"; }
panels() { # label
  local want
  for p in revenue:ok funnel:ok endpoints:ok retention:ok; do
    want=${p#*:}; panel "${p%:*}" >"$TMP/${p%:*}.json"; eq "$1: ${p%:*}" "$(field "${p%:*}.status" <"$TMP/${p%:*}.json")" "$want"; done; }

php artisan serve --host=127.0.0.1 --port="$PORT" >"$TMP/serve" 2>&1 & PIDS+=($!)
for _ in $(seq 50); do curl -s -o "$TMP/page" "$URL" && break; sleep 0.2; done
eq "page answers" "$(curl -s -o "$TMP/page" -w '%{http_code}' "$URL")" 200
# The package's own dashboard, on the same data.
for p in '?range=90d' /reports '/reports/daily-revenue?range=90d' '/reports/checkout-funnel?range=90d' '/reports/weekly-retention?range=90d' /logs/nginx /health; do
  eq "dashboard $p" "$(curl -s -o "$TMP/own" -w '%{http_code}' "${URL%/demo}/astrolab$p")" 200
  ! grep -q 'class="problem"' "$TMP/own"; check "dashboard $p shows no problem" $?; done
VER=$(php -r 'preg_match("/\"version\":\"([^\"]*)\"/", html_entity_decode(file_get_contents($argv[1])), $m); echo $m[1] ?? "";' "$TMP/page")
panels cli
echo "revenue: $(field revenue.total <"$TMP/revenue.json") from $(field revenue.orders <"$TMP/revenue.json") orders"
echo "funnel: $(field funnel.steps <"$TMP/funnel.json")"
echo "endpoints: $(field endpoints <"$TMP/endpoints.json" | cut -c1-600)"
echo "retention: $(field retention <"$TMP/retention.json")"
grep -qE '"returned":[1-9]' "$TMP/retention.json"; check "retention has customers who came back" $?
[ "$(field endpoints <"$TMP/endpoints.json" | grep -oE '/[a-z/]+callback' | tr -d '\\' | head -1)" = /api/payments/callback ] || grep -q callback "$TMP/endpoints.json"; check "payment callback is among the slowest" $?
A=$(field revenue.total.minor <"$TMP/revenue.json"); eq "reload does not change revenue" "$(panel revenue | field revenue.total.minor)" "$A"

# Compaction must not change any panel.
answers() { for p in revenue funnel retention; do panel $p | field $p; echo; done; }
compact() { # label, expected text
  php artisan astrolab:compact >"$TMP/compact" 2>&1; check "$1: exit code" $?
  grep -qE "$2" "$TMP/compact"; check "$1" $? "$(tr -s ' \n' ' ' <"$TMP/compact")"; }
answers >"$TMP/before"; grep -q minor "$TMP/before" && grep -q identities "$TMP/before"; check "answers before compaction" $?
compact "cli: compact" 'Compacted [1-9][0-9]* raw files? into [1-9][0-9]* parts?'
[ -n "$(find storage/astrolab/events/parquet -name '*.parquet' -print -quit)" ]; check "parts are on disk" $?
answers >"$TMP/after"; cmp "$TMP/before" "$TMP/after"; check "cli: compaction changes no answer" $?
compact "cli: compact again" 'Nothing to compact'

mv storage/astrolab/bin/astrolab "$TMP/engine"
for p in revenue retention; do panel $p | grep -q engine_unavailable; check "engine gone: $p says engine_unavailable" $?; done
mv "$TMP/engine" storage/astrolab/bin/astrolab
eq "engine back: revenue recovers" "$(panel revenue | field revenue.total.minor)" "$A"

export ASTROLAB_MODE=daemon ASTROLAB_SOCKET="$TMP/a.sock"
php artisan astrolab:install --engine-config >/dev/null 2>&1; check "engine config for the daemon" $?
php artisan astrolab:daemon >"$TMP/daemon" 2>&1 & PIDS+=($!)
for _ in $(seq 100); do [ -S "$TMP/a.sock" ] && break; sleep 0.1; done
PORT=$((PORT + 1)); URL=http://127.0.0.1:$PORT/demo
php artisan serve --no-reload --host=127.0.0.1 --port="$PORT" >"$TMP/serve2" 2>&1 & PIDS+=($!)
for _ in $(seq 50); do curl -s -o /dev/null "$URL" && break; sleep 0.2; done
panels daemon
eq "daemon and cli agree on revenue" "$(field revenue.total.minor <"$TMP/revenue.json")" "$A"
php artisan tinker --execute='Astrolab\Facades\Astrolab::track("e2e_ping"); Astrolab\Facades\Astrolab::flush();' >/dev/null 2>&1
compact "daemon: compact" 'Compacted 1 raw file into 1 part \(1 row\)'
answers >"$TMP/after"; cmp "$TMP/before" "$TMP/after"; check "daemon: compaction changes no answer" $?

# Prune: the seed reaches back months and raw files are kept 14 days, so there is much to delete.
raw_files() { find storage/astrolab/events/raw -name '*.ndjson' | wc -l; }
prune() { # label, expected exit code, expected text, arguments
  local label=$1 want=$2 text=$3; shift 3
  php artisan astrolab:prune "$@" >"$TMP/prune" 2>&1; eq "$label: exit code" $? "$want"
  tr -s ' \n' ' ' <"$TMP/prune" | grep -qE "$text"; check "$label" $? "$(tr -s ' \n' ' ' <"$TMP/prune" | cut -c1-300)"; }
RAW=$(raw_files); TOML=storage/astrolab/astrolab.toml
for mode in cli daemon; do
  ASTROLAB_MODE=$mode prune "$mode: prune --dry-run" 0 'Dry run: nothing was deleted.*Would delete [1-9][0-9]* raw files' --dry-run
  eq "$mode: a dry run deletes nothing" "$(raw_files)" "$RAW"; done
cp "$TOML" "$TMP/toml"; sed -i -E 's/^(retention_days_raw *= *)14$/\115/' "$TOML"; ! cmp -s "$TOML" "$TMP/toml"; check "the engine is given another retention" $?
ASTROLAB_MODE=cli prune "cli: prune by another retention is refused" 1 'Nothing was deleted.*retention differs'
eq "a refused prune deletes nothing" "$(raw_files)" "$RAW"
cp "$TMP/toml" "$TOML"
prune "daemon: prune" 0 'Deleted [1-9][0-9]* raw files'
[ "$(raw_files)" -lt "$RAW" ]; check "raw files are gone" $? "$RAW before, $(raw_files) after"
answers >"$TMP/after"; cmp "$TMP/before" "$TMP/after"; check "prune changes no answer" $?
ASTROLAB_MODE=cli prune "cli: prune again" 0 'Nothing to prune'

echo "application log:"; grep -oE '(ERROR|WARNING): .{0,160}' storage/logs/laravel.log | sort | uniq -c | head
[ "$FAILS" = 0 ] && echo "DEMO E2E: OK" || { echo "DEMO E2E: $FAILS FAILED"; tail -n 5 "$TMP/daemon" "$TMP/serve2"; exit 1; }
