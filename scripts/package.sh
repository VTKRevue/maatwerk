#!/usr/bin/env bash
# package.sh: makes a release archive from a built binary (.github/workflows/release.yml; also works locally).
#
# Usage: scripts/package.sh linux|windows <binary> <out-dir> [<rust-crates licences .html>]
#   linux    → <out-dir>/maatwerk-<v>-linux-x86_64.tar.gz: folder maatwerk-<v>/ with maatwerk, install.sh, the
#              .desktop file, icon and MIME types, analysis/, soundfonts/ (TimGM6mb + licence), LEESMIJ.txt,
#              LICENSE, licenties/
#   windows  → <out-dir>/maatwerk-<v>-windows-x86_64.zip: Maatwerk.exe, analysis/, soundfonts/ (the app looks there,
#              next to the exe), LEESMIJ.txt, LICENSE, licenties/ (no folder inside the zip: "Alles uitpakken" makes
#              one)
# analysis/ = the parts of the analysis (DESIGN §6.5, §13): bin/uv (Windows bin/uv.exe, the pinned uv), workers/
# (pyproject.toml, uv.lock, maatwerk_workers/{,roformer/}*.py, vendor/<beat_this archive>) and SHA256SUMS. The app copies it
# into its data folder (`DataDir::adopt_bundle`); the Linux install.sh does that too. Python, PyTorch, Demucs and
# the models are downloaded only when the user confirms "Analyse installeren".
# <v> is the workspace version (Cargo.toml). Needs in $MW_DEPS: the pinned SoundFont, Bungee sources, uv for the
# platform and the beat_this archive (third_party/{soundfont,bungee,beat_this}/fetch.sh, third_party/uv/fetch.sh
# [--platform windows]). MAATWERK_REPO (owner/name) names the public repo in LEESMIJ.txt. The optional .html is
# the list of Rust crates and their licences (`cargo about generate`).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/env.sh"

[[ $# -ge 3 ]] || { sed -n '2,19p' "${BASH_SOURCE[0]}"; exit 2; }
KIND="$1" BINARY="$2" OUT="$3" CRATES="${4:-}"
[[ -f "$BINARY" ]] || { echo "package.sh: no binary at $BINARY" >&2; exit 1; }
VERSION="$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version *= *"\([^"]*\)".*/\1/p}' "$ROOT/Cargo.toml")"
REPO="${MAATWERK_REPO:-}"
. "$ROOT/third_party/soundfont/pin.env"
. "$ROOT/third_party/bungee/pin.env"
. "$ROOT/third_party/uv/pin.env"
. "$ROOT/third_party/beat_this/pin.env"
SF="$MW_DEPS/soundfont-$SOUNDFONT_NAME-$SOUNDFONT_VERSION/$SOUNDFONT_FILE"
BUNGEE="$MW_DEPS/bungee-v$BUNGEE_VERSION"
BEAT_THIS="$MW_DEPS/beat_this-$BEAT_THIS_COMMIT/$BEAT_THIS_FILE"
case "$KIND" in
  linux) UV="$MW_DEPS/uv-$UV_VERSION/uv" UV_FETCH="third_party/uv/fetch.sh" ;;
  windows) UV="$MW_DEPS/uv-$UV_VERSION-windows/uv.exe" UV_FETCH="third_party/uv/fetch.sh --platform windows" ;;
  *) echo "package.sh: linux or windows, not $KIND" >&2; exit 2 ;;
esac
[[ -f "$SF" ]] || { echo "package.sh: SoundFont missing ($SF): run third_party/soundfont/fetch.sh" >&2; exit 1; }
[[ -f "$BUNGEE/LICENSE" ]] || { echo "package.sh: Bungee sources missing ($BUNGEE): run third_party/bungee/fetch.sh" >&2; exit 1; }
[[ -f "$UV" ]] || { echo "package.sh: uv missing ($UV): run $UV_FETCH" >&2; exit 1; }
[[ -f "$BEAT_THIS" && "$(sha256sum "$BEAT_THIS" | cut -d' ' -f1)" == "$BEAT_THIS_SHA256" ]] \
  || { echo "package.sh: beat_this archive missing or wrong ($BEAT_THIS): run third_party/beat_this/fetch.sh" >&2; exit 1; }

mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/mw-package.XXXXXX")"
trap 'rm -rf -- "${WORK:?}"' EXIT
case "$KIND" in
  linux) D="$WORK/maatwerk-$VERSION" ;;
  windows) D="$WORK/zip" ;;
