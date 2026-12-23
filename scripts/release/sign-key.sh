#!/usr/bin/env bash
# Usage: sign-key.sh <release dir> <cosign private key> [cosign sign-blob flags...]
# Optional, for a release built without GitHub Actions: signs SHA256SUMS with a key pair only the
# owner holds. Run it yourself; cosign asks for the key's password. By default cosign also records
# the signature in the public Rekor log, after asking.
set -euo pipefail
fail() { echo "sign-key: $*" >&2; exit 1; }
[ $# -ge 2 ] || fail "usage: sign-key.sh <release dir> <private key> [cosign flags...]"
dir=$(realpath "$1")
key=$(realpath "$2") || fail "no such key"
shift 2
[ -f "$key" ] || fail "no such key"
case $key in "$dir"/*) fail "the private key is inside the release directory: move it away" ;; esac
[ -f "$dir/SHA256SUMS" ] || fail "no SHA256SUMS in $dir"
(cd "$dir" && sha256sum --check --strict --quiet SHA256SUMS) || fail "the files do not match SHA256SUMS"
cosign sign-blob --key "$key" --bundle "$dir/SHA256SUMS.sigstore.json" "$@" "$dir/SHA256SUMS"
echo "signed: upload $dir/SHA256SUMS.sigstore.json with the other files"
