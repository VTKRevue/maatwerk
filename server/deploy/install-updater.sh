#!/usr/bin/env bash
# Once, on the server (and again after an update that changes this script): sudo server/deploy/install-updater.sh
#
# Makes the two folders through which Beheer → Versie asks for an update and reads how it went (deploy/update.sh says
# what is in them), and installs two systemd units that run server/deploy/update.sh --if-asked when the app asks:
#   server/update/           the checkout owner's; not mounted into the container
#   server/update/request/   the app's (uid 10001, server/Dockerfile): mounted read-write at /update/request
#   server/update/status/    the checkout owner's: mounted read-only at /update/status
# The app itself never gets Docker or git: it can only ask. The update runs as the owner of this checkout, exactly as
# by hand. No secrets: it only needs what update.sh already needs. (0.7.2's server/data/update/ is no longer used.)
# Undo: sudo systemctl disable --now maatwerk-update.path && sudo rm /etc/systemd/system/maatwerk-update.*

set -euo pipefail

if [ "$(id -u)" != 0 ]; then
  echo "Met sudo: sudo $0" >&2
  exit 1
fi
repo=$(cd "$(dirname "$0")/../.." && pwd)
server="$repo/server"
units="${UNIT_DIR:-/etc/systemd/system}"  # (another folder only in the tests; sudo does not pass it on)
app=10001:10001                           # the app's uid and gid (server/Dockerfile)
owner="$(stat -c %u:%g "$repo")"
[ -d "$server/data" ] || { echo "Geen $server/data: installeer Maatwerk eerst (server/README.md)." >&2; exit 1; }
[ "${owner%:*}" != 0 ] || { echo "$repo is van root: de checkout hoort van een gewone gebruiker te zijn." >&2; exit 1; }
for d in update update/request update/status; do
  if [ -L "$server/$d" ] || { [ -e "$server/$d" ] && [ ! -d "$server/$d" ]; }; then
    echo "$server/$d is geen gewone map: kijk na wat het is en verwijder het eerst." >&2
    exit 1
  fi
done
# (docker compose up makes the mounted folders itself, as root, when they are missing: so also when they exist)
mkdir -p "$server/update/request" "$server/update/status"
chown -h "$owner" "$server/update" "$server/update/status"
chown -h "$app" "$server/update/request"
chmod 755 "$server/update" "$server/update/request" "$server/update/status"

# No time limit: update.sh limits each of its own steps (and stopping it half-way helps no one).
cat >"$units/maatwerk-update.service" <<EOF
[Unit]
Description=Maatwerk bijwerken (Beheer → Versie)
# The app can ask again and again: at most ten runs an hour (after that systemd stops the path unit as well;
# sudo systemctl reset-failed maatwerk-update.path maatwerk-update.service && sudo systemctl start maatwerk-update.path)
StartLimitIntervalSec=1h
StartLimitBurst=10

[Service]
Type=oneshot
ExecStart=$server/deploy/update.sh --if-asked
TimeoutStartSec=infinity
EOF

cat >"$units/maatwerk-update.path" <<EOF
[Unit]
Description=Maatwerk: wacht op een vraag uit Beheer → Versie

[Path]
DirectoryNotEmpty=$server/update/request

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable maatwerk-update.path
systemctl restart maatwerk-update.path  # (an older unit watched data/update/request)
echo "Klaar. Volgen: journalctl -fu maatwerk-update"
