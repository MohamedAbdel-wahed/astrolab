#!/usr/bin/env bash
# check-go-module.sh fails on a module that another module cannot use. Made-up modules without
# dependencies, so no network. Skips where there is no go.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
command -v go >/dev/null || { echo "ok   skipped: no go here"; exit 0; }
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GOPROXY=off
FAILS=0
repo=$TMP/repo
mkdir -p "$repo/scripts/release" "$repo/adapters/go"
cp "$HERE/check-go-module.sh" "$repo/scripts/release/"
printf 'module example.invalid/x/adapters/go\n\ngo 1.22\n' >"$repo/adapters/go/go.mod"
printf 'package lib\n' >"$repo/adapters/go/lib.go"
echo l >"$repo/adapters/go/LICENSE"
git init -q -b main "$repo"
run() { # description, want status
  git -C "$repo" add -A && git -C "$repo" commit -qm x --allow-empty
  bash "$repo/scripts/release/check-go-module.sh" </dev/null >"$TMP/log" 2>&1
  local rc=$?
  if { [ "$2" -eq 0 ] && [ "$rc" -eq 0 ]; } || { [ "$2" -ne 0 ] && [ "$rc" -ne 0 ]; }; then echo "ok   $1"; else
    echo "FAIL $1: status $rc: $(cat "$TMP/log")"
    FAILS=$((FAILS + 1))
  fi
}
run "a usable module" 0
printf 'package lib\n\nvar _ = missing\n' >"$repo/adapters/go/lib.go"
run "one that does not compile" 1
printf 'package lib\n' >"$repo/adapters/go/lib.go"
rm "$repo/adapters/go/LICENSE"
run "one without a licence" 1
echo l >"$repo/adapters/go/LICENSE"
sed -i 's|/adapters/go$|/go|' "$repo/adapters/go/go.mod"
run "a path the subdirectory tag would not serve" 1
[ "$FAILS" -eq 0 ]
