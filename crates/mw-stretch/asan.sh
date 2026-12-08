#!/usr/bin/env bash
# asan.sh: sanitizer + allocation check of the C++ side (shim + pinned Bungee), DESIGN.md §12.
#
# Usage: crates/mw-stretch/asan.sh        (source scripts/env.sh first; uses $CXX = GCC 13)
#
# Builds shim/harness.cpp twice into $MW_ASAN_DIR (default: $CARGO_TARGET_DIR/mw-stretch-asan, on scratch):
#   asan  : -fsanitize=address,leak,undefined, static sanitizer runtimes; leaks/memory errors fail the run.
#   count : counting operator new + BUNGEE_SELF_TEST=1 + EIGEN_RUNTIME_NO_MALLOC; steady-state grains must
#           not allocate (Bungee asserts on Eigen allocations inside grain calls, the harness counts `new`).
# Exit code 0 = both variants clean.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
. "$HERE/../../third_party/bungee/pin.env"
: "${CXX:?source scripts/env.sh first}"
: "${CC:?source scripts/env.sh first}"
SRC="${MW_BUNGEE_SRC:-${MW_DEPS:?source scripts/env.sh first}/bungee-v$BUNGEE_VERSION}"
[[ -f "$SRC/.mw-pin" ]] || { echo "asan.sh: no pinned Bungee at $SRC; run third_party/bungee/fetch.sh" >&2; exit 1; }
OUT="${MW_ASAN_DIR:-${CARGO_TARGET_DIR:?source scripts/env.sh first}/mw-stretch-asan}"
case "$OUT" in "$HOME"/*) echo "asan.sh: refusing to build into \$HOME (quota)" >&2; exit 1 ;; esac
mkdir -p "$OUT"

COMMON_DEFS=(-DBUNGEE_VISIBILITY= -Deigen_assert=BUNGEE_ASSERT1 -DEIGEN_DONT_PARALLELIZE=1
             "-DBUNGEE_VERSION=\"$BUNGEE_VERSION\"")
INCS=(-I"$SRC" -I"$SRC/submodules/eigen" -I"$SRC/submodules/pffft" -I"$HERE/shim")

build() {  # build <variant> <extra flags...>
  local v="$1"; shift
  local dir="$OUT/$v"
  mkdir -p "$dir"
  local pids=() objs=()
  for f in "$SRC"/src/*.cpp "$HERE/shim/mw_bungee.cpp" "$HERE/shim/harness.cpp"; do
    local o; o="$dir/$(basename "$f" .cpp).o"
    objs+=("$o")
    "$CXX" -std=c++20 -O1 -g -fno-omit-frame-pointer -march=x86-64-v3 -fwrapv "${COMMON_DEFS[@]}" "${INCS[@]}" "$@" \
      -c "$f" -o "$o" &
    pids+=($!)
  done
  for c in pffft fftpack; do
    "$CC" -O1 -g -march=x86-64-v3 -ffast-math -fno-finite-math-only "$@" -c "$SRC/submodules/pffft/$c.c" \
      -o "$dir/$c.o" &
    pids+=($!); objs+=("$dir/$c.o")
  done
  local ok=1
  for p in "${pids[@]}"; do wait "$p" || ok=0; done
  [[ $ok -eq 1 ]] || { echo "asan.sh: compile failed ($v)" >&2; return 1; }
  "$CXX" "$@" "${objs[@]}" -static-libstdc++ -static-libgcc -o "$dir/harness"
}

echo "asan.sh: building asan variant in $OUT/asan"
build asan -fsanitize=address,leak,undefined -fno-sanitize-recover=undefined -static-libasan -static-libubsan \
  -DBUNGEE_SELF_TEST=0
echo "asan.sh: building count variant in $OUT/count"
build count -DMW_COUNT_NEW -DBUNGEE_SELF_TEST=1 -DEIGEN_RUNTIME_NO_MALLOC=1

status=0
echo "asan.sh: running asan variant"
ASAN_OPTIONS=detect_leaks=1:abort_on_error=0:halt_on_error=1 "$OUT/asan/harness" || status=1
echo "asan.sh: running count variant"
"$OUT/count/harness" || status=1
[[ $status -eq 0 ]] && echo "asan.sh: CLEAN" || echo "asan.sh: FAILED"
exit $status