esac
mkdir -p "$D/soundfonts" "$D/licenties"

# Licences: Maatwerk's own, the C/C++ code built into it (Bungee, Eigen, PFFFT), the fonts, the Rust crates, the
# analysis parts that ship (uv, beat_this) and a note on what the installation downloads.
install -m 0644 "$ROOT/LICENSE" "$D/LICENSE"
install -m 0644 "$SF" "$ROOT/third_party/soundfont/$SOUNDFONT_LICENSE" "$D/soundfonts/"
install -m 0644 "$BUNGEE/LICENSE" "$D/licenties/Bungee-MPL-2.0.txt"
install -m 0644 "$BUNGEE/submodules/eigen/COPYING.MPL2" "$D/licenties/Eigen-MPL-2.0.txt"
sed -n '1,/\*\//p' "$BUNGEE/submodules/pffft/pffft.c" >"$D/licenties/PFFFT-LICENSE.txt"
install -m 0644 "$ROOT/assets/fonts/Inter-OFL.txt" "$ROOT/assets/fonts/JetBrainsMono-OFL.txt" "$D/licenties/"
install -m 0644 "$ROOT/third_party/uv/LICENSE-MIT" "$D/licenties/uv-MIT.txt"
install -m 0644 "$ROOT/third_party/beat_this/LICENSE" "$D/licenties/beat_this-MIT.txt"
cat >"$D/licenties/analyse-downloads.txt" <<'EOF'
Analyse (sporen scheiden en maten tellen)

Meegeleverd in de map analysis/:
- uv (Astral), licentie MIT of Apache-2.0 naar keuze: uv-MIT.txt.
- beat_this (Institute of Computational Perception, JKU Linz), broncode-archief in analysis/workers/vendor/,
  licentie MIT: beat_this-MIT.txt.
- De Maatwerk-workers (analysis/workers/), GPL-2.0 of later zoals Maatwerk zelf (LICENSE); daarin de
  Roformer-modelcode uit audio-separator, lucidrains/BS-RoFormer en ZFTurbo/Music-Source-Separation-Training
  (MIT; de licentietekst en de copyrightregels staan in workers/maatwerk_workers/roformer/__init__.py).

Pas wanneer je "Analyse installeren" bevestigt, downloadt Maatwerk (met uv) deze onderdelen van hun eigen
servers; ze vallen onder hun eigen licenties en komen in de datamap van Maatwerk, niet in dit archief:
- Python 3.11 (python-build-standalone; PSF-licentie),
- PyTorch en torchaudio 2.5.1, CPU-versie (BSD-3-Clause en BSD-2-Clause), Demucs 4.1.0 (MIT), NumPy, soundfile
  en hun afhankelijkheden (zie workers/uv.lock voor de volledige, vastgepinde lijst),
- de modellen: het beat_this-checkpoint "final0" en de modellen van de instelling "Sporen scheiden" ("goed":
  de Roformer-modellen FV4 (Gabox) en BS-Roformer SW, van de servers van audio-separator (GitHub) of Hugging
  Face; "snel" en "snelst": een Demucs-model).

Niet bij de installatie maar pas wanneer je ze voor het eerst gebruikt, downloadt Maatwerk nog:
- voor "reverb uit": het dereverb-model van anvuew (Hugging Face), ±0,9 GB,
- voor "zang splitsen in lead en backing": het karaoke-model van frazer en becruily, ±0,2 GB.

De modelgewichten zitten niet in dit archief en Maatwerk verspreidt ze niet: je eigen computer downloadt ze
rechtstreeks van de servers hierboven. Het dereverb-model (anvuew) staat er onder de licentie GPL-3.0; bij FV4,
SW en het karaoke-model vermelden de makers geen licentie (onbekend).
EOF
[[ -z "$CRATES" ]] || install -m 0644 "$CRATES" "$D/licenties/rust-crates.html"

