# Third-party code

C++ dependencies are pinned here (version, commit, checksums, fetch script, our shim/patches). The sources
themselves are fetched to `$MW_DEPS` (default `.deps/` in the checkout, see `scripts/env.sh`) and never
committed: Bungee's submodules (Eigen) are large.

| Library | Licence | Used by | Pin |
|---|---|---|---|
| Bungee | MPL-2.0 | `mw-stretch` | v2.4.39, commit `61f52bf3`, submodules eigen `c29c8001` / pffft `02fe7715` / cxxopts `4bf61f08`, tree sha256 in `bungee/pin.env`; fetch with `bungee/fetch.sh` (→ `$MW_DEPS/bungee-v2.4.39`), built by `crates/mw-stretch/build.rs` (no patches; shim in `crates/mw-stretch/shim/`) |
| uv | MIT / Apache-2.0 (`uv/LICENSE-MIT`) | `maatwerk setup-analysis` / "Analyse installeren…" | 0.13.13, Linux musl build and Windows MSVC build (`uv.exe`), sha256s in `uv/pin.env`; fetch with `uv/fetch.sh` (→ `$MW_DEPS/uv-0.13.13`) or `uv/fetch.sh --platform windows` (→ `$MW_DEPS/uv-0.13.13-windows`), shipped with the workers (laptop install, `analysis/bin/` in the release archives) |
| beat_this | MIT | `workers/` (beats) | source archive of commit `b95c8ab0`, sha256 in `beat_this/pin.env` (= the hash in `workers/uv.lock`); fetch with `beat_this/fetch.sh` (→ `$MW_DEPS/beat_this-<commit>/`, symlinked into the gitignored `workers/vendor/`), shipped as a file in `workers/vendor/` (licence: `beat_this/LICENSE`, from the archive) |
| TimGM6mb (SoundFont) | GPL-2 | MIDI meespelen (MS1, `mw_audio::engine::midi`) | 1.3, Debian's upstream tarball; sha256 of tarball and `.sf2` in `soundfont/pin.env`; fetch with `soundfont/fetch.sh` (→ `$MW_DEPS/soundfont-TimGM6mb-1.3`), shipped in the release packages (`soundfonts/` next to the program; the Linux `install.sh` puts it into `{data}/soundfonts/`), a data file, never in the binary |
