#!/usr/bin/env bash
# Quality gate (DESIGN.md §12): fmt, clippy -D warnings, tests, release build, ldd/glibc/size gate (Linux).
# Usage: scripts/gate.sh [--quick]     --quick skips the release build and the binary gates.
# Exit code 0 = everything green. Every step prints one PASS/FAIL line; details only on failure.
# Builds into $CARGO_TARGET_DIR if set before calling (a clone/worktree can use its own), else ./target.
# Needs the pinned Bungee sources in $MW_DEPS (third_party/bungee/fetch.sh; scripts/env.sh sets MW_DEPS).
# MW_GLIBC_MAX=<x.y>: the release binary may need no newer glibc symbol version (unset: not checked).
# MW_PROTECT_HOME=1: refuse a target dir, CARGO_HOME, MW_DEPS or cache in $HOME.
# MW_WORKERS_PYTHON=<venv>/bin/python: also run the Python workers' tests with it (torch, soundfile, einops).
# MW_GATE_SHA_FILE=<file>: write the sha256 of the release binary that passed the binary gates there (dist.sh).
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=env.sh
. "$ROOT/scripts/env.sh"

QUICK=0
[[ "${1:-}" == "--quick" ]] && QUICK=1

: "${CARGO_TARGET_DIR:=$ROOT/target}"
export CARGO_TARGET_DIR
# MW_PROTECT_HOME (a small home quota): never let cargo (or tests) write into the home directory. env.sh only
# sets defaults for the target dir and the data dirs, so a value from the caller's environment is checked here.
if [[ "${MW_PROTECT_HOME:-}" == 1 ]]; then
  for var in CARGO_HOME CARGO_TARGET_DIR MW_DEPS MAATWERK_CACHE_DIR; do
    [[ -n "${!var:-}" ]] || { echo "FAIL env: $var is not set (MW_PROTECT_HOME)"; exit 1; }
    case "$(realpath -m -- "${!var}")/" in
      "$(realpath -m -- "$HOME")"/*) echo "FAIL env: $var=${!var} points into \$HOME (quota)"; exit 1 ;;
    esac
  done
fi
echo "target dir: $CARGO_TARGET_DIR"

LOG="$(mktemp -d "${TMPDIR:-/tmp}/mw-gate.XXXXXX")"
FAILED=0
step() {  # step <name> <command...>
  local name="$1"; shift
  local start=$SECONDS
  if "$@" >"$LOG/$name.log" 2>&1; then
    printf 'PASS %-10s (%ds)\n' "$name" $((SECONDS - start))
  else
    printf 'FAIL %-10s (%ds) — log: %s\n' "$name" $((SECONDS - start)) "$LOG/$name.log"
    tail -n 40 "$LOG/$name.log" | sed 's/^/     | /'
    FAILED=1
  fi
}

step fmt    cargo fmt --all --check
step clippy cargo clippy --workspace --all-targets --locked -- -D warnings
# mw-audio's feature sets for the web (DESIGN "W3a"), on the host: the workspace build only sees the default one.
features_gate() {
  local f
  for f in "" serde engine engine,serde; do
    echo "== mw-audio --no-default-features --features '$f'"
    cargo clippy -p mw-audio --locked --no-default-features --features "$f" -- -D warnings || return 1
  done
}
step features features_gate
step test   cargo test --workspace --locked
# The Python workers' tests (workers/tests; tiny models, no downloads) when an analysis venv is given.
if [[ -n "${MW_WORKERS_PYTHON:-}" ]]; then
  step workers env OMP_NUM_THREADS=2 "$MW_WORKERS_PYTHON" -m unittest discover -s workers/tests
else
  echo "SKIP workers (MW_WORKERS_PYTHON not set)"
fi

if [[ $QUICK -eq 0 ]]; then
  BIN="$CARGO_TARGET_DIR/release/maatwerk"
  # The checksum is taken right after the build; the binary gates and dist.sh check that it is still that binary.
  step release bash -c 'cargo build --release --locked -p maatwerk && sha256sum "$1" | cut -d" " -f1 >"$0/release.sha"' \
    "$LOG" "$BIN"

  # Runtime libraries: allowlist (DESIGN §1: glibc libs, libasound, loader). No libstdc++, libgcc_s, ssl, crypto.
  ldd_gate() {
    [[ -x "$BIN" ]] || { echo "no binary at $BIN"; return 1; }
    local bad
    bad=$(ldd "$BIN" | awk '{print $1}' \
      | grep -vE '^(linux-vdso\.so\.1|/lib64/ld-linux-x86-64\.so\.2|ld-linux-x86-64\.so\.2|libc\.so\.6|libm\.so\.6|libdl\.so\.2|libpthread\.so\.0|librt\.so\.1|libasound\.so\.2)$' || true)
    ldd "$BIN"
    if [[ -n "$bad" ]]; then echo "not allowed: $bad"; return 1; fi
  }
  # Newest glibc symbol version must not exceed $MW_GLIBC_MAX (the oldest system the build must run on).
  glibc_gate() {
    local syms max
    syms=$(objdump -T "$BIN") || { echo "objdump -T failed"; return 1; }
    max=$(grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' <<<"$syms" | sed 's/^GLIBC_//' | sort -V -u | tail -1)
    [[ -n "$max" ]] || { echo "no GLIBC_ symbol versions found (not a dynamic glibc binary?)"; return 1; }
    echo "newest glibc symbol: GLIBC_$max"
    [[ -z "$(grep -E 'GLIBCXX|CXXABI' <<<"$syms")" ]] || { echo "libstdc++ symbols imported"; return 1; }
    [[ -n "${MW_GLIBC_MAX:-}" ]] || { echo "MW_GLIBC_MAX not set: version not checked"; return 0; }
    [[ "$(printf '%s\n' "$max" "$MW_GLIBC_MAX" | sort -V | tail -1)" == "$MW_GLIBC_MAX" ]]
  }
  size_gate() {  # DESIGN §1: binary ≤ 32 MB (was 30 until the phone layout, 15 Dec.)
    local sz; sz=$(stat -c %s "$BIN"); echo "size: $((sz / 1024 / 1024)) MB"
    (( sz <= 32 * 1024 * 1024 ))
  }
  same_binary() {  # the binary is still the one built by the release step
    [[ "$(sha256sum "$BIN" | cut -d' ' -f1)" == "$(cat "$LOG/release.sha")" ]] \
      || { echo "$BIN changed during the gate (another build into $CARGO_TARGET_DIR?)"; return 1; }
  }
  if [[ -s "$LOG/release.sha" ]]; then
    step ldd   ldd_gate
    step glibc glibc_gate
    step size  size_gate
    step same  same_binary
    if [[ $FAILED -eq 0 && -n "${MW_GATE_SHA_FILE:-}" ]]; then cp -- "$LOG/release.sha" "$MW_GATE_SHA_FILE"; fi
  else
    echo "SKIP ldd/glibc/size (no fresh release binary)"
  fi
fi

if [[ $FAILED -eq 0 ]]; then
  echo "GATE GREEN"
  rm -r -- "${LOG:?}"
else
  echo "GATE RED (logs in $LOG)"
  exit 1
fi
