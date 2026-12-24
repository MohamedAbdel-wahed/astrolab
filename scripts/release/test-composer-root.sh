#!/usr/bin/env bash
# The composer.json at the repository root is what Packagist publishes; the one in
# adapters/laravel-php is what development uses. They must say the same, and the archive Composer
# downloads must hold the PHP package and nothing else.
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
TMP=$(mktemp -d) || exit 2
trap 'rm -rf "$TMP"' EXIT
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
FAILS=0

# agree <root composer.json> <package composer.json>: prints the keys that differ.
agree() {
  python3 -I - "$1" "$2" <<'PY'
import json, sys
root, package = (json.load(open(p)) for p in sys.argv[1:])
prefix = "adapters/laravel-php/"
moved = {"psr-4": {k: prefix + v for k, v in package["autoload"]["psr-4"].items()}}
bad = [k for k in ("name", "description", "type", "license", "homepage", "support", "keywords", "require", "extra")
       if root.get(k) != package.get(k)]
if root.get("autoload") != moved or set(package["autoload"]) != {"psr-4"}:
    bad.append("autoload")
print(" ".join(bad))
sys.exit(1 if bad else 0)
PY
}
check() { if "${@:2}" >"$TMP/log" 2>&1; then echo "ok   $1"; else echo "FAIL $1: $(cat "$TMP/log")"; FAILS=$((FAILS + 1)); fi; }
differs() { ! agree "$ROOT/composer.json" "$1"; }

check "the two composer.json agree" agree "$ROOT/composer.json" "$ROOT/adapters/laravel-php/composer.json"
sed 's|"psr/log": "^3.0"|"psr/log": "^2.0"|' "$ROOT/adapters/laravel-php/composer.json" >"$TMP/changed.json"
check "a changed requirement is seen" differs "$TMP/changed.json"
sed 's|AstrolabServiceProvider"|Other"|' "$ROOT/adapters/laravel-php/composer.json" >"$TMP/changed.json"
check "a changed provider is seen" differs "$TMP/changed.json"

# The archive of the working files, made as GitHub makes one of a tag.
mkdir "$TMP/repo"
# A build server may hold a copy without .git: then every file but the build and package caches.
list() {
  if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    git ls-files -z --cached --others --exclude-standard
  else
    find . \( -name .git -o -name target -o -name tools -o -name vendor -o -name node_modules \) -prune -o -type f -printf '%P\0'
  fi
}
(cd "$ROOT" && list | while IFS= read -r -d '' f; do
  [ ! -e "$f" ] || printf '%s\0' "$f"
done | xargs -0 cp --parents -t "$TMP/repo")
git init -q "$TMP/repo" && git -C "$TMP/repo" add -A && git -C "$TMP/repo" commit -qm x
files=$(git -C "$TMP/repo" archive HEAD | tar -t | grep -v '/$')
others=$(grep -vE '^(composer\.json|LICENSE|adapters/laravel-php/(README\.md|(config|resources|routes|src|stubs)/.+))$' <<<"$files")
check "the archive holds only the package" test -z "$others"
for f in composer.json LICENSE adapters/laravel-php/src/AstrolabServiceProvider.php adapters/laravel-php/config/astrolab.php adapters/laravel-php/stubs/report.stub adapters/laravel-php/stubs/AstrolabServiceProvider.stub adapters/laravel-php/routes/dashboard.php adapters/laravel-php/resources/dist/astrolab.js adapters/laravel-php/resources/views/overview.blade.php; do
  check "the archive has $f" grep -qx "$f" <<<"$files"
done
[ "$FAILS" -eq 0 ]
