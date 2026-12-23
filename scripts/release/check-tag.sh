#!/usr/bin/env bash
# Usage: check-tag.sh vX.Y.Z   (run in the checkout of the tagged commit, with origin/main fetched)
# Succeeds, and prints the version, only if the tag is the version in engine/Cargo.toml and HEAD
# is on main. The tag is untrusted text: it is only ever compared, never evaluated.
set -euo pipefail
tag=${1-}
fail() { echo "check-tag: $*" >&2; exit 1; }

[[ $tag =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || fail "the tag is not vX.Y.Z"
version=$(awk -F'"' '/^\[/ { in_pkg = ($0 == "[package]") } in_pkg && /^version[[:space:]]*=/ { print $2; exit }' engine/Cargo.toml)
[ "$tag" = "v$version" ] || fail "tag $tag, but engine/Cargo.toml says $version"
git rev-parse --verify --quiet refs/remotes/origin/main >/dev/null || fail "origin/main is not fetched"
git merge-base --is-ancestor HEAD refs/remotes/origin/main || fail "the tagged commit is not on main"
printf '%s\n' "$version"
