#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/lib.sh"
load_instance
case "${1:-bootstrap}" in
  bootstrap) remote 'sudo tail -n 200 /var/log/astrolab-bootstrap.log' ;;
  caddy)     remote 'sudo journalctl -u caddy -n 200 --no-pager' ;;
  *)         die "usage: logs.sh [bootstrap|caddy]" ;;
esac
