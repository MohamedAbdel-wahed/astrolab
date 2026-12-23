#!/usr/bin/env bash
# Runs a built engine against a tiny store: version, doctor, ingest, query, compact, query.
# Usage: smoke.sh <binary> <expected version> [emulator...]
# Needs jq. The emulator (e.g. qemu-aarch64-static) is put in front of the binary.
set -euo pipefail
binary=$(realpath "${1:?binary}")
version=${2:?version}
shift 2
engine=("$@" "$binary")
fail() { echo "smoke: $*" >&2; exit 1; }

chmod +x "$binary"
work=$(mktemp -d "${TMPDIR:-/tmp}/ast-smoke.XXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
# The mode doctor expects; a umask of 002 would make it group-writable.
mkdir -m 0750 storage
cat >astrolab.toml <<TOML
[storage]
root = "$work/storage"
export_dir = "$work/storage/exports"

[sources.events]
kind = "events"
queryable = []
on_invalid_money = "error"

[sources.events.money.amount]
currency = "EGP"
scale = 2
TOML

got=$("${engine[@]}" version --format text)
[ "$got" = "astrolab $version" ] || fail "version printed '$got', expected 'astrolab $version'"
"${engine[@]}" doctor --config astrolab.toml >doctor.txt || { cat doctor.txt; fail "doctor failed"; }

"${engine[@]}" ingest --config astrolab.toml >ingest.json <<'NDJSON'
{"ts":"2026-01-01T09:00:00Z","event":"order_paid","user_id":"u1","properties":{"city":"Cairo","amount":1000}}
{"ts":"2026-01-01T10:00:00Z","event":"order_paid","user_id":"u2","properties":{"city":"Cairo","amount":2500}}
{"ts":"2026-01-01T11:00:00Z","event":"order_paid","user_id":"u3","properties":{"city":"Alex","amount":300}}
NDJSON

query='{"spec_version":"1.0","source":{"kind":"events"},
  "time":{"from":"2026-01-01T00:00:00Z","to":"2026-01-02T00:00:00Z"},
  "query":{"kind":"aggregate","group_by":[{"field":"city"}],
    "select":[{"fn":"count","as":"n"},{"fn":"sum","field":"amount","as":"revenue"}],
    "order_by":[{"key":"city"}]}}'
want='[{"city":"Alex","n":1,"revenue":"300"},{"city":"Cairo","n":2,"revenue":"3500"}]'
rows() {
  "${engine[@]}" query --config astrolab.toml <<<"$query" >result.json || fail "query $1 failed"
  got=$(jq -cS .rows result.json)
  [ "$got" = "$want" ] || fail "rows $1: $got"
}
rows "from raw events"
# Compaction writes Parquet with zstd, the C code in the binary.
"${engine[@]}" compact --config astrolab.toml >compact.json || fail "compact failed"
[ "$(jq .rows compact.json)" = 3 ] || fail "compact: $(cat compact.json)"
rows "after compaction"
echo "OK: $binary works ($version)"
