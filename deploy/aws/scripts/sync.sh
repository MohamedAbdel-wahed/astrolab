#!/usr/bin/env bash
# Push the repo to the runner. Excludes build output and secrets; never pushes
# the generated SSH key or Terraform state.
set -euo pipefail
source "$(dirname "$0")/lib.sh"
load_instance
echo "Syncing $PROJECT_ROOT -> ubuntu@${PUBLIC_IP}:/srv/astrolab"
rsync -az --delete \
  -e "ssh ${SSH_OPTS[*]}" \
  --exclude '.git/' \
  --exclude 'target/' \
  --exclude 'mutants.out/' \
  --exclude 'tools/' \
  --exclude 'node_modules/' \
  --exclude 'vendor/' \
  --exclude 'deploy/aws/generated/' \
  --exclude 'deploy/aws/.terraform/' \
  --exclude '*.tfstate*' \
  --exclude '.env' \
  "$PROJECT_ROOT/" "ubuntu@${PUBLIC_IP}:/srv/astrolab/"
echo "Synced."
