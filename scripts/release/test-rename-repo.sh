#!/usr/bin/env bash
# rename-repo.sh changes the repository's name everywhere and nothing that only starts like it.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
FAILS=0
mkdir -p "$TMP/repo/scripts/release"
cp "$HERE/rename-repo.sh" "$TMP/repo/scripts/release/"
o=MohamedAbdel-wahed/astrolab
printf 'module github.com/%s/adapters/go\n' "$o" >"$TMP/repo/go.mod"
printf '%s %s.git\n%s-php stays\n' "$o" "$o" "$o" >"$TMP/repo/doc"
git init -q "$TMP/repo" && git -C "$TMP/repo" add .
check() { if "${@:2}"; then echo "ok   $1"; else echo "FAIL $1"; FAILS=$((FAILS + 1)); fi; }
run() { bash "$TMP/repo/scripts/release/rename-repo.sh" "$@" </dev/null >/dev/null 2>&1; }
refused() { ! run "$@"; }
check "no name is refused" refused
check "a name with a slash is refused" refused 'a/b'
check "renames" run other
check "the module path" grep -qx 'module github.com/MohamedAbdel-wahed/other/adapters/go' "$TMP/repo/go.mod"
check "links, also twice on a line" grep -qx 'MohamedAbdel-wahed/other MohamedAbdel-wahed/other.git' "$TMP/repo/doc"
check "a longer name stays" grep -qx "$o-php stays" "$TMP/repo/doc"
check "a second run finds nothing" refused other
[ "$FAILS" -eq 0 ]
