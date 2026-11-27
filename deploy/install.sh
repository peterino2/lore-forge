#!/usr/bin/env bash
# Installs or upgrades lore-forge and loreserver as systemd services on Linux, behind Caddy.
#
#   sudo deploy/install.sh <hostname> [<email for Let's Encrypt>]
#
# Run it from a checkout of this repository on the server, after building and fetching as your
# own user:
#
#   cargo build --release -p lore-forge
#   scripts/fetch-lore.sh
#
# It installs the binaries and scripts under /opt/lore-forge, creates the `lore-forge` and
# `loreserver` system users, writes /etc/lore-forge/lore-forge.env and the secret key if they
# do not exist yet, installs the units and Caddy's site, and (re)starts everything. Running it
# again upgrades the binaries and units and keeps the settings, the key and all data.
# deploy/README.md describes the whole setup.

set -euo pipefail

say() { echo "install: $*" >&2; }
die() { say "$*"; exit 1; }

[ "$(uname -s)" = Linux ] || die "this installs systemd services on Linux"
[ "$(id -u)" = 0 ] || die "run it as root: sudo $0 $*"
[ $# -ge 1 ] && [ $# -le 2 ] || die "usage: $0 <hostname> [<email for Let's Encrypt>]"
HOST=$1
EMAIL=${2:-}
case "$HOST" in
  *[!A-Za-z0-9.-]* | .* | *. | '') die "$HOST is not a hostname" ;;
  localhost | *.local) die "use a public hostname that Let's Encrypt can reach" ;;
esac
command -v systemctl >/dev/null || die "systemd is required"
command -v caddy >/dev/null || die "install Caddy first: https://caddyserver.com/docs/install"
command -v rsync >/dev/null || die "install rsync first (the nightly backup needs it)"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
FORGE_BUILD="$ROOT/target/release/lore-forge"
[ -x "$FORGE_BUILD" ] || die "build lore-forge first, as your user: cargo build --release -p lore-forge"
# Prints the directory of the pinned, checksummed release, fetching it only if it is missing.
LORE_DIR="$(sudo -u "${SUDO_USER:-root}" "$ROOT/scripts/fetch-lore.sh")" || die "scripts/fetch-lore.sh failed"
for bin in lore loreserver; do [ -x "$LORE_DIR/$bin" ] || die "no $bin in $LORE_DIR"; done

ENV_FILE=/etc/lore-forge/lore-forge.env
if [ -f "$ENV_FILE" ]; then
  current=$(sed -n 's/^LORE_FORGE_HOST=//p' "$ENV_FILE")
  [ "$current" = "$HOST" ] || die "$ENV_FILE is for $current, not $HOST. The public URL must not change once people have logged in; edit the file by hand if you mean it"
fi

say "users"
for user in lore-forge loreserver; do
  id "$user" >/dev/null 2>&1 || useradd --system --user-group --no-create-home --home-dir /nonexistent \
    --shell /usr/sbin/nologin "$user"
done

say "binaries and scripts in /opt/lore-forge"
install -d -m 0755 /opt/lore-forge /opt/lore-forge/bin /opt/lore-forge/scripts
install -m 0755 "$FORGE_BUILD" /opt/lore-forge/bin/lore-forge.new
install -m 0755 "$LORE_DIR/loreserver" /opt/lore-forge/bin/loreserver.new
install -m 0755 "$LORE_DIR/lore" /opt/lore-forge/bin/lore.new
for bin in lore-forge loreserver lore; do mv -f "/opt/lore-forge/bin/$bin.new" "/opt/lore-forge/bin/$bin"; done
install -m 0755 "$ROOT/deploy/lore-forge-certs" /opt/lore-forge/bin/lore-forge-certs
install -m 0755 "$ROOT/scripts/backup.sh" "$ROOT/scripts/restore.sh" /opt/lore-forge/scripts/
install -m 0644 "$ROOT/deploy/README.md" /opt/lore-forge/README.md
ln -sfn /opt/lore-forge/bin/lore /usr/local/bin/lore

