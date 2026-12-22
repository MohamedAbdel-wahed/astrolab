#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib.sh"
load_instance
rsync -az --delete -e "ssh ${SSH_OPTS[*]}" \
  --exclude '.git' --exclude 'target/' \
  --exclude 'mutants.out*/' --exclude 'tools/' --exclude 'node_modules/' \
  --exclude 'vendor/' --exclude 'deploy/aws/generated/' --exclude 'deploy/aws-bench/generated/' \
  --exclude '.terraform/' --exclude '*.tfstate*' --exclude '.env' \
  --exclude '.worktrees/' --exclude '.superpowers/' --exclude 'mutants-in-diff.patch' \
  "$PROJECT_ROOT/" "ubuntu@${PUBLIC_IP}:/srv/astrolab/"
echo "Synced."
