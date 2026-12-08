# Source this before cargo or the scripts:  . scripts/env.sh
# Machine-specific settings (toolchain and cache locations, compilers, test data) go in scripts/env.local.sh,
# which is read first when it exists and is not part of the public repo. Without it the defaults below apply:
# cargo's own locations, the system compilers, ./target and ./.deps for the pinned third-party sources.
#
# Variables used by the build, the tests and the scripts (all optional except MW_DEPS for the build):
#   MW_DEPS            pinned third-party sources and files (third_party/*/fetch.sh): Bungee, SoundFont, uv
#   MW_PROTECT_HOME=1  the scripts refuse to write build output or dependencies into $HOME (small home quota)
#   MW_GLIBC_MAX       gate.sh: the newest glibc symbol version the release binary may need (e.g. 2.34)
#   MW_TEST_TMP        tests: folder for their temp dirs (default: the system temp dir)
#   MW_TESTDATA, MW_ROSANNA_*, MW_FFMPEG, MW_MSCORE   own test data and tools for the ignored tests/examples
_mw_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ -f "$_mw_root/scripts/env.local.sh" ]]; then
  # shellcheck source=/dev/null
  . "$_mw_root/scripts/env.local.sh"
fi
: "${MW_DEPS:=$_mw_root/.deps}"
export MW_DEPS
unset _mw_root
