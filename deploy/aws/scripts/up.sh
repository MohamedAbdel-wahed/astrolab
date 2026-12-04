#!/usr/bin/env bash
# Create or update the runner. Safe to re-run: it refreshes your SSH CIDR each time.
set -euo pipefail
source "$(dirname "$0")/lib.sh"

EXPOSE=${EXPOSE_DEMO:-false}
IP=$(detect_operator_ip)
echo "Operator IP detected: $IP/32  (SSH restricted to this address)"
[ "$EXPOSE" = true ] && echo "Demo ports 80/443 will be OPEN to the world."

terraform init -input=false
terraform apply -input=false -auto-approve \
  -var "allowed_ssh_cidr=${IP}/32" \
  -var "expose_demo_ports=${EXPOSE}"

load_instance
wait_for_bootstrap
echo
terraform output
echo
echo "Next: ./scripts/sync.sh && ./scripts/run.sh verify"
