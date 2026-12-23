#!/usr/bin/env bash
# split-php.sh gives a repository with only the package, the same one every time.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
FAILS=0
repo=$TMP/repo
package=$repo/adapters/laravel-php
mkdir -p "$repo/scripts/release" "$package"
cp "$HERE/split-php.sh" "$repo/scripts/release/"
echo '{}' >"$package/composer.json"
echo l >"$package/LICENSE"
echo r >"$package/README.md"
echo private >"$repo/elsewhere"
git init -q -b main "$repo" && git -C "$repo" add . && git -C "$repo" commit -qm one
check() { if "${@:2}"; then echo "ok   $1"; else echo "FAIL $1: $(cat "$TMP/log")"; FAILS=$((FAILS + 1)); fi; }
split() { bash "$repo/scripts/release/split-php.sh" "$1" </dev/null >"$TMP/log" 2>&1; }
refused() { ! split "$1"; }

check "splits" split "$TMP/one"
check "only the package's files" test "$(git -C "$TMP/one" ls-files | tr '\n' ' ')" = "LICENSE README.md composer.json "
check "nothing else in its objects" test -z "$(git -C "$TMP/one" log --all --name-only --format= | grep elsewhere)"
echo more >>"$package/README.md"
check "uncommitted changes are refused" refused "$TMP/two"
git -C "$repo" commit -qam two
check "a used directory is refused" refused "$TMP/one"
check "splits again" split "$TMP/two"
check "the next release is a fast-forward" git -C "$TMP/two" merge-base --is-ancestor "$(git -C "$TMP/one" rev-parse HEAD)" HEAD
[ "$FAILS" -eq 0 ]
