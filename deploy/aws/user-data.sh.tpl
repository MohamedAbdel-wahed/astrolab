#!/bin/bash
set -euxo pipefail

exec > >(tee -a /var/log/astrolab-bootstrap.log) 2>&1
MARKER_OK=/home/ubuntu/.astrolab-bootstrap-complete
MARKER_FAILED=/home/ubuntu/.astrolab-bootstrap-failed
rm -f "$MARKER_FAILED"
trap 'echo "bootstrap failed at line $LINENO: $BASH_COMMAND" > "$MARKER_FAILED"; chown ubuntu:ubuntu "$MARKER_FAILED"' ERR

export DEBIAN_FRONTEND=noninteractive
APT=(apt-get -y -o DPkg::Lock::Timeout=900)

# Swap first: linking a Polars-sized dependency tree can exceed RAM and get OOM-killed.
if ! swapon --show=NAME --noheadings | grep -qx /swapfile; then
  if [ ! -f /swapfile ]; then
    fallocate -l "${swap_gb}G" /swapfile
    chmod 600 /swapfile
    mkswap /swapfile
  fi
  swapon /swapfile
fi
grep -q '^/swapfile ' /etc/fstab || echo '/swapfile none swap sw 0 0' >> /etc/fstab
echo 'vm.swappiness=10' > /etc/sysctl.d/99-astrolab-swap.conf
sysctl --system >/dev/null

"$${APT[@]}" update
"$${APT[@]}" install ca-certificates curl gnupg rsync git jq unzip pkg-config build-essential cmake

# ---- Docker: verification check 10 runs the perf benchmark inside
#      --cpus=2 --memory=2g so the published numbers match the brief's hardware.
install -m 0755 -d /etc/apt/keyrings
. /etc/os-release
curl -fsSL https://download.docker.com/linux/ubuntu/gpg -o /etc/apt/keyrings/docker.asc
chmod a+r /etc/apt/keyrings/docker.asc
echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/ubuntu $${VERSION_CODENAME} stable" \
  > /etc/apt/sources.list.d/docker.list
install -m 0755 -d /etc/docker
cat > /etc/docker/daemon.json <<'JSON'
{ "log-driver": "json-file", "log-opts": { "max-size": "20m", "max-file": "3" } }
JSON

# ---- Caddy: serves the Phase 6 demo once it exists.
curl -1sLf https://dl.cloudsmith.io/public/caddy/stable/gpg.key \
  | gpg --batch --yes --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
curl -1sLf https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt \
  > /etc/apt/sources.list.d/caddy-stable.list
chmod o+r /usr/share/keyrings/caddy-stable-archive-keyring.gpg /etc/apt/sources.list.d/caddy-stable.list

# ---- PHP 8.3 + Composer for the Laravel adapter (Phase 3) and the demo.
"$${APT[@]}" install php8.3-cli php8.3-mbstring php8.3-xml php8.3-curl php8.3-zip php8.3-sqlite3 php8.3-bcmath

"$${APT[@]}" update
"$${APT[@]}" install docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin caddy

systemctl enable --now docker
usermod -aG docker ubuntu
systemctl enable caddy

curl -fsSL https://getcomposer.org/installer -o /tmp/composer-setup.php
# cloud-init runs with no HOME and Composer's installer refuses without it:
# "The HOME or COMPOSER_HOME environment variable must be set for composer to run correctly"
HOME=/root COMPOSER_HOME=/root/.composer php /tmp/composer-setup.php \
  --install-dir=/usr/local/bin --filename=composer
rm -f /tmp/composer-setup.php

# ---- Go: Laravel Go v0.5 needs >= 1.27 (docs/upstream-versions.md). Pin an
#      explicit version rather than "latest" so a CI run is reproducible.
GO_VER=1.27.4
curl -fsSL "https://go.dev/dl/go$${GO_VER}.linux-amd64.tar.gz" -o /tmp/go.tgz
rm -rf /usr/local/go && tar -C /usr/local -xzf /tmp/go.tgz && rm -f /tmp/go.tgz
echo 'export PATH=/usr/local/go/bin:$PATH' > /etc/profile.d/go.sh

# ---- Node 22 for the Inertia + React dashboard (Phase 6).
curl -fsSL https://deb.nodesource.com/setup_22.x | bash -
"$${APT[@]}" install nodejs

# ---- Rust via rustup as the ubuntu user. The repo's rust-toolchain.toml pins
#      1.100.1 and rustup installs it on first use inside the repo.
su - ubuntu -c "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal -c rustfmt -c clippy"
su - ubuntu -c '~/.cargo/bin/cargo install --root ~/.local cargo-audit cargo-deny cargo-mutants --locked' || \
  echo "WARN: cargo tool install failed; verify.sh will report 1f/1g/2 as SKIP" >> /home/ubuntu/.astrolab-bootstrap-warnings

# ---- uv: the DuckDB oracle (check 3) runs via `uv run --with duckdb`, which
#      keeps DuckDB out of the system package set.
su - ubuntu -c "curl -fsSL https://astral.sh/uv/install.sh | sh"

install -d -o ubuntu -g ubuntu -m 0755 /srv/astrolab

docker --version
docker compose version
caddy version
php -v | head -1
composer --version
/usr/local/go/bin/go version
node --version

trap - ERR
touch "$MARKER_OK"
chown ubuntu:ubuntu "$MARKER_OK"
echo "Astrolab runner bootstrap complete"
