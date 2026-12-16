#!/usr/bin/env bash
# W3a (DESIGN "W3a", docs/agents/web-3a.md): builds the browser version and stages it for a static server.
#
# Usage: scripts/web-build.sh [--check | --data]
#   (no option)  clippy as with --check, then the two wasm modules (cargo profile `web` = release + panic=abort):
#                - mw-web-engine for wasm32-wasip1 with wasi-sdk (scripts/wasi-env.sh) → mw_web_engine.wasm
#                - mw-web for wasm32-unknown-unknown, then wasm-bindgen --target web → mw_web.js + mw_web_bg.wasm
#                and copies everything in the repo's web/site/ next to them; the test show (web/make-data.py)
#                when data/index.json is missing. Nothing in the output is deleted (the test data in data/ stays).
#                Serve it with web/serve.py (port 8766): http://localhost:8766/ (?debug=1: measurements).
#   --check      only `cargo clippy -D warnings` for the wasm targets: mw-web (wasm32-unknown-unknown),
#                mw-web-engine (wasm32-wasip1), mw-audio in both web configurations.
#   --data       as without an option, and the test show is copied again (web/make-data.py).
#
# Environment (all optional):
#   MW_WEB_OUT        output folder (default $CARGO_TARGET_DIR/web-site; the workstation's: scripts/env.local.sh)
#   MW_WEB_BUNDLE     also pack the app's files and help/ (no test data, no test page) into this .tar.gz: the release asset
#                     maatwerk-web-<version>.tar.gz the server's Docker image unpacks (server/Dockerfile)
#   MW_WEB_FEATURES   cargo features of mw-web (none so far)
#   WASM_BINDGEN      the wasm-bindgen CLI; its version must equal the wasm-bindgen crate in Cargo.lock
#                     (default $MW_DEPS/wasm-bindgen-0.2.130/bin/wasm-bindgen)
#   WASI_SDK          wasi-sdk (default $MW_DEPS/wasi-sdk-34.0-x86_64-linux; scripts/wasi-env.sh)
# Builds into $CARGO_TARGET_DIR (scripts/env.sh; on the workstation the shared target dir on scratch); the build and
# the staging of the wasm hold a lock on it (flock), so two worktrees sharing it never stage each other's app.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=env.sh
. "$ROOT/scripts/env.sh"
# shellcheck source=wasi-env.sh
. "$ROOT/scripts/wasi-env.sh"
export CARGO_INCREMENTAL=0
: "${CARGO_TARGET_DIR:=$ROOT/target}"
export CARGO_TARGET_DIR
: "${MW_WEB_OUT:=$CARGO_TARGET_DIR/web-site}"
: "${MW_WEB_FEATURES:=}"
: "${WASM_BINDGEN:=$MW_DEPS/wasm-bindgen-0.2.130/bin/wasm-bindgen}"

CHECK=0
DATA=0
case "${1:-}" in
  --check) CHECK=1 ;;
  --data) DATA=1 ;;
  "") ;;
  *) echo "usage: $0 [--check | --data]" >&2; exit 2 ;;
esac

