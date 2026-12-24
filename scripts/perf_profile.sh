#!/usr/bin/env bash
# Where the time of the two target queries of check 10 goes: `perf record` of a release engine with
# line tables and frame pointers (DWARF unwinding loses most stacks of this binary), split into stages by scripts/perf_profile.py.
# For a throwaway Linux machine with perf and sudo. Run scripts/perf.sh first (it builds the
# generator), then this from the repository root. Smaller data than check 10; the wall time per
# event is printed so it can be compared.
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$ROOT"
CARGO_TARGET_DIR=$ROOT/target/prof CARGO_PROFILE_RELEASE_DEBUG=line-tables-only \
  CARGO_PROFILE_RELEASE_STRIP=false \
  RUSTFLAGS="-C force-frame-pointers=yes" \
  cargo build --release -q -p astrolab-engine
ENGINE=$ROOT/target/prof/release/astrolab
GENERATE=$ROOT/target/release/examples/generate
DATA=$ROOT/target/perf-data/profile
END=2026-12-20T00:00:00Z
EVENTS=1000000
sudo -n sysctl -qw kernel.perf_event_paranoid=1 kernel.kptr_restrict=0
rm -rf "$DATA/events" "$DATA/nginx-work"
mkdir -p "$DATA/events/storage/astrolab/events/raw" "$DATA/logs" "$DATA/nginx-work"

# 1 M events over 3 days: the same events per day, so the same parts, as 10 M over 30 days.
"$GENERATE" events --count $EVENTS --days 3 --seed 7 --end $END --out "$DATA/whole.ndjson"
awk -v root="$DATA/events/storage/astrolab/events/raw" '{
  match($0, /"ts":"/); day = substr($0, RSTART + 6, 10)
  if (day != last) { dir = root "/dt=" day; system("mkdir -p " dir); last = day }
  print > (dir "/events-gen.ndjson") }' "$DATA/whole.ndjson"
rm "$DATA/whole.ndjson"
[ -f "$DATA/logs/access.log" ] ||
  "$GENERATE" nginx --bytes 536870912 --seed 7 --end $END --out "$DATA/logs/access.log"

limits='[limits]
timeout_ms = 1800000
max_distinct_states = 100000000
max_memory_mb = 1536'
echo "$limits" >"$DATA/events/astrolab.toml"
{ echo "$limits"
  sed -n '/^\[sources.nginx\]/,/^\[sources.app_log\]/p' core/src/default_sources.toml |
    sed '$d' | sed "s|\"/var/log/nginx\"|\"$DATA/logs\"|"; } >"$DATA/nginx-work/astrolab.toml"
cat >"$DATA/events/spec.json" <<J
{"spec_version":"1.0","source":{"kind":"events"},
 "time":{"from":"2026-12-17T00:00:00Z","to":"$END","bucket":"day","timezone":"UTC"},
 "query":{"kind":"aggregate","events":["order_paid"],
  "select":[{"as":"amount_sum","fn":"sum","field":"amount"}],"group_by":[{"field":"city"}]}}
J
cat >"$DATA/nginx-work/spec.json" <<J
{"spec_version":"1.0","source":{"kind":"logs","name":"nginx"},
 "time":{"from":"2026-12-13T00:00:00Z","to":"$END"},
 "query":{"kind":"aggregate","select":[{"as":"p95_request_time","fn":"quantile","field":"request_time","q":0.95},
  {"as":"requests","fn":"count"}],"group_by":[{"field":"endpoint"}],
  "order_by":[{"key":"p95_request_time","dir":"desc"}],"limit":10}}
J
(cd "$DATA/events" && "$ENGINE" compact >/dev/null)
LINES=$(wc -l <"$DATA/logs/access.log")

profile() {
  local name=$1 count=$2 start end
  cd "$DATA/$name"
  "$ENGINE" query <spec.json >/dev/null # warm the file cache
  start=$(date +%s.%N)
  "$ENGINE" query <spec.json >/dev/null
  end=$(date +%s.%N)
  perf record -q -e cpu-clock -F 997 --call-graph=fp -o perf.data -- \
    "$ENGINE" query <spec.json >/dev/null 2>&1
  echo "== $name"
  perf script --inline -i perf.data 2>/dev/null >stacks.txt
  python3 -I "$ROOT/scripts/perf_profile.py" "$count" "$(echo "$end - $start" | bc)" <stacks.txt
  cd "$ROOT"
}
profile events $EVENTS
profile nginx-work "$LINES"
