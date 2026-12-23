#!/usr/bin/env bash
# check-static.sh must refuse a dynamically linked binary and a file that is no binary.
# The accepting case is build.sh itself, which runs it on what it built.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
FAILS=0
refuses() {
  local out rc
  out=$(bash "$HERE/check-static.sh" "$2" "$3" 2>&1)
  rc=$?
  if [ "$rc" -eq 1 ] && grep -q "$4" <<<"$out"; then echo "ok   $1"; else
    echo "FAIL $1: status $rc: $out"
    FAILS=$((FAILS + 1))
  fi
}
arch=$(uname -m)
other=aarch64
[ "$arch" = aarch64 ] && other=x86_64
refuses "a dynamic binary" "$(type -P true)" "$arch" "needs a"
refuses "the wrong machine" "$(type -P true)" "$other" "not built for"
refuses "not a binary" "$HERE/check-static.sh" "$arch" "not an ELF"
[ "$FAILS" -eq 0 ]
