#!/usr/bin/env bash
# update-linux.sh: bring an installed Maatwerk (Linux) up to the latest GitHub release.
# Checks the latest release; if it is newer than `maatwerk --version`, downloads the Linux tarball, checks it
# against the release's SHA256SUMS.txt and runs its install.sh (same places as before: ~/.local, the previous
# binary kept as ~/.local/bin/maatwerk.prev). Downloads go to a temporary folder that is removed afterwards.
#
#   bash update-linux.sh            # update if there is a newer version
#   bash update-linux.sh --force    # install the latest release even if it is not newer
set -euo pipefail
REPO=VTKRevue/maatwerk
FORCE=0
[[ "${1:-}" == "--force" ]] && FORCE=1

# Latest release: github.com/<repo>/releases/latest redirects to .../releases/tag/v<version> (no API, no jq).
url="$(curl -fsSI -o /dev/null -w '%{redirect_url}' "https://github.com/$REPO/releases/latest")" \
  || { echo "GitHub niet bereikbaar."; exit 1; }
tag="${url##*/}"
latest="${tag#v}"
[[ "$latest" =~ ^[0-9]+(\.[0-9]+)*$ ]] || { echo "Kon de laatste versie niet bepalen ($url)."; exit 1; }

# Installed version: `maatwerk --version` prints "maatwerk 0.4.2".
EXE="$HOME/.local/bin/maatwerk"
[[ -x "$EXE" ]] || EXE="$(command -v maatwerk || true)"
current=""
[[ -n "$EXE" ]] && current="$("$EXE" --version 2>/dev/null | awk 'NR==1 {print $2}')" || true

echo "Geïnstalleerd: ${current:-geen}   Laatste release: $latest"
if [[ -n "$current" && $FORCE -eq 0 ]]; then
  newest="$(printf '%s\n%s\n' "$current" "$latest" | sort -V | tail -n1)"
  if [[ "$current" == "$latest" || "$newest" == "$current" ]]; then
    echo "Je hebt de laatste versie al."
    exit 0
  fi
fi

TMP="$(mktemp -d)"
trap 'rm -rf -- "${TMP:?}"' EXIT
ARCHIVE="maatwerk-$latest-linux-x86_64.tar.gz"
BASE="https://github.com/$REPO/releases/download/$tag"
echo "Downloaden: $ARCHIVE …"
curl -fL --progress-bar -o "$TMP/$ARCHIVE" "$BASE/$ARCHIVE"
curl -fsSL -o "$TMP/SHA256SUMS.txt" "$BASE/SHA256SUMS.txt"

want="$(awk -v f="$ARCHIVE" '$2 == f {print $1}' "$TMP/SHA256SUMS.txt")"
have="$(sha256sum "$TMP/$ARCHIVE" | cut -d' ' -f1)"
[[ -n "$want" && "$want" == "$have" ]] || { echo "Checksum klopt niet; niets geïnstalleerd."; exit 1; }

tar -C "$TMP" -xzf "$TMP/$ARCHIVE"
(cd "$TMP/maatwerk-$latest" && ./install.sh)

echo "Maatwerk $latest is geïnstalleerd. Draait Maatwerk nog? Sluit het en start het opnieuw."
