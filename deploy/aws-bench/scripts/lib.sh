#!/bin/bash
# shellcheck shell=bash
cd "$(dirname "${BASH_SOURCE[0]}")/.."
BENCH_DIR=$PWD
PROJECT_ROOT=$(git -C "$BENCH_DIR" rev-parse --show-toplevel)
KEY_PATH="generated/ssh-key.pem"
KNOWN_HOSTS="generated/known_hosts"
TAG_FILTERS=(--filters "Name=tag:Project,Values=astrolab-bench")

die() { echo "ERROR: $*" >&2; exit 1; }
is_ipv4() { [[ "$1" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]]; }

detect_operator_ip() {
  local ip
  ip=$(curl -sf --max-time 10 https://checkip.amazonaws.com | tr -d '[:space:]') || true
  is_ipv4 "$ip" || die "Could not detect your public IPv4 address."
  printf '%s\n' "$ip"
}

load_instance() {
  PUBLIC_IP=$(terraform output -raw public_ip 2>/dev/null) || true
  is_ipv4 "${PUBLIC_IP:-}" || die "No bench host in this state. Run ./scripts/up.sh first."
  mkdir -p generated; touch "$KNOWN_HOSTS"
  SSH_OPTS=(-i "$KEY_PATH" -o StrictHostKeyChecking=accept-new
            -o UserKnownHostsFile="$KNOWN_HOSTS" -o IdentitiesOnly=yes
            -o ServerAliveInterval=30 -o ServerAliveCountMax=10)
}
remote() { ssh "${SSH_OPTS[@]}" "ubuntu@${PUBLIC_IP}" "$@"; }
