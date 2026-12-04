#!/usr/bin/env bash
# Destroy everything. Results are NOT recoverable afterwards, so fetch first.
set -euo pipefail
source "$(dirname "$0")/lib.sh"

if [ -d results ] && [ -n "$(ls -A results 2>/dev/null)" ]; then
  echo "Results already fetched into ./results — proceeding."
else
  echo "WARNING: ./results is empty. Run ./scripts/fetch-results.sh first or the"
  echo "benchmark output is lost with the volume."
  read -r -p "Destroy anyway? type 'yes': " a
  [ "$a" = yes ] || die "Aborted."
fi

terraform destroy -input=false -auto-approve -var "allowed_ssh_cidr=127.0.0.1/32"
echo
echo "Now prove it: ./scripts/teardown-proof.sh"
