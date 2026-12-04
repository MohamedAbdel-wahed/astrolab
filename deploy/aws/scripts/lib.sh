#!/bin/bash
# shellcheck shell=bash
cd "$(dirname "${BASH_SOURCE[0]}")/.."
AWS_DIR=$(pwd)
PROJECT_ROOT=$(git -C "$AWS_DIR" rev-parse --show-toplevel)
KEY_PATH="generated/ssh-key.pem"
KNOWN_HOSTS="generated/known_hosts"

die() { echo "ERROR: $*" >&2; exit 1; }

is_ipv4() { [[ "$1" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]]; }

detect_operator_ip() {
  local ip
  ip=$(curl -sf --max-time 10 https://checkip.amazonaws.com | tr -d '[:space:]') || true
  is_ipv4 "$ip" || die "Could not detect your public IPv4 address. SSH would be open to nobody."
  printf '%s\n' "$ip"
}

load_instance() {
  PUBLIC_IP=$(terraform output -raw public_ip 2>/dev/null) || true
  is_ipv4 "${PUBLIC_IP:-}" || die "No runner in this Terraform state. Run ./scripts/up.sh first."
  [ -s "$KEY_PATH" ] || die "$KEY_PATH missing. Run ./scripts/up.sh first."
  mkdir -p generated; touch "$KNOWN_HOSTS"
  SSH_OPTS=(
    -i "$KEY_PATH"
    -o StrictHostKeyChecking=accept-new
    -o UserKnownHostsFile="$KNOWN_HOSTS"
    -o IdentitiesOnly=yes
    -o ServerAliveInterval=30
    -o ServerAliveCountMax=10
  )
}

remote() { ssh "${SSH_OPTS[@]}" "ubuntu@${PUBLIC_IP}" "$@"; }

wait_for_bootstrap() {
  echo "Waiting for bootstrap (installs Rust, Go, PHP, Node, Docker, Caddy — a few minutes)..."
  local i
  for i in $(seq 1 90); do
    if remote 'test -f ~/.astrolab-bootstrap-failed' 2>/dev/null; then
      remote 'cat ~/.astrolab-bootstrap-failed' || true
      die "Bootstrap FAILED on the instance. Full log: ./scripts/logs.sh bootstrap"
    fi
    if remote 'test -f ~/.astrolab-bootstrap-complete' 2>/dev/null; then
      echo "Bootstrap complete."; return 0
    fi
    sleep 20
  done
  die "Bootstrap did not finish in 30 minutes. Check ./scripts/logs.sh bootstrap"
}
