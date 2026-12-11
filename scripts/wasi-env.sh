# Source after scripts/env.sh:  . scripts/wasi-env.sh
# The wasm32-wasip1 build environment of the web worker (W3a; proven in web-w0/build-engine.sh): wasi-sdk's clang
# compiles Bungee (mw-stretch's build.rs, through `cc`) with SIMD128 and without C++ exceptions; pffft gets a
# small arm_neon.h on wasm SIMD (web/include). Only target-specific variables are set (CC_wasm32_wasip1, …,
# CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS), so host builds in the same shell keep their flags and caches.
# WASI_SDK overrides the location (default: $MW_DEPS/wasi-sdk-34.0-x86_64-linux).
_mw_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
: "${WASI_SDK:=$MW_DEPS/wasi-sdk-34.0-x86_64-linux}"
export WASI_SDK
_mw_sysroot=$WASI_SDK/share/wasi-sysroot
export CC_wasm32_wasip1=$WASI_SDK/bin/clang CXX_wasm32_wasip1=$WASI_SDK/bin/clang++ AR_wasm32_wasip1=$WASI_SDK/bin/llvm-ar
export CFLAGS_wasm32_wasip1="--sysroot=$_mw_sysroot -msimd128 -I$_mw_root/web/include"
export CXXFLAGS_wasm32_wasip1="--sysroot=$_mw_sysroot -msimd128 -fno-exceptions"
export CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS="-C target-feature=+simd128 -L native=$_mw_sysroot/lib/wasm32-wasip1/noeh -l static=c++abi"
unset _mw_root _mw_sysroot