if [[ "${MW_PROTECT_HOME:-}" == 1 ]]; then
  for d in "$CARGO_TARGET_DIR" "$MW_WEB_OUT"; do
    case "$(realpath -m -- "$d")/" in
      "$(realpath -m -- "$HOME")"/*) echo "FAIL: $d points into \$HOME (quota)"; exit 1 ;;
    esac
  done
fi

web_features=()
[[ -n "$MW_WEB_FEATURES" ]] && web_features=(--features "$MW_WEB_FEATURES")

echo "== clippy (wasm)"
cargo clippy --locked -p mw-audio --target wasm32-unknown-unknown --no-default-features --features serde -- -D warnings
cargo clippy --locked -p mw-audio --target wasm32-wasip1 --no-default-features --features engine,serde -- -D warnings
cargo clippy --locked -p mw-web-engine --target wasm32-wasip1 -- -D warnings
cargo clippy --locked -p mw-web --target wasm32-unknown-unknown "${web_features[@]}" -- -D warnings
[[ $CHECK -eq 1 ]] && { echo "== wasm clippy green"; exit 0; }

# Worktrees may share one target dir (the workstation's on scratch): another web-build.sh there could replace the
# wasm between this build and its copy, and this site would serve another branch's app. The build and the staging of
# the wasm run under one lock on the target dir; another web-build.sh on it waits.
mkdir -p "$CARGO_TARGET_DIR"
exec 9>"$CARGO_TARGET_DIR/.web-build.lock"
if ! flock -n 9; then
  echo "== waiting for another web-build.sh on $CARGO_TARGET_DIR"
  flock 9
fi
echo "== mw-web-engine (wasm32-wasip1)"
cargo build --locked --profile web --target wasm32-wasip1 -p mw-web-engine
echo "== mw-web (wasm32-unknown-unknown)"
cargo build --locked --profile web --target wasm32-unknown-unknown -p mw-web "${web_features[@]}"

want=$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p}' Cargo.lock)
have=$("$WASM_BINDGEN" --version | awk '{print $2}')
[[ "$want" == "$have" ]] || { echo "FAIL: wasm-bindgen CLI $have, Cargo.lock has $want"; exit 1; }

mkdir -p "$MW_WEB_OUT"
"$WASM_BINDGEN" --target web --no-typescript --out-dir "$MW_WEB_OUT" \
  "$CARGO_TARGET_DIR/wasm32-unknown-unknown/web/mw_web.wasm"
cp -- "$CARGO_TARGET_DIR/wasm32-wasip1/web/mw_web_engine.wasm" "$MW_WEB_OUT/mw_web_engine.wasm"
flock -u 9
cp -r -- "$ROOT/web/site/." "$MW_WEB_OUT/"
# The version, as the app knows it (CARGO_PKG_VERSION): the server shows it (Beheer → Status). Also the app shell
# the service worker keeps for offline use (web/site/sw.js, DESIGN "Web F offline"): `files` (relative to the app's
# page; "./" is the page itself) and `build`, a hash of their content (a rebuild with the same version is new too).
version=$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version *= *"\([^"]*\)".*/\1/p}' Cargo.toml)
shell=(index.html main.js engine-worker.js output-worklet.js k2-worker.js mw_web.js mw_web_bg.wasm mw_web_engine.wasm
       favicon.svg favicon.png bar.css bar.js inter-latin.woff2)
help=()
if [[ -d "$ROOT/web/site/help" ]]; then
  mapfile -t help < <(cd "$ROOT/web/site" && find help -type f ! -name '.*' | LC_ALL=C sort)
fi
build=$(cd "$MW_WEB_OUT" && sha256sum -- "${shell[@]}" "${help[@]}" | sha256sum | cut -c1-16)
python3 - "$MW_WEB_OUT/version.json" "$version" "$build" "${shell[@]:1}" "${help[@]}" <<'PY'
import json, sys
out, version, build, *files = sys.argv[1:]
helps = [f for f in files if f.startswith('help/')]
files = ['./'] + [f for f in files if not f.startswith('help/')] + ['version.json'] + (['help/'] if helps else []) + helps
with open(out, 'w') as f:
    json.dump({'version': version, 'build': build, 'files': files}, f, indent=1)
    f.write('\n')
PY
if [[ -f "$ROOT/web/make-data.py" ]] && [[ $DATA -eq 1 || ! -f "$MW_WEB_OUT/data/index.json" ]]; then
  echo "== test show (web/make-data.py)"
  python3 "$ROOT/web/make-data.py" --out "$MW_WEB_OUT"
fi

echo "== staged in $MW_WEB_OUT"
ls -l "$MW_WEB_OUT/mw_web_bg.wasm" "$MW_WEB_OUT/mw_web.js" "$MW_WEB_OUT/mw_web_engine.wasm"
if [[ -n "${MW_WEB_BUNDLE:-}" ]]; then
  files=(index.html main.js engine-worker.js output-worklet.js k2-worker.js mw_web.js mw_web_bg.wasm mw_web_engine.wasm
         favicon.svg favicon.png bar.css bar.js inter-latin.woff2 Inter-OFL.txt sw.js version.json)
  # The help page (web extras phase E) from the repo, not from the output folder: no stale pictures in the bundle.
  tar -czf "$MW_WEB_BUNDLE" --owner=0 --group=0 --mode=a+rX,u+w -C "$MW_WEB_OUT" "${files[@]}" \
    -C "$ROOT/web/site" help
  echo "== bundle $MW_WEB_BUNDLE ($(du -h "$MW_WEB_BUNDLE" | cut -f1))"
fi
