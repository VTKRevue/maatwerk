#!/usr/bin/env bash
# fetch.sh: download the pinned General MIDI SoundFont (pin.env) to $MW_DEPS, for the release packages (shipped
# next to the app; the Linux installers put it into ~/.local/share/maatwerk/soundfonts/) and for the MIDI tests
# (they find it in $MW_DEPS).
#
# Usage: third_party/soundfont/fetch.sh [--dest <dir>]
#   --dest DIR   output directory (default: $MW_DEPS/soundfont-$SOUNDFONT_NAME-$SOUNDFONT_VERSION).
#                Result: DIR/$SOUNDFONT_FILE.
#
# The tarball and the .sf2 are both checked against their pinned sha256 before anything is kept. An existing DIR
# whose stamp (.mw-pin) names the pinned sha256 is kept as is. Nothing is written into the repository.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=pin.env
. "$HERE/pin.env"

DEST=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --dest) DEST="$2"; shift 2 ;;
    -h|--help) sed -n '2,11p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "fetch.sh: unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [[ -z "$DEST" ]]; then
  [[ -n "${MW_DEPS:-}" ]] || { echo "fetch.sh: set MW_DEPS (source scripts/env.sh) or pass --dest" >&2; exit 2; }
  DEST="$MW_DEPS/soundfont-$SOUNDFONT_NAME-$SOUNDFONT_VERSION"
fi
[[ "${MW_PROTECT_HOME:-}" == 1 ]] && case "$(realpath -m -- "$DEST")/" in
  "$(realpath -m -- "$HOME")"/*) echo "fetch.sh: refusing to write into \$HOME (quota): $DEST" >&2; exit 2 ;;
esac

if [[ -f "$DEST/$SOUNDFONT_FILE" ]] && grep -qx "SOUNDFONT_SHA256=$SOUNDFONT_SHA256" "$DEST/.mw-pin" 2>/dev/null; then
  echo "fetch.sh: $DEST already has $SOUNDFONT_FILE"
  exit 0
fi
if [[ -e "$DEST" ]]; then
  echo "fetch.sh: $DEST exists but does not match the pin; remove it by hand (rm -r -- '$DEST') and run again" >&2
  exit 1
fi

mkdir -p "$(dirname "$DEST")"
WORK="$(mktemp -d "$(dirname "$DEST")/.soundfont-fetch.XXXXXX")"
trap 'rm -rf -- "${WORK:?}"' EXIT
echo "fetch.sh: $SOUNDFONT_NAME $SOUNDFONT_VERSION ← $SOUNDFONT_URL"
curl -fsSL --retry 3 -o "$WORK/src.tar.gz" "$SOUNDFONT_URL"
have="$(sha256sum "$WORK/src.tar.gz" | cut -d' ' -f1)"
[[ "$have" == "$SOUNDFONT_TAR_SHA256" ]] \
  || { echo "fetch.sh: tarball sha256 $have does not match the pin $SOUNDFONT_TAR_SHA256" >&2; exit 1; }
mkdir -p "$WORK/unpacked" "$WORK/out"
tar -xz -C "$WORK/unpacked" <"$WORK/src.tar.gz"  # stdin: GNU tar reads "D:/..." (Windows) as a remote host
# The tarball holds one folder (timgm6mb-soundfont_<version>/) with the .sf2.
install -m 0644 "$WORK"/unpacked/*/"$SOUNDFONT_FILE" "$WORK/out/"
have="$(sha256sum "$WORK/out/$SOUNDFONT_FILE" | cut -d' ' -f1)"
[[ "$have" == "$SOUNDFONT_SHA256" ]] \
  || { echo "fetch.sh: $SOUNDFONT_FILE sha256 $have does not match the pin $SOUNDFONT_SHA256" >&2; exit 1; }
printf 'SOUNDFONT_VERSION=%s\nSOUNDFONT_SHA256=%s\n' "$SOUNDFONT_VERSION" "$SOUNDFONT_SHA256" >"$WORK/out/.mw-pin"
mv -T -- "$WORK/out" "$DEST"
echo "fetch.sh: done: $DEST/$SOUNDFONT_FILE"
