#!/usr/bin/env bash
# Usage: build-release.sh <version> [out dir]
# Builds the release files on an x86_64 Linux server, without GitHub Actions: both binaries, the
# smoke test, the notices, LICENSE, install.sh and SHA256SUMS. Nothing is signed, tagged or uploaded.
# Run it in a clean checkout of the commit to release. Needs what build.sh, smoke.sh and notices.sh
# need (rustup, python3, jq, curl, git). Default out dir: target/release-files/<version>.
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
HERE=$ROOT/scripts/release
fail() { echo "build-release: $*" >&2; exit 1; }

version=${1-}
[[ $version =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || fail "usage: build-release.sh X.Y.Z [out dir]"
out=$(realpath -m "${2:-$ROOT/target/release-files/$version}")
cd "$ROOT"
have=$(awk -F'"' '/^\[/ { in_pkg = ($0 == "[package]") } in_pkg && /^version[[:space:]]*=/ { print $2; exit }' engine/Cargo.toml)
[ "$have" = "$version" ] || fail "engine/Cargo.toml says $have, not $version"
[ "$(sed -n 's/^VERSION=//p' install.sh)" = "$version" ] || fail "install.sh installs another version than $version"
[ "$(git rev-parse --show-toplevel 2>/dev/null)" = "$ROOT" ] || fail "not a git checkout"
dirty=$(git status --porcelain)
[ -z "$dirty" ] || fail "the tree is not clean:"$'\n'"$dirty"
[ ! -e "$out" ] || [ -z "$(ls -A "$out")" ] || fail "$out is not empty"
[ "$(uname -m)" = x86_64 ] || fail "needs an x86_64 machine: the pinned tools are x86_64"
command -v jq >/dev/null || fail "jq is not installed"

work=$(mktemp -d "${TMPDIR:-/tmp}/ast-release.XXXXXX")
trap 'rm -rf "$work"' EXIT
bash "$HERE/install-tool.sh" "$work/tools" zig cargo-zigbuild </dev/null
export PATH=$work/tools/bin:$PATH

# An emulator to run the aarch64 binary: one already here, or Debian's or Ubuntu's static qemu,
# downloaded and unpacked into the work directory. Nothing is installed.
emulator=$(command -v qemu-aarch64-static || command -v qemu-aarch64 || true)
if [ -z "$emulator" ] && command -v apt-get >/dev/null; then
  if (cd "$work" && apt-get download qemu-user-static && dpkg-deb -x qemu-user-static_*.deb qemu) </dev/null >"$work/qemu.log" 2>&1; then
    emulator=$work/qemu/usr/bin/qemu-aarch64-static
  fi
fi

mkdir -p "$out"
for arch in x86_64 aarch64; do
  bash "$HERE/build.sh" "$arch-unknown-linux-musl" "$out" </dev/null
done
bash "$HERE/smoke.sh" "$out/astrolab-$version-linux-x86_64" "$version" </dev/null
if [ -n "$emulator" ] && [ -x "$emulator" ]; then
  bash "$HERE/smoke.sh" "$out/astrolab-$version-linux-aarch64" "$version" "$emulator" </dev/null
  aarch64="smoke-tested under emulation, not on ARM hardware"
else
  aarch64="BUILT BUT NOT RUN: no qemu-aarch64 here"
fi
bash "$HERE/notices.sh" "$out/THIRD-PARTY-NOTICES.txt" </dev/null
cp LICENSE "$out/LICENSE"
cp install.sh "$out/install.sh"
bash "$HERE/package.sh" "$out" "$version"

echo
echo "release files of $(git rev-parse HEAD) are in $out"
echo "x86_64: smoke-tested"
echo "aarch64: $aarch64"
echo "Not signed. See docs/RELEASING.md."
