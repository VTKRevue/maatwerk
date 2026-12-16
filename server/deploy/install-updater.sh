#!/usr/bin/env bash
# Once, on the server: sudo server/deploy/install-updater.sh
#
# Installs two systemd units that run server/deploy/update.sh --if-asked when Beheer → Versie asks for it (a file in
# server/data/update/). The app itself never gets Docker or git: it can only ask. The update runs as the owner of
# this checkout, exactly as by hand. No secrets: it only needs what update.sh already needs.
# Undo: sudo systemctl disable --now maatwerk-update.path && sudo rm /etc/systemd/system/maatwerk-update.*

set -euo pipefail

if [ "$(id -u)" != 0 ]; then
  echo "Met sudo: sudo $0" >&2
  exit 1
fi
repo=$(cd "$(dirname "$0")/../.." && pwd)
data="$repo/server/data"
[ -d "$data" ] || { echo "Geen $data: installeer Maatwerk eerst (server/README.md)." >&2; exit 1; }
# The app (the owner of data/, uid 10001) writes its requests in data/update/, so it could have put a link there.
if [ -L "$data/update" ] || { [ -e "$data/update" ] && [ ! -d "$data/update" ]; }; then
  echo "$data/update is geen gewone map: kijk na wat het is en verwijder het eerst." >&2
  exit 1
fi
mkdir -p "$data/update"
chown -h "$(stat -c %u:%g "$data")" "$data/update"

# No time limit: update.sh limits each of its own steps (and stopping it half-way helps no one).
cat >/etc/systemd/system/maatwerk-update.service <<EOF
[Unit]
Description=Maatwerk bijwerken (Beheer → Versie)

[Service]
Type=oneshot
ExecStart=$repo/server/deploy/update.sh --if-asked
TimeoutStartSec=infinity
EOF

cat >/etc/systemd/system/maatwerk-update.path <<EOF
[Unit]
Description=Maatwerk: wacht op een vraag uit Beheer → Versie

[Path]
PathExists=$data/update/request

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now maatwerk-update.path
echo "Klaar. Volgen: journalctl -fu maatwerk-update"
