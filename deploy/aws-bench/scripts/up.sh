#!/usr/bin/env bash
# Launch the benchmark host. It terminates ITSELF after hard_stop_minutes.
set -euo pipefail
source "$(dirname "$0")/lib.sh"

IP=$(detect_operator_ip)
echo "Operator IP: $IP/32"
echo
echo "This launches an ON-DEMAND instance that BILLS WHILE RUNNING."
echo "It arms a self-terminate at boot, so it cannot outlive its window."
echo

terraform init -input=false
terraform apply -input=false -auto-approve -var "allowed_ssh_cidr=${IP}/32"
load_instance
echo
terraform output
echo
echo "The clock is running. When finished: ./scripts/down.sh && ./scripts/teardown-proof.sh"