say "settings in /etc/lore-forge"
install -d -m 0755 /etc/lore-forge
if [ ! -f "$ENV_FILE" ]; then
  sed "s/@HOST@/$HOST/g" "$ROOT/deploy/lore-forge.env" >"$ENV_FILE"
  chmod 0644 "$ENV_FILE"
  say "wrote $ENV_FILE"
fi
if [ ! -s /etc/lore-forge/secret.key ]; then
  (umask 077 && /opt/lore-forge/bin/lore-forge generate-secret-key >/etc/lore-forge/secret.key)
  say "generated /etc/lore-forge/secret.key. COPY IT SOMEWHERE SAFE, apart from the backups:"
  say "a restore needs it, and nothing else can decrypt the token signing keys"
fi
chown root:root /etc/lore-forge/secret.key
chmod 0400 /etc/lore-forge/secret.key
install -d -m 0750 -o root -g loreserver /etc/loreserver /etc/loreserver/tls
install -d -m 0700 /var/backups/lore-forge

say "systemd units"
CADDY_CERTIFICATES=$(sed -n 's/^CADDY_CERTIFICATES=//p' "$ENV_FILE")
for unit in lore-forge.service loreserver.service lore-forge-certs.service lore-forge-backup.service lore-forge-backup.timer; do
  install -m 0644 "$ROOT/deploy/systemd/$unit" "/etc/systemd/system/$unit"
done
sed "s|@CERT@|$CADDY_CERTIFICATES/$HOST/$HOST.crt|" "$ROOT/deploy/systemd/lore-forge-certs.path" \
  >/etc/systemd/system/lore-forge-certs.path
systemctl daemon-reload

say "Caddy site"
if [ -n "$EMAIL" ]; then email_line="email $EMAIL"; else email_line="# no email given"; fi
sed -e "s/@HOST@/$HOST/g" -e "s/@EMAIL@/$email_line/" "$ROOT/deploy/lore-forge.caddy" >/etc/caddy/lore-forge.caddy
if ! grep -qxF "import /etc/caddy/lore-forge.caddy" /etc/caddy/Caddyfile 2>/dev/null; then
  printf '\nimport /etc/caddy/lore-forge.caddy\n' >>/etc/caddy/Caddyfile
  say "added an import of /etc/caddy/lore-forge.caddy to /etc/caddy/Caddyfile"
fi
caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile >/dev/null || die "Caddy rejects /etc/caddy/Caddyfile"

say "starting"
systemctl enable caddy lore-forge.service loreserver.service lore-forge-certs.path lore-forge-backup.timer >/dev/null
systemctl reload-or-restart caddy
systemctl restart lore-forge.service
for _ in $(seq 1 50); do
  curl -fsS http://127.0.0.1:8080/.well-known/openid-configuration >/dev/null 2>&1 && break
  sleep 0.2
done
curl -fsS http://127.0.0.1:8080/.well-known/openid-configuration >/dev/null 2>&1 \
  || die "lore-forge did not start: journalctl -u lore-forge"
systemctl start lore-forge-certs.path
# Until Caddy has the certificate loreserver fails to start and systemd retries every 10 s.
systemctl restart loreserver.service || true

cat >&2 <<EOF

lore-forge is installed for $HOST.

  - Open these ports: 80/tcp and 443/tcp (Caddy), 41337/tcp and 41337/udp (loreserver).
    With ufw: ufw allow 80,443/tcp && ufw allow 41337
  - Check loreserver once Caddy has its certificate: systemctl status loreserver
  - Open https://$HOST to create the owner account (first visit only).
  - Sign the Lore CLI in: lore auth login lores://$HOST:41337
  - Backups run nightly into /var/backups/lore-forge (systemctl list-timers lore-forge-backup).
    Copy them off this machine, and keep /etc/lore-forge/secret.key somewhere else again.
EOF
