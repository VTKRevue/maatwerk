#!/usr/bin/env bash
# Downloads the pinned wasi-sdk (pin.env) into $MW_DEPS, checking its sha256 before unpacking. Does nothing when
# it is already there.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/pin.env"
: "${MW_DEPS:?set MW_DEPS (scripts/env.sh)}"
[[ -d "$MW_DEPS/$WASI_SDK_DIR" ]] && exit 0
mkdir -p "$MW_DEPS"
tmp="$(mktemp "$MW_DEPS/wasi-sdk.XXXXXX.tar.gz")"
trap 'rm -f -- "$tmp"' EXIT
curl -fsSL -o "$tmp" "$WASI_SDK_URL"
echo "$WASI_SDK_SHA256  $tmp" | sha256sum -c --quiet -
tar -xzf "$tmp" -C "$MW_DEPS"
test -d "$MW_DEPS/$WASI_SDK_DIR"
echo "wasi-sdk $WASI_SDK_VERSION in $MW_DEPS/$WASI_SDK_DIR"
