#!/bin/bash
set -euxo pipefail
exec > >(tee -a /var/log/astrolab-bench-bootstrap.log) 2>&1

# HARD STOP, armed before anything else can fail. Paired with
# instance_initiated_shutdown_behavior = "terminate", this terminates the
# instance ${hard_stop_minutes} minutes after boot no matter what happens next —
# including a bootstrap failure, a hung benchmark, or the operator losing access.
shutdown -h +${hard_stop_minutes} "astrolab benchmark hard stop" || true
echo "hard stop armed: terminating in ${hard_stop_minutes} minutes" > /home/ubuntu/.astrolab-hard-stop
chown ubuntu:ubuntu /home/ubuntu/.astrolab-hard-stop

MARKER_OK=/home/ubuntu/.astrolab-bootstrap-complete
MARKER_FAILED=/home/ubuntu/.astrolab-bootstrap-failed
rm -f "$MARKER_FAILED"
trap 'echo "bootstrap failed at line $LINENO: $BASH_COMMAND" > "$MARKER_FAILED"; chown ubuntu:ubuntu "$MARKER_FAILED"' ERR

export DEBIAN_FRONTEND=noninteractive
APT=(apt-get -y -o DPkg::Lock::Timeout=900)
"$${APT[@]}" update
"$${APT[@]}" install ca-certificates curl gnupg rsync git jq unzip pkg-config build-essential cmake

# Docker: the OFFICIAL benchmark runs inside --cpus=2 --memory=2g regardless of host size,
# so the published figure still describes the brief's target hardware.
install -m 0755 -d /etc/apt/keyrings
. /etc/os-release
curl -fsSL https://download.docker.com/linux/ubuntu/gpg -o /etc/apt/keyrings/docker.asc
chmod a+r /etc/apt/keyrings/docker.asc
echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/ubuntu $${VERSION_CODENAME} stable" \
  > /etc/apt/sources.list.d/docker.list
"$${APT[@]}" update
"$${APT[@]}" install docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
systemctl enable --now docker
usermod -aG docker ubuntu

# Rust, pinned by the repo's rust-toolchain.toml on first use inside it.
su - ubuntu -c "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal -c rustfmt -c clippy"
su - ubuntu -c '~/.cargo/bin/cargo install --root ~/.local cargo-mutants --locked' || \
  echo "WARN: cargo-mutants install failed" >> /home/ubuntu/.astrolab-bootstrap-warnings
su - ubuntu -c "curl -fsSL https://astral.sh/uv/install.sh | sh"

install -d -o ubuntu -g ubuntu -m 0755 /srv/astrolab /srv/astrolab-results
nproc; free -h; df -h /

trap - ERR
touch "$MARKER_OK"
chown ubuntu:ubuntu "$MARKER_OK"
echo "Astrolab benchmark host ready"
