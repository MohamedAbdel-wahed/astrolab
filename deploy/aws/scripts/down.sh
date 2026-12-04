#!/usr/bin/env bash
# stop    -> keep the instance and its disk, stop billing compute (EBS still bills)
# destroy -> delete everything. Irreversible: generated test data is lost.
set -euo pipefail
source "$(dirname "$0")/lib.sh"
case "${1:-}" in
  stop)
    ID=$(terraform output -raw instance_id)
    aws ec2 stop-instances --instance-ids "$ID" --query 'StoppingInstances[0].CurrentState.Name' --output text
    echo "Stopped. NOTE: the public IP changes when you start it again."
    ;;
  start)
    ID=$(terraform output -raw instance_id)
    aws ec2 start-instances --instance-ids "$ID" --query 'StartingInstances[0].CurrentState.Name' --output text
    echo "Starting. Re-run ./scripts/up.sh to refresh the SSH CIDR and the recorded IP."
    ;;
  destroy)
    read -r -p "Destroy the runner and its 80GB volume? Type 'destroy' to confirm: " a
    [ "$a" = destroy ] || die "Aborted."
    terraform destroy -input=false -auto-approve -var "allowed_ssh_cidr=127.0.0.1/32"
    ;;
  *) die "usage: down.sh [stop|start|destroy]" ;;
esac
