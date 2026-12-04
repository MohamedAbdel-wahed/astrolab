#!/usr/bin/env bash
# Pull benchmark output BEFORE teardown. Results die with the instance.
set -euo pipefail
source "$(dirname "$0")/lib.sh"
load_instance
mkdir -p results
rsync -az -e "ssh ${SSH_OPTS[*]}" "ubuntu@${PUBLIC_IP}:/srv/astrolab-results/" results/ || true
echo "Fetched into $BENCH_DIR/results:"
ls -la results | tail -n +2