# The analysis parts: uv, the workers (only their source files) and the vendored beat_this archive.
A="$D/analysis"
mkdir -p "$A/bin" "$A/workers/maatwerk_workers" "$A/workers/vendor"
install -m 0755 "$UV" "$A/bin/"
install -m 0644 "$ROOT/workers/pyproject.toml" "$ROOT/workers/uv.lock" "$A/workers/"
install -m 0644 "$ROOT"/workers/maatwerk_workers/*.py "$A/workers/maatwerk_workers/"
install -D -m 0644 -t "$A/workers/maatwerk_workers/roformer" "$ROOT"/workers/maatwerk_workers/roformer/*.py
install -m 0644 "$BEAT_THIS" "$A/workers/vendor/"
(cd "$A" && find . -type f ! -name SHA256SUMS -print0 | LC_ALL=C sort -z | xargs -0 sha256sum >SHA256SUMS)

site="${REPO:+https://github.com/$REPO}"
{
  echo "Maatwerk $VERSION"
  echo
  echo "Vertragen, loopen en maten tellen om nummers op het gehoor uit te schrijven."
  echo "(Slow down, loop and count bars to transcribe songs by ear. The program speaks Dutch.)"
  echo
  if [[ "$KIND" == linux ]]; then
    echo "Installeren: ./install.sh in deze map (alles komt in ~/.local; geen beheerderswachtwoord nodig)."
    echo "Daarna: Maatwerk in het menu van je bureaublad, of 'maatwerk' in een terminal."
    echo "Zonder installeren proberen: ./maatwerk"
  else
    echo "Starten: dubbelklik op Maatwerk.exe. Toont Windows \"Windows heeft uw pc beschermd\"? Klik op"
    echo "\"Meer info\" en dan op \"Toch uitvoeren\" (één keer)."
    echo "Laat de mappen analysis en soundfonts naast Maatwerk.exe staan: daar zitten de onderdelen van de"
    echo "analyse en de MIDI-klanken."
  fi
  echo
  echo "Analyse (sporen scheiden, maten tellen): open een nummer en kies \"Analyse installeren…\". Je kiest eerst"
  echo "hoe de sporen gescheiden worden; pas na je bevestiging downloadt Maatwerk eenmalig Python, PyTorch,"
  echo "beat_this en de modellen:"
  echo "- \"goed\" (6 sporen, ook gitaar en piano): ±2,0 GB downloaden, ±2,8 GB schijfruimte; sporen scheiden"
  echo "  duurt ±1 uur per nummer op een laptop."
  echo "- \"snel\" (Demucs, 4 sporen): ±0,7 GB downloaden, ±1,5 GB schijfruimte; ±15 minuten per nummer."
  echo "Elk geanalyseerd nummer neemt daarna nog ±150 MB in. De extra's \"reverb uit\" (±0,9 GB) en"
  echo "\"lead en backing\" (±0,2 GB) downloaden hun model pas wanneer je ze voor het eerst gebruikt."
  [[ "$KIND" == linux ]] || echo "Op Windows is de analyse nog experimenteel (nog niet getest)."
  echo
  [[ -z "$site" ]] || echo "Handleiding: $site/blob/main/docs/handleiding.md"
  [[ -z "$site" ]] || echo "Broncode, nieuwe versies en problemen melden: $site"
  echo
  echo "Licentie: GPL-2.0 of later (LICENSE). Ingebouwde en meegeleverde onderdelen, lettertypes en wat de"
  echo "analyse downloadt: map licenties/. De SoundFont TimGM6mb (GPL-2) staat met zijn licentie in soundfonts/."
} >"$D/LEESMIJ.txt"

if [[ "$KIND" == linux ]]; then
  install -m 0755 "$BINARY" "$D/maatwerk"
  install -m 0755 "$ROOT/scripts/install-linux.sh" "$D/install.sh"
  install -m 0644 "$ROOT/assets/be.revue.Maatwerk.desktop" "$ROOT/assets/be.revue.Maatwerk.svg" \
    "$ROOT/assets/be.revue.Maatwerk.xml" "$D/"
  ARCHIVE="$OUT/maatwerk-$VERSION-linux-x86_64.tar.gz"
  tar -C "$WORK" --owner=0 --group=0 --numeric-owner --mode=u+rwX,go+rX,go-w -czf "$ARCHIVE" "maatwerk-$VERSION"
else
  cp -- "$BINARY" "$D/Maatwerk.exe"
  sed -i 's/$/\r/' "$D/LEESMIJ.txt" "$D/licenties/analyse-downloads.txt"   # Notepad-friendly line ends
  ARCHIVE="$OUT/maatwerk-$VERSION-windows-x86_64.zip"
  rm -f -- "$ARCHIVE"
  # zip where there is one; else 7-Zip (the Windows runners' bash has no zip).
  if command -v zip >/dev/null; then (cd "$D" && zip -qr "$ARCHIVE" *)
  else (cd "$D" && 7z a -tzip -bd -bso0 "$ARCHIVE" *)
  fi
fi
echo "$ARCHIVE ($(du -h "$ARCHIVE" | cut -f1))"
