#!/usr/bin/env bash
# Run a command on the runner inside the repo, with the full toolchain on PATH.
#   ./scripts/run.sh verify            -> the whole verification suite
#   ./scripts/run.sh 'cargo test --all'
set -euo pipefail
source "$(dirname "$0")/lib.sh"
load_instance

CMD=${1:-verify}
if [ "$CMD" = verify ]; then CMD='./scripts/verify.sh'; fi

# shellcheck disable=SC2029
remote "bash -lc 'set -euo pipefail
  export PATH=\$HOME/.cargo/bin:\$HOME/.local/bin:/usr/local/go/bin:\$PATH
  cd /srv/astrolab
  df -h . | tail -1
  $CMD'"
