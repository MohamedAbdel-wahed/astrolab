#!/usr/bin/env bash
# Usage: check-static.sh <binary> <x86_64|aarch64>
# The binary must be for that machine, need no loader and no shared library, and be stripped.
# That is what makes it independent of the distribution's C library.
set -euo pipefail
binary=${1:?binary}
case ${2:?arch} in
  x86_64) machine='X86-64' ;;
  aarch64) machine='AArch64' ;;
  *) echo "check-static: unknown arch $2" >&2; exit 2 ;;
esac
fail() { echo "check-static: $*" >&2; exit 1; }
header=$(readelf -hW "$binary") || fail "not an ELF file"
segments=$(readelf -lW "$binary")
dynamic=$(readelf -dW "$binary")
sections=$(readelf -SW "$binary")
grep -q "Machine:.*$machine" <<<"$header" || fail "not built for $2"
! grep -q 'INTERP' <<<"$segments" || fail "needs a dynamic loader"
! grep -q '(NEEDED)' <<<"$dynamic" || fail "needs a shared library"
! grep -qE '\.symtab|\.debug_info' <<<"$sections" || fail "not stripped"
echo "static, stripped, $2"
