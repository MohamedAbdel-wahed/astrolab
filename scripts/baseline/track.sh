#!/usr/bin/env bash
# SC-002: track() of the three adapters: p50/p99/p99.9/max over 100000 calls, and no disk I/O in
# the call, shown with strace. See docs/benchmarks-baseline.md.
# For a Linux build machine with Docker, Composer, Go and strace. Exit 1: a check failed (p99 over
# 1 ms, I/O seen in a call, or the I/O check not failing when a write is planted). Exit 2: could
# not measure.
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd) || exit 2
cd "$ROOT" || exit 2
for tool in cargo composer docker go strace python3; do
  command -v "$tool" >/dev/null 2>&1 || { echo "track: $tool is not available" >&2; exit 2; }
done
. scripts/go-toolchain.sh

WORK=$(mktemp -d /tmp/ast-track.XXXXXX) || exit 2
IMAGE=astbl-track:local
cleanup() {
  rm -f adapters/laravel-rust/tests/zz_bench_track.rs adapters/go/zz_bench_track_test.go
  docker image rm -f "$IMAGE" >/dev/null 2>&1
  sudo -n rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

cargo build --release -q -p astrolab-engine || exit 2
mkdir -p "$WORK/engine" "$WORK/php" "$WORK/out"
cp "${CARGO_TARGET_DIR:-$ROOT/target}/release/astrolab" "$WORK/engine/" || exit 2
cp -r adapters/laravel-php/. "$WORK/php/" && composer -d "$WORK/php" install -q --no-interaction || exit 2
docker build -q -t "$IMAGE" -f scripts/baseline/Dockerfile.track scripts/baseline >/dev/null || exit 2

cp scripts/baseline/track_bench.rs adapters/laravel-rust/tests/zz_bench_track.rs
cp scripts/baseline/track_bench_test.go adapters/go/zz_bench_track_test.go
RUST=$(cargo test --release --manifest-path adapters/laravel-rust/Cargo.toml --test zz_bench_track --no-run 2>&1 |
  tee "$WORK/out/rust-build.log" | sed -n 's/.*Executable .*(\(.*\))$/\1/p')
[ -n "$RUST" ] || { tail -30 "$WORK/out/rust-build.log"; exit 2; }
RUST=$(cd adapters/laravel-rust && realpath "$RUST" 2>/dev/null || realpath "$ROOT/$RUST")
(cd adapters/go && go test -c -o "$WORK/go.test" .) || exit 2

php_run() { # <docker args...> -- <command...>
  local extra=()
  while [ "$1" != -- ]; do extra+=("$1"); shift; done
  shift
  docker run --rm --cpus=2 --memory=2g --network=none "${extra[@]}" \
    -v "$WORK/php:/adapter" -v "$WORK/engine:/engine:ro" -v "$ROOT/scripts/baseline:/app:ro" \
    -v "$WORK/out:/out" "$IMAGE" "$@"
}
rust_run() { (cd adapters/laravel-rust && TRACK_STORE="$WORK/rust-store" "$@" "$RUST" zz_bench_track --exact --nocapture --test-threads=1); }
# From $WORK: with no astrolab.toml the engine stores under its working directory.
go_run() { (cd "$WORK" && TRACK_ENGINE="$WORK/engine/astrolab" TRACK_STORE="$WORK/go-store" "$@"); }

status=0
for _ in $(seq 60); do # let the build's load die down
  awk '$1 < 0.5 { exit 1 }' /proc/loadavg || break
  sleep 10
done
echo "load before: $(cut -d' ' -f1-3 /proc/loadavg)"
echo "== latency (microseconds) =="
php_run -- php /app/track.php latency 100000 "single caller" | tee "$WORK/out/php.txt"
php_run -- sh -c 'for i in 1 2 3 4; do php /app/track.php latency 100000 "4 processes at once, process $i" & done; wait' |
  tee -a "$WORK/out/php.txt"
TRACK_MODE=latency rust_run env 2>&1 | grep -E 'RESULT|written|panicked|test result' | tee "$WORK/out/rust.txt"
go_run env TRACK_MODE=latency "$WORK/go.test" -test.run '^TestBenchTrack$' -test.v 2>&1 |
  grep -E 'RESULT|calls over|FAIL|^--- |^ok|zz_' | tee "$WORK/out/go.txt"

echo "events the go flushes stored: $(find "$WORK/storage" "$WORK/go-store" -name '*.ndjson' -exec cat {} + 2>/dev/null | wc -l)"
echo "events the rust flushes stored: $(find "$WORK/rust-store" -name '*.ndjson' -exec cat {} + 2>/dev/null | wc -l)"

echo "== no I/O in the call =="
# $1: name, $2: expected exit of the checker, $3: trace file
check() {
  python3 -I scripts/baseline/trace_check.py "$3" >"$WORK/out/check.txt"
  local got=$?
  echo "$1: $(cat "$WORK/out/check.txt")"
  [ "$got" = "$2" ] || { echo "UNEXPECTED: $1 gave exit $got, wanted $2"; status=1; }
}
for sabotage in "" 1; do
  want=0; label=""; [ -z "$sabotage" ] || { want=1; label=", a write planted (must FAIL)"; }
  php_run --cap-add=SYS_PTRACE -e TRACK_SABOTAGE="$sabotage" -- strace -f -y -o /out/php.trace php /app/track.php trace >/dev/null || status=1
  check "php, 3000 calls$label" $want "$WORK/out/php.trace"
  TRACK_MODE=trace TRACK_SABOTAGE=$sabotage rust_run strace -f -y -o "$WORK/out/rust.trace" >/dev/null 2>&1 || status=1
  check "rust, 3000 calls$label" $want "$WORK/out/rust.trace"
  go_run env TRACK_MODE=trace TRACK_SABOTAGE="$sabotage" strace -f -y -o "$WORK/out/go.trace" "$WORK/go.test" -test.run '^TestBenchTrack$' >/dev/null || status=1
  check "go, 2000 calls$label" $want "$WORK/out/go.trace"
done
# What the calls documented to do I/O look like to the same check.
php_run --cap-add=SYS_PTRACE -- strace -f -y -o /out/first.trace php /app/track.php first >/dev/null
python3 -I scripts/baseline/trace_check.py "$WORK/out/first.trace" | head -4 | sed 's/^/php, the FIRST call of a process: /'
go_run env TRACK_MODE=trace-halffull strace -f -y -o "$WORK/out/half.trace" "$WORK/go.test" -test.run '^TestBenchTrack$' >/dev/null
python3 -I scripts/baseline/trace_check.py "$WORK/out/half.trace" | head -6 | sed 's/^/go, 2600 calls, past half the buffer: /'

awk -F'|' '/^RESULT/ && $3 !~ /lush|over 1 ms/ && $6+0 >= 1000 { print "p99 MISS: " $2 ", " $3; bad=1 } END { exit bad }' \
  "$WORK/out/php.txt" "$WORK/out/rust.txt" "$WORK/out/go.txt" || status=1
[ "$(cat "$WORK"/out/{php,rust,go}.txt | grep -c '^RESULT')" -ge 10 ] || { echo "track: results are missing"; exit 2; }
echo "exit $status"
exit $status
