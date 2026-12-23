#!/usr/bin/env bash
# sign-key.sh signs only SHA256SUMS that match their files, with a key kept elsewhere. cosign is a
# stub here: nothing is signed or uploaded.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
FAILS=0
mkdir "$TMP/bin" "$TMP/dist"
# shellcheck disable=SC2016 # the stub expands these
printf '#!/bin/sh\necho "$*" >>"$COSIGN_LOG"\n' >"$TMP/bin/cosign"
chmod +x "$TMP/bin/cosign"
echo key >"$TMP/cosign.key"
echo a >"$TMP/dist/file"
(cd "$TMP/dist" && sha256sum file >SHA256SUMS)
run() { # description, want status, args...
  : >"$TMP/log"
  PATH=$TMP/bin:$PATH COSIGN_LOG=$TMP/log bash "$HERE/sign-key.sh" "${@:3}" </dev/null >"$TMP/out" 2>&1
  local rc=$?
  if [ "$rc" -eq "$2" ]; then echo "ok   $1"; else
    echo "FAIL $1: status $rc: $(cat "$TMP/out")"
    FAILS=$((FAILS + 1))
  fi
}
run "signs" 0 "$TMP/dist" "$TMP/cosign.key" --yes
if grep -qx "sign-blob --key $TMP/cosign.key --bundle $TMP/dist/SHA256SUMS.sigstore.json --yes $TMP/dist/SHA256SUMS" "$TMP/log"; then
  echo "ok   the cosign command"
else
  echo "FAIL cosign ran: $(cat "$TMP/log")"
  FAILS=$((FAILS + 1))
fi
cp "$TMP/cosign.key" "$TMP/dist/cosign.key"
run "a key among the release files" 1 "$TMP/dist" "$TMP/dist/cosign.key"
rm "$TMP/dist/cosign.key"
run "no key" 1 "$TMP/dist" "$TMP/none"
echo b >"$TMP/dist/file"
run "a file that changed" 1 "$TMP/dist" "$TMP/cosign.key"
[ ! -s "$TMP/log" ] || { echo "FAIL cosign ran on a mismatch"; FAILS=$((FAILS + 1)); }
[ "$FAILS" -eq 0 ]
