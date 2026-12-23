#!/usr/bin/env bash
# Usage: split-php.sh <dir>
# Makes <dir> a repository holding adapters/laravel-php at its root, with that directory's history
# (git subtree split), ready to push to the repository Packagist reads. The same commits always give
# the same hashes, so a later release pushes on top. Nothing is pushed here.
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
fail() { echo "split-php: $*" >&2; exit 1; }
dir=$(realpath -m "${1:?usage: split-php.sh <dir>}")
[ ! -e "$dir" ] || [ -z "$(ls -A "$dir")" ] || fail "$dir is not empty"
cd "$ROOT"
[ -z "$(git status --porcelain -- adapters/laravel-php)" ] || fail "adapters/laravel-php has uncommitted changes"
commit=$(git subtree split --quiet --prefix=adapters/laravel-php HEAD </dev/null)
git init --quiet --initial-branch=main "$dir"
git -C "$dir" fetch --quiet --no-tags "$ROOT" "$commit"
git -C "$dir" reset --quiet --hard "$commit"
for file in composer.json LICENSE README.md; do
  [ -f "$dir/$file" ] || fail "the split has no $file"
done
echo "split-php: $dir is at $commit"
