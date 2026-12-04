#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib.sh"
load_instance
remote "bash -lc 'set -euo pipefail
  export PATH=\$HOME/.cargo/bin:\$HOME/.local/bin:/usr/local/go/bin:\$PATH
  cd /srv/astrolab
  nproc; free -h | head -2; df -h . | tail -1
  ${1:?usage: run.sh <command>}'"
