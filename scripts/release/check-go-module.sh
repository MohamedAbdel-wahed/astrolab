#!/usr/bin/env bash
# Usage: check-go-module.sh [module dir]
# Builds another module that depends on the Go adapter, from the files git tracks in HEAD, which is
# what the module proxy would serve. Downloads the adapter's own dependencies.
set -euo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$ROOT"
sub=${1:-adapters/go}
module=$(awk '$1 == "module" { print $2; exit }' "$sub/go.mod")
# The proxy reads the tag adapters/go/vX.Y.Z only if the module path ends in the directory.
[[ $module == */$sub ]] || { echo "check-go-module: module $module does not end in $sub" >&2; exit 1; }
work=$(mktemp -d "${TMPDIR:-/tmp}/ast-gomod.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/module" "$work/consumer"
git archive "HEAD:$sub" | tar -x -C "$work/module"
[ -f "$work/module/LICENSE" ] || { echo "check-go-module: no LICENSE in the module" >&2; exit 1; }
cd "$work/consumer"
export GOWORK=off GOFLAGS=-mod=mod
go mod init example.invalid/consumer </dev/null 2>/dev/null
go mod edit -require="$module@v0.0.0" -replace="$module=$work/module"
printf 'package main\n\nimport _ "%s"\n\nfunc main() {}\n' "$module" >main.go
go mod tidy </dev/null
go build ./... </dev/null
echo "OK: another module builds with $module"
