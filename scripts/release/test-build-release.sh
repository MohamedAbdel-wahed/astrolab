#!/usr/bin/env bash
# build-release.sh refuses the wrong checkout and runs the release steps in a clean one. The steps
# that compile are stubbed; package.sh is the real one.
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
FAILS=0
repo=$TMP/repo
mkdir -p "$repo/scripts/release" "$repo/engine" "$TMP/bin"
cp "$HERE/build-release.sh" "$HERE/package.sh" "$repo/scripts/release/"
printf '[package]\nversion = "1.2.3"\n' >"$repo/engine/Cargo.toml"
echo licence >"$repo/LICENSE"
echo 'VERSION=1.2.3' >"$repo/install.sh"
echo 'target/' >"$repo/.gitignore"
stub() { printf '#!/usr/bin/env bash\n%s\n' "$2" >"$repo/scripts/release/$1"; }
stub install-tool.sh 'exit 0'
# shellcheck disable=SC2016 # the stubs expand these
stub build.sh 'echo "$1" >"$2/astrolab-1.2.3-linux-${1%%-*}"'
# shellcheck disable=SC2016
stub smoke.sh 'echo "smoke $*" >>"$SMOKE_LOG"; [ "${SMOKE_FAIL-}" != 1 ]'
# shellcheck disable=SC2016
stub notices.sh 'echo notices >"$1"'
printf '#!/bin/sh\nexit 0\n' >"$TMP/bin/qemu-aarch64-static"
printf '#!/bin/sh\nexit 0\n' >"$TMP/bin/jq"
chmod +x "$TMP/bin/"*
git init -q -b main "$repo" && git -C "$repo" add . && git -C "$repo" commit -qm one

# run <description> <want status> <text expected> <args...>
run() {
  local out rc
  : >"$TMP/smoke.log"
  out=$(PATH=$TMP/bin:$PATH SMOKE_LOG=$TMP/smoke.log bash "$repo/scripts/release/build-release.sh" "${@:4}" </dev/null 2>&1)
  rc=$?
  if [ "$rc" -eq "$2" ] && grep -q -- "$3" <<<"$out"; then echo "ok   $1"; else
    echo "FAIL $1: status $rc: $out"
    FAILS=$((FAILS + 1))
  fi
}
run "no version" 1 "usage"
run "another version" 1 "says 1.2.3, not 1.2.4" 1.2.4
echo x >"$repo/untracked"
run "an untracked file" 1 "not clean" 1.2.3
rm "$repo/untracked"
echo changed >"$repo/LICENSE"
run "a changed file" 1 "not clean" 1.2.3
git -C "$repo" checkout -q LICENSE
echo 'VERSION=1.2.2' >"$repo/install.sh"
git -C "$repo" commit -qam old
run "an installer of another version" 1 "another version" 1.2.3
git -C "$repo" checkout -q HEAD~1 -- install.sh && git -C "$repo" commit -qm back
run "a clean checkout" 0 "aarch64: smoke-tested under emulation" 1.2.3 "$TMP/out"
if (cd "$TMP/out" && sha256sum --check --quiet SHA256SUMS) && [ "$(find "$TMP/out" -type f | wc -l)" = 6 ]; then
  echo "ok   six files, sums verify"
else
  echo "FAIL the out directory"
  FAILS=$((FAILS + 1))
fi
if [ "$(grep -c . "$TMP/smoke.log")" = 2 ] && grep -q 'linux-aarch64 1.2.3 .*qemu-aarch64-static' "$TMP/smoke.log"; then
  echo "ok   both binaries smoke-tested, aarch64 through the emulator"
else
  echo "FAIL smoke calls: $(cat "$TMP/smoke.log")"
  FAILS=$((FAILS + 1))
fi
run "an out directory in use" 1 "not empty" 1.2.3 "$TMP/out"
export SMOKE_FAIL=1
run "a failing smoke test" 1 "" 1.2.3 "$TMP/out2"
unset SMOKE_FAIL
[ ! -e "$TMP/out2/SHA256SUMS" ] || { echo "FAIL sums written after a failed smoke test"; FAILS=$((FAILS + 1)); }
[ "$FAILS" -eq 0 ]
