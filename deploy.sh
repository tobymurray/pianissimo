#!/usr/bin/env bash
# Build, copy the binary + systemd unit to the Pi, and (re)start the service.
#   PI_HOST      overrides the ssh host       (default: piano-pi)
#   DEPLOY_USER  account the service runs as   (default: the Pi's login user)
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
PI="${PI_HOST:-piano-pi}"
DEPLOY_USER="${DEPLOY_USER:-$(ssh "$PI" whoami)}"
BIN="$HERE/target/aarch64-unknown-linux-gnu/release/pianissimo"

"$HERE/build.sh"

# Fill the unit's __DEPLOY_USER__ placeholder for this deployment.
unit="$(mktemp)"
sed "s/__DEPLOY_USER__/$DEPLOY_USER/g" "$HERE/pianissimo.service" > "$unit"

ssh "$PI" 'mkdir -p ~/.local/bin'
# Copy to a temp name and mv into place: replacing the directory entry works
# even while the old binary is running (an in-place scp would hit ETXTBSY).
scp "$BIN" "$PI:.local/bin/pianissimo.new"
scp "$unit" "$PI:/tmp/pianissimo.service"
rm -f "$unit"
ssh "$PI" 'mv ~/.local/bin/pianissimo.new ~/.local/bin/pianissimo'
ssh "$PI" '
  sudo mv /tmp/pianissimo.service /etc/systemd/system/pianissimo.service &&
  sudo systemctl daemon-reload &&
  sudo systemctl enable pianissimo.service &&
  sudo systemctl restart pianissimo.service &&
  sleep 1 &&
  systemctl --no-pager --full status pianissimo.service | head -15
'
