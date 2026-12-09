#!/usr/bin/env bash
# fetch.sh: download the pinned uv binary (pin.env) to $MW_DEPS, for a build with analysis (shipped with the
# workers; the app or the installer puts it in the data folder as bin/uv, on Windows bin\uv.exe).
#
# Usage: third_party/uv/fetch.sh [--platform linux|windows] [--dest <dir>]
#   --platform   linux (default): the musl build → DIR/uv and DIR/uvx; windows: the MSVC build → DIR/uv.exe
#   --dest DIR   output directory (default: $MW_DEPS/uv-$UV_VERSION, for windows $MW_DEPS/uv-$UV_VERSION-windows)
#
# The release archive is checked against the pinned sha256 before anything is unpacked. An existing DIR whose
# stamp (.mw-pin) names the pinned sha256 is kept as is. Nothing is written into the repository.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=pin.env
. "$HERE/pin.env"

DEST="" PLATFORM=linux
while [[ $# -gt 0 ]]; do
  case "$1" in
    --dest) DEST="$2"; shift 2 ;;
    --platform) PLATFORM="$2"; shift 2 ;;
    -h|--help) sed -n '2,10p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "fetch.sh: unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$PLATFORM" in
  linux) ASSET="$UV_ASSET" URL="$UV_URL" SHA="$UV_SHA256" SUFFIX="" EXE=uv ;;
  windows) ASSET="$UV_WIN_ASSET" URL="$UV_WIN_URL" SHA="$UV_WIN_SHA256" SUFFIX="-windows" EXE=uv.exe ;;
  *) echo "fetch.sh: --platform linux or windows, not $PLATFORM" >&2; exit 2 ;;
esac
if [[ -z "$DEST" ]]; then
  [[ -n "${MW_DEPS:-}" ]] || { echo "fetch.sh: set MW_DEPS (source scripts/env.sh) or pass --dest" >&2; exit 2; }
  DEST="$MW_DEPS/uv-$UV_VERSION$SUFFIX"
fi
[[ "${MW_PROTECT_HOME:-}" == 1 ]] && case "$(realpath -m -- "$DEST")/" in
  "$(realpath -m -- "$HOME")"/*) echo "fetch.sh: refusing to write into \$HOME (quota): $DEST" >&2; exit 2 ;;
esac

if [[ -f "$DEST/$EXE" ]] && grep -qx "UV_SHA256=$SHA" "$DEST/.mw-pin" 2>/dev/null; then
  echo "fetch.sh: $DEST already has uv $UV_VERSION ($PLATFORM)"
  exit 0
fi
if [[ -e "$DEST" ]]; then
  echo "fetch.sh: $DEST exists but does not match the pin; remove it by hand (rm -r -- '$DEST') and run again" >&2
  exit 1
fi

mkdir -p "$(dirname "$DEST")"
WORK="$(mktemp -d "$(dirname "$DEST")/.uv-fetch.XXXXXX")"
trap 'rm -rf -- "${WORK:?}"' EXIT
echo "fetch.sh: uv $UV_VERSION ($PLATFORM) ← $URL"
curl -fsSL --retry 3 -o "$WORK/$ASSET" "$URL"
have="$(sha256sum "$WORK/$ASSET" | cut -d' ' -f1)"
[[ "$have" == "$SHA" ]] || { echo "fetch.sh: sha256 $have does not match the pin $SHA" >&2; exit 1; }
mkdir -p "$WORK/unpacked" "$WORK/out"
if [[ "$PLATFORM" == linux ]]; then
  tar -xz -C "$WORK/unpacked" <"$WORK/$ASSET"  # stdin: GNU tar reads "D:/..." (Windows) as a remote host
  # The tarball holds one folder (uv-<target>/) with uv and uvx.
  install -m 0755 "$WORK"/unpacked/*/uv "$WORK"/unpacked/*/uvx "$WORK/out/"
else
  # The zip holds uv.exe, uvx.exe and uvw.exe at the top. unzip, else Python's zipfile (Windows runners).
  if command -v unzip >/dev/null; then unzip -q "$WORK/$ASSET" uv.exe -d "$WORK/unpacked"
  else "$(command -v python3 || command -v python)" -m zipfile -e "$WORK/$ASSET" "$WORK/unpacked"
  fi
  install -m 0755 "$WORK/unpacked/uv.exe" "$WORK/out/uv.exe"
fi
printf 'UV_VERSION=%s\nUV_SHA256=%s\n' "$UV_VERSION" "$SHA" >"$WORK/out/.mw-pin"
# Only a binary for this system can show its version.
case "$PLATFORM-$(uname -s)" in
  linux-Linux|windows-MINGW*|windows-MSYS*)
    "$WORK/out/$EXE" --version | grep -q " $UV_VERSION" || { echo "fetch.sh: unexpected uv version" >&2; exit 1; } ;;
esac
mv -T -- "$WORK/out" "$DEST"
echo "fetch.sh: done: $DEST/$EXE"
