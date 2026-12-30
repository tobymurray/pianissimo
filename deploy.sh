#!/usr/bin/env bash
# Build on the development host and install the recorder and web service on the Pi.
# PI_HOST and SSH_CONFIG select the SSH destination. PIANISSIMO_WEB_BIND,
# PIANISSIMO_WEB_PREFIX, and PIANISSIMO_WEB_HOSTNAME configure the first install.
# PIANISSIMO_WEB_SCOPE selects auto, system, or user systemd installation.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
PI="${PI_HOST:-piano-pi}"
ssh_options=()
if [[ -n "${SSH_CONFIG:-}" ]]; then
    ssh_options+=(-F "$SSH_CONFIG")
fi
remote() { ssh "${ssh_options[@]}" "$PI" "$@"; }

read -r login lan_ip deploy_home < <(remote '
    set -- $SSH_CONNECTION
    printf "%s %s %s\n" "$(whoami)" "$3" "$HOME"
')
DEPLOY_USER="${DEPLOY_USER:-$login}"
if [[ "$DEPLOY_USER" != "$login" ]]; then
    echo "Connect to the Pi as $DEPLOY_USER to deploy to that account." >&2
    exit 1
fi
[[ "$DEPLOY_USER" =~ ^[a-z_][a-z0-9_-]*$ && "$deploy_home" =~ ^/[a-zA-Z0-9_./-]+$ ]]
bind="${PIANISSIMO_WEB_BIND:-$lan_ip:8765}"
prefix="${PIANISSIMO_WEB_PREFIX:-24}"
hostname="${PIANISSIMO_WEB_HOSTNAME:-piano-pi.local}"
scope="${PIANISSIMO_WEB_SCOPE:-auto}"
[[ "$scope" == auto || "$scope" == system || "$scope" == user ]]
[[ "$bind" =~ ^[0-9.]+:[0-9]+$ && "$prefix" =~ ^[0-9]+$ && "$hostname" =~ ^[a-zA-Z0-9.-]+$ ]]

"$HERE/build.sh"
staging="$(mktemp -d)"
remote_staging=""
cleanup() {
    rm -rf -- "$staging"
    if [[ -n "$remote_staging" ]]; then
        remote "rm -rf -- '$remote_staging'" || true
    fi
}
trap cleanup EXIT

sed "s/__DEPLOY_USER__/$DEPLOY_USER/g" "$HERE/pianissimo.service" > "$staging/pianissimo.service"
sed -e "s/__DEPLOY_USER__/$DEPLOY_USER/g" -e "s|__DEPLOY_HOME__|$deploy_home|g" \
    "$HERE/pianissimo-web.service" > "$staging/pianissimo-web.service"
printf 'PIANISSIMO_WEB_BIND=%s\nPIANISSIMO_WEB_PREFIX=%s\nPIANISSIMO_WEB_HOSTNAME=%s\n' \
    "$bind" "$prefix" "$hostname" > "$staging/web.env"
tar -C "$HERE/target/pianissimo-web" -czf "$staging/web.tar.gz" .
remote_staging="$(remote 'mktemp -d /tmp/pianissimo-deploy.XXXXXXXX')"
scp "${ssh_options[@]}" \
    "$HERE/target/aarch64-unknown-linux-gnu/release/"{pianissimo,pianissimo-web} \
    "$staging/"{pianissimo.service,pianissimo-web.service,web.env,web.tar.gz} "$PI:$remote_staging/"

remote "bash -s -- '$remote_staging' '$scope'" <<'REMOTE'
set -euo pipefail
staging="$1"
scope="$2"
data="$HOME/.local/share/pianissimo"
if [[ "$scope" == auto ]]; then
    if systemctl cat pianissimo-web.service >/dev/null 2>&1 || sudo -n true 2>/dev/null; then
        scope=system
    else
        scope=user
    fi
fi
if [[ "$scope" == system ]]; then
    sudo -n true
    config=/etc/pianissimo/web.env
    webctl=(sudo -n systemctl)
else
    systemctl --user show-environment >/dev/null
    if [[ "$(loginctl show-user "$USER" -p Linger --value)" != yes ]]; then
        loginctl --no-ask-password enable-linger "$USER"
    fi
    config="$HOME/.config/pianissimo/web.env"
    webctl=(systemctl --user)
    sed -i -e '/^Wants=network-online.target$/d' -e '/^After=/d' -e '/^User=/d' \
        -e 's|^EnvironmentFile=.*|EnvironmentFile=-%h/.config/pianissimo/web.env|' \
        -e 's|^WantedBy=.*|WantedBy=default.target|' "$staging/pianissimo-web.service"
fi

mkdir -p "$HOME/.local/bin" "$data"
pid=0
if systemctl cat pianissimo.service >/dev/null 2>&1; then
    # Keep the installed recorder unit and any local overrides.
    exec_start="$(systemctl show pianissimo.service -p ExecStart --value)"
    if [[ "$exec_start" != *"path=$HOME/.local/bin/pianissimo ;"* ]]; then
        echo "The existing recorder uses a different ExecStart path." >&2
        exit 1
    fi
    pid="$(systemctl show pianissimo.service -p MainPID --value)"
else
    if [[ "$scope" == user ]]; then
        echo "Install the system recorder service first with an account that has sudo access." >&2
        exit 1
    fi
    sudo -n install -m 0644 "$staging/pianissimo.service" /etc/systemd/system/pianissimo.service
fi

restart_recorder=false
read -r digest _ < <(sha256sum "$staging/pianissimo")
installed="$HOME/.local/bin/pianissimo"
stamp="$data/recorder-release"
if [[ "$pid" != 0 ]] && ! cmp -s "$staging/pianissimo" "/proc/$pid/exe" &&
    { ! cmp -s "$staging/pianissimo" "$installed" || [[ "$(cat "$stamp" 2>/dev/null || true)" != "$digest" ]]; }; then
    invocation="$(systemctl show pianissimo.service -p InvocationID --value)"
    last="$(journalctl "_SYSTEMD_INVOCATION_ID=$invocation" --no-pager -o cat |
        awk '/recording STARTED|recording STOPPED|piano disconnected|write failed/{line=$0} END{print line}')"
    if [[ "$last" == *"recording STARTED"* ]]; then
        echo "Finish the current piano recording before redeploying the recorder." >&2
        exit 1
    fi
    restart_recorder=true
