#!/usr/bin/env bash
# Usage: package.sh <dist dir> <version>
# The directory must hold exactly the two binaries of that version. Writes SHA256SUMS beside them.
set -euo pipefail
dist=${1:?dist dir}
version=${2:?version}
cd "$dist"
expected="astrolab-$version-linux-aarch64 astrolab-$version-linux-x86_64"
rm -f SHA256SUMS
found=$(find . -mindepth 1 -maxdepth 1 -printf '%P\n' | sort | tr '\n' ' ')
[ "$found" = "$expected " ] || { echo "package: expected '$expected', found '$found'" >&2; exit 1; }
for file in $expected; do
  [ -f "$file" ] && [ -s "$file" ] || { echo "package: $file is not a file with content" >&2; exit 1; }
done
# shellcheck disable=SC2086 # two names without spaces
sha256sum $expected >SHA256SUMS
sha256sum --check --strict SHA256SUMS
