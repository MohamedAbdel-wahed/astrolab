#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib.sh"
load_instance
exec ssh "${SSH_OPTS[@]}" "ubuntu@${PUBLIC_IP}" "$@"
