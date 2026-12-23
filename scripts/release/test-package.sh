#!/usr/bin/env bash
# package.sh writes checksums only for exactly the expected files.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
FAILS=0
run() { # description, want status
  bash "$HERE/package.sh" "$TMP/dist" 1.2.3 >"$TMP/log" 2>&1
  local rc=$?
  if [ "$rc" -eq "$2" ]; then echo "ok   $1"; else
    echo "FAIL $1: status $rc: $(cat "$TMP/log")"
    FAILS=$((FAILS + 1))
  fi
}
mkdir "$TMP/dist"
echo a >"$TMP/dist/astrolab-1.2.3-linux-x86_64"
run "one binary missing" 1
echo b >"$TMP/dist/astrolab-1.2.3-linux-aarch64"
run "no notices" 1
echo n >"$TMP/dist/THIRD-PARTY-NOTICES.txt"
run "no licence" 1
echo l >"$TMP/dist/LICENSE"
run "no installer" 1
echo i >"$TMP/dist/install.sh"
run "both binaries, the notices, the licence and the installer" 0
run "run twice" 0
(cd "$TMP/dist" && sha256sum -c SHA256SUMS >/dev/null) || { echo "FAIL sums do not verify"; FAILS=1; }
for file in LICENSE THIRD-PARTY-NOTICES.txt install.sh; do
  grep -q " $file\$" "$TMP/dist/SHA256SUMS" || { echo "FAIL $file is not in SHA256SUMS"; FAILS=1; }
done
echo c >"$TMP/dist/extra"
run "an unexpected file" 1
rm "$TMP/dist/extra"
: >"$TMP/dist/astrolab-1.2.3-linux-x86_64"
run "an empty binary" 1
[ "$FAILS" -eq 0 ]
