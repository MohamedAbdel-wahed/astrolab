#!/usr/bin/env bash
# Builds the release engine for one Linux target as a static, stripped musl binary.
# Usage: build.sh <x86_64-unknown-linux-musl|aarch64-unknown-linux-musl> <out-dir>
# Needs zig and cargo-zigbuild on PATH (install-tool.sh). zig supplies the C compiler and linker
# for the C code in the tree (zstd, lz4), so no system cross-compiler is used.
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
target=${1:?target}
out=$(realpath -m "${2:?out dir}")
case $target in
  x86_64-unknown-linux-musl) arch=x86_64 ;;
  aarch64-unknown-linux-musl) arch=aarch64 ;;
  *) echo "build: unsupported target $target" >&2; exit 2 ;;
esac
cd "$ROOT"
version=$(awk -F'"' '/^\[/ { in_pkg = ($0 == "[package]") } in_pkg && /^version[[:space:]]*=/ { print $2; exit }' engine/Cargo.toml)

# Installs what rust-toolchain.toml names, then this target's standard library.
rustup toolchain install
rustup target add "$target"
CARGO_PROFILE_RELEASE_STRIP=symbols cargo zigbuild --locked --release -p astrolab-engine --bin astrolab --target "$target"

mkdir -p "$out"
binary=$out/astrolab-$version-linux-$arch
cp "${CARGO_TARGET_DIR:-$ROOT/target}/$target/release/astrolab" "$binary"
bash "$ROOT/scripts/release/check-static.sh" "$binary" "$arch"
echo "built $binary"
