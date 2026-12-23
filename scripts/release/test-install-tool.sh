#!/usr/bin/env bash
# install-tool.sh must refuse a download whose checksum differs, and leave nothing runnable.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
FAILS=0
check() { if "${@:2}"; then echo "ok   $1"; else echo "FAIL $1"; FAILS=$((FAILS + 1)); fi; }

# shellcheck disable=SC2016 # a literal awk program
url=$(awk '$1 == "actionlint" { print $3 }' "$HERE/tools.txt")
printf 'actionlint %064d %s\n' 0 "$url" >"$TMP/list"
TOOLS_LIST=$TMP/list bash "$HERE/install-tool.sh" "$TMP/bad" actionlint >"$TMP/log" 2>&1
rc=$?
check "a wrong checksum fails" test "$rc" -eq 1
check "it says which checksum" grep -q 'expected 000000' "$TMP/log"
check "nothing is installed" test ! -e "$TMP/bad/bin/actionlint"
bash "$HERE/install-tool.sh" "$TMP/good" actionlint >"$TMP/log" 2>&1
check "the recorded checksum installs" test -x "$TMP/good/bin/actionlint"
bash "$HERE/install-tool.sh" "$TMP/good" no-such-tool >"$TMP/log" 2>&1
rc=$?
check "an unknown tool fails" test "$rc" -eq 2
[ "$FAILS" -eq 0 ]
