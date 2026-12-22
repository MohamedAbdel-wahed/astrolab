#!/usr/bin/env bash
# Push the repo to the runner. Excludes build output and secrets; never pushes
# the generated SSH key or Terraform state.
# ASTROLAB_SRC=<dir> pushes another checkout (a worktree) instead of this one.
set -euo pipefail
CALLER_DIR=$PWD   # lib.sh changes directory; a relative ASTROLAB_SRC means relative to the caller
source "$(dirname "$0")/lib.sh"
SRC=${ASTROLAB_SRC:-$PROJECT_ROOT}
SRC=$(cd "$CALLER_DIR" && cd "$SRC" && pwd) || die "ASTROLAB_SRC is not a directory."
# rsync --delete mirrors the source, so a wrong directory would wipe the runner's copy.
[ -f "$SRC/Cargo.toml" ] && [ -f "$SRC/scripts/verify.sh" ] ||
  die "Not an Astrolab checkout (needs Cargo.toml and scripts/verify.sh); refusing to sync."
load_instance
echo "Syncing $SRC -> ubuntu@${PUBLIC_IP}:/srv/astrolab"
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
  --exclude '.worktrees/' \
  --exclude '.superpowers/' \
  --exclude 'mutants-in-diff.patch' \
  "$SRC/" "ubuntu@${PUBLIC_IP}:/srv/astrolab/"
echo "Synced."
