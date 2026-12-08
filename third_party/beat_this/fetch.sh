#!/usr/bin/env bash
# fetch.sh: download the pinned beat_this source archive (pin.env) once to $MW_DEPS and link it into
# workers/vendor/ (gitignored), where workers/pyproject.toml installs it from. A build with analysis ships the file
# itself with the workers, so the setup never fetches it from GitHub.
#
# Usage: third_party/beat_this/fetch.sh [--dest <dir>]
#   --dest DIR   output directory (default: $MW_DEPS/beat_this-<commit>). Result: DIR/$BEAT_THIS_FILE.
#
# The archive is checked against BEAT_THIS_SHA256 before it is kept; an existing file with that sha256 is kept as
# is. The only thing written into the repository is the symlink workers/vendor/$BEAT_THIS_FILE.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
# shellcheck source=pin.env
. "$HERE/pin.env"

DEST=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --dest) DEST="$2"; shift 2 ;;
    -h|--help) sed -n '2,10p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "fetch.sh: unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [[ -z "$DEST" ]]; then
  [[ -n "${MW_DEPS:-}" ]] || { echo "fetch.sh: set MW_DEPS (source scripts/env.sh) or pass --dest" >&2; exit 2; }
  DEST="$MW_DEPS/beat_this-$BEAT_THIS_COMMIT"
fi
[[ "${MW_PROTECT_HOME:-}" == 1 ]] && case "$(realpath -m -- "$DEST")/" in
  "$(realpath -m -- "$HOME")"/*) echo "fetch.sh: refusing to write into \$HOME (quota): $DEST" >&2; exit 2 ;;
esac

FILE="$DEST/$BEAT_THIS_FILE"
if [[ -f "$FILE" ]] && [[ "$(sha256sum "$FILE" | cut -d' ' -f1)" == "$BEAT_THIS_SHA256" ]]; then
  echo "fetch.sh: $FILE already there"
else
  mkdir -p "$DEST"
  TMPF="$(mktemp "$DEST/.fetch.XXXXXX")"
  trap 'rm -f -- "${TMPF:?}"' EXIT
  echo "fetch.sh: beat_this $BEAT_THIS_COMMIT ← $BEAT_THIS_URL"
  curl -fsSL --retry 3 -o "$TMPF" "$BEAT_THIS_URL"
  have="$(sha256sum "$TMPF" | cut -d' ' -f1)"
  [[ "$have" == "$BEAT_THIS_SHA256" ]] || { echo "fetch.sh: sha256 $have does not match the pin $BEAT_THIS_SHA256" >&2; exit 1; }
  chmod 0644 "$TMPF"
  mv -f -- "$TMPF" "$FILE"
  echo "fetch.sh: done: $FILE"
fi
mkdir -p "$ROOT/workers/vendor"
ln -sfn -- "$FILE" "$ROOT/workers/vendor/$BEAT_THIS_FILE"
