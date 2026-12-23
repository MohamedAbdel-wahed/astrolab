#!/usr/bin/env bash
# Usage: notices.sh <out file>
# Writes the third-party notices of the engine as built by build.sh, for both architectures.
# Needs zig on PATH (install-tool.sh) and python3. The only downloads are the crates of Cargo.lock.
set -euo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
out=$(realpath -m "${1:?out file}")
cd "$ROOT"
work=$(mktemp -d "${TMPDIR:-/tmp}/ast-notices.XXXXXX")
trap 'rm -rf "$work"' EXIT

zig=$(command -v zig) || { echo "notices: zig is not on PATH" >&2; exit 1; }
zig=$(dirname "$(readlink -f "$zig")")

rustup toolchain install
cargo fetch --locked
: >"$work/tree"
for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
  cargo tree --locked --offline -p astrolab-engine --target "$target" -e normal,build --prefix none -f '{p}' >>"$work/tree"
done
cargo metadata --locked --offline --format-version 1 >"$work/metadata.json"

mkdir -p "$(dirname "$out")"
python3 -I "$HERE/notices.py" --metadata "$work/metadata.json" --tree "$work/tree" --deny deny.toml \
  --extra "$HERE/licenses" --zig "$zig" --rust-doc "$(rustc --print sysroot)/share/doc/rust" \
  --out "$out"
