#!/usr/bin/env bash
# Usage: rename-repo.sh <new repository name>
# The Go module path follows the GitHub repository's name. After renaming the repository on GitHub,
# this rewrites every `MohamedAbdel-wahed/astrolab` in the tracked files: the Go module and its
# imports, the links, the crate and Composer metadata and the release identity. Do it before the
# first Go tag. Review the diff and commit it yourself.
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
new=${1-}
[[ $new =~ ^[A-Za-z0-9._-]+$ ]] && [ "$new" != astrolab ] || { echo "usage: rename-repo.sh <new name>" >&2; exit 1; }
cd "$ROOT"
# The name ends where no further name character follows, so astrolab-something stays.
old='MohamedAbdel-wahed/astrolab'
files=$(git grep -lIE "$old([^A-Za-z0-9_-]|\$)" -- . ':!scripts/release/rename-repo.sh' ':!scripts/release/test-rename-repo.sh') ||
  { echo "rename-repo: nothing names $old" >&2; exit 1; }
while IFS= read -r file; do
  sed -i -E "s#$old([^A-Za-z0-9_-]|\$)#MohamedAbdel-wahed/$new\\1#g" "$file"
  echo "$file"
done <<<"$files"
