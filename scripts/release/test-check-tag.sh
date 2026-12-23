#!/usr/bin/env bash
# Tests check-tag.sh against throwaway repositories.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
FAILS=0

git init -q -b main "$TMP/repo"
cd "$TMP/repo" || exit 2
mkdir engine
printf '[package]\nname = "astrolab-engine"\nversion = "1.2.3"\n\n[dependencies]\nx = { version = "9.9.9" }\n' >engine/Cargo.toml
git add engine/Cargo.toml && git commit -qm one
main_commit=$(git rev-parse HEAD)
git update-ref refs/remotes/origin/main "$main_commit"
git commit -qm two --allow-empty
side_commit=$(git rev-parse HEAD)

# run <description> <want status> <tag> <commit>
run() {
  git checkout -q "$4"
  local out rc
  out=$(bash "$HERE/check-tag.sh" "$3" 2>&1)
  rc=$?
  if [ "$rc" -eq "$2" ]; then echo "ok   $1"; else
    echo "FAIL $1: status $rc, wanted $2: $out"
    FAILS=$((FAILS + 1))
  fi
}
run "matching tag on main" 0 v1.2.3 "$main_commit"
run "tag differs from the engine version" 1 v1.2.4 "$main_commit"
run "a dependency's version is not the engine's" 1 v9.9.9 "$main_commit"
run "commit not on main" 1 v1.2.3 "$side_commit"
run "no v prefix" 1 1.2.3 "$main_commit"
run "suffix" 1 v1.2.3-rc1 "$main_commit"
run "leading zero" 1 v01.2.3 "$main_commit"
run "shell text" 1 'v1.2.3;id' "$main_commit"
run "newline" 1 $'v1.2.3\nv1.2.3' "$main_commit"
run "empty" 1 '' "$main_commit"
git update-ref -d refs/remotes/origin/main
run "no origin/main at all" 1 v1.2.3 "$main_commit"
[ "$FAILS" -eq 0 ]