fi
if [[ "$scope" == user ]] && ! systemctl is-active --quiet pianissimo.service; then
    echo "Start the existing system recorder service before deploying in user mode." >&2
    exit 1
fi
if ! cmp -s "$staging/pianissimo" "$HOME/.local/bin/pianissimo"; then
    install -m 0755 "$staging/pianissimo" "$HOME/.local/bin/pianissimo.new"
    mv -f "$HOME/.local/bin/pianissimo.new" "$HOME/.local/bin/pianissimo"
fi
install -m 0755 "$staging/pianissimo-web" "$HOME/.local/bin/pianissimo-web.new"
mv -f "$HOME/.local/bin/pianissimo-web.new" "$HOME/.local/bin/pianissimo-web"

assets="$(mktemp -d "$data/web.XXXXXXXX")"
chmod 0755 "$assets"
tar -xzf "$staging/web.tar.gz" -C "$assets"
test -f "$assets/index.html"
ln -sfn "${assets##*/}" "$data/web.new"
mv -Tf "$data/web.new" "$data/web"

if [[ ! -f "$config" ]]; then
    # Copy only the recorder settings the web service needs for its read-only library and control client.
    if [[ "$pid" != 0 && -r "/proc/$pid/environ" ]]; then
        python3 - "$pid" >> "$staging/web.env" <<'PY'
import shlex
import subprocess
import sys
from pathlib import Path

pid = sys.argv[1]
try:
    entries = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
except (FileNotFoundError, PermissionError):
    properties = subprocess.check_output(
        ["systemctl", "show", "pianissimo.service", "--property=Environment", "--value"],
        text=True,
    )
    entries = [value.encode() for value in shlex.split(properties)]
for entry in entries:
    key, _, value = entry.partition(b"=")
    if key not in (b"PIANISSIMO_REC_DIR", b"PIANISSIMO_SOCKET"):
        continue
    text = value.decode()
    if "\n" in text or "\r" in text:
        raise SystemExit(f"Configure {key.decode()} in /etc/pianissimo/web.env manually.")
    escaped = text.replace("\\", "\\\\").replace('"', '\\"')
    print(f'{key.decode()}="{escaped}"')
PY
    fi
    if [[ "$scope" == system ]]; then
        sudo -n install -D -m 0644 "$staging/web.env" "$config"
    else
        install -D -m 0600 "$staging/web.env" "$config"
    fi
fi
if [[ "$scope" == system ]]; then
    sudo -n install -m 0644 "$staging/pianissimo-web.service" /etc/systemd/system/pianissimo-web.service
    sudo -n systemctl daemon-reload
    sudo -n systemctl enable pianissimo.service
    if "$restart_recorder"; then
        sudo -n systemctl restart pianissimo.service
    else
        sudo -n systemctl start pianissimo.service
    fi
else
    install -D -m 0644 "$staging/pianissimo-web.service" "$HOME/.config/systemd/user/pianissimo-web.service"
    if "$restart_recorder"; then
        # The existing system unit runs as this account and has Restart=always.
        [[ "$(systemctl show pianissimo.service -p Restart --value)" == always ]]
        kill -TERM "$pid"
        for attempt in {1..60}; do
            next="$(systemctl show pianissimo.service -p MainPID --value)"
            if [[ "$next" != 0 && "$next" != "$pid" ]]; then break; fi
            sleep .2
        done
        [[ "$next" != 0 && "$next" != "$pid" ]]
    fi
fi
"${webctl[@]}" daemon-reload
"${webctl[@]}" enable pianissimo-web.service
"${webctl[@]}" restart pianissimo-web.service
systemctl is-active pianissimo.service
printf '%s\n' "$digest" > "$stamp"
"${webctl[@]}" is-active pianissimo-web.service
printf 'Web service (%s). Settings in %s\n' "$scope" "$config"
grep '^PIANISSIMO_WEB_BIND=' "$config" || true
REMOTE
