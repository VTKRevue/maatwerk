#!/usr/bin/env bash
# install.sh: installs Maatwerk from this folder for you alone (no administrator password), into ~/.local:
#   ~/.local/bin/maatwerk                          the program (the previous one stays as maatwerk.prev)
#   ~/.local/share/applications/, icons/, mime/    menu entry, icon, the file types .maatwerkpakket/.maatwerkproject
#   ~/.local/share/maatwerk/soundfonts/            the General MIDI SoundFont of "MIDI meespelen" (+ its licence)
#   ~/.local/share/maatwerk/bin/uv, workers/       the analysis parts (analysis/ here); Python, PyTorch, Demucs
#                                                  and the models are downloaded only when you confirm
#                                                  "Analyse installeren…" in the app (±0,7 GB)
# A new version installs the same way: unpack it and run its ./install.sh.
# (In the source repository this is scripts/install-linux.sh; scripts/package.sh copies it into the archive.)
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_ID=be.revue.Maatwerk   # Wayland app id; the desktop portal needs <app_id>.desktop
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
BIN="$HOME/.local/bin"
APPS="$DATA_HOME/applications"
ICONS="$DATA_HOME/icons/hicolor/scalable/apps"
MIME="$DATA_HOME/mime"
DATA="${MAATWERK_DATA_DIR:-$DATA_HOME/maatwerk}"   # the app reads the same variable

for f in maatwerk "$APP_ID.desktop" "$APP_ID.svg" "$APP_ID.xml" soundfonts/TimGM6mb.sf2 analysis/bin/uv \
  analysis/workers/uv.lock analysis/SHA256SUMS; do
  [[ -f "$HERE/$f" ]] || { echo "Bestand ontbreekt: $f. Pak het archief opnieuw uit en probeer nog eens."; exit 1; }
done
# Does it start on this system (e.g. a too old glibc)? Then nothing is installed.
if ! version="$("$HERE/maatwerk" --version 2>&1)"; then
  echo "Maatwerk start niet op deze computer; niets geïnstalleerd. De fout:"
  echo "$version"
  exit 1
fi

mkdir -p "$BIN" "$APPS" "$ICONS" "$MIME/packages" "$DATA/soundfonts"
[[ -f "$BIN/maatwerk" ]] && cp -f -- "$BIN/maatwerk" "$BIN/maatwerk.prev"
install -m 0755 "$HERE/maatwerk" "$BIN/maatwerk"
# Exec= with the absolute path: the desktop session's PATH often lacks ~/.local/bin.
EXE="$BIN/maatwerk"
[[ "$EXE" =~ ^[A-Za-z0-9/._+-]+$ ]] || EXE="\"$EXE\""   # desktop-entry quoting for unusual characters
awk -v exec_line="Exec=$EXE %f" '/^Exec=/ { print exec_line; next } { print }' "$HERE/$APP_ID.desktop" \
  >"$APPS/$APP_ID.desktop.new"
mv -f -- "$APPS/$APP_ID.desktop.new" "$APPS/$APP_ID.desktop"
install -m 0644 "$HERE/$APP_ID.svg" "$ICONS/$APP_ID.svg"
install -m 0644 "$HERE/$APP_ID.xml" "$MIME/packages/$APP_ID.xml"
install -m 0644 "$HERE/soundfonts/TimGM6mb.sf2" "$HERE/soundfonts/TimGM6mb-LICENSE.txt" "$DATA/soundfonts/"
# The analysis parts, as the app itself takes them over from analysis/ next to it (DataDir::adopt_bundle): uv, then
# the workers swapped in as a whole (the venv installs them in editable mode from this path), with the bundle's
# SHA256SUMS as .maatwerk-bundle. A changed uv.lock makes the app offer the installation again.
mkdir -p "$DATA/bin"
install -m 0755 "$HERE/analysis/bin/uv" "$DATA/bin/uv.new"
mv -f -- "$DATA/bin/uv.new" "$DATA/bin/uv"
rm -rf -- "${DATA:?}/workers.new" "${DATA:?}/workers.old"
cp -R -- "$HERE/analysis/workers" "$DATA/workers.new"
install -m 0644 "$HERE/analysis/SHA256SUMS" "$DATA/workers.new/.maatwerk-bundle"
if [[ -e "$DATA/workers" ]]; then mv -T -- "$DATA/workers" "$DATA/workers.old"; fi
mv -T -- "$DATA/workers.new" "$DATA/workers"
rm -rf -- "${DATA:?}/workers.old"
command -v update-mime-database >/dev/null && update-mime-database "$MIME" || true
command -v update-desktop-database >/dev/null && update-desktop-database -q "$APPS" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$DATA_HOME/icons/hicolor" || true

echo "Geïnstalleerd: $version"
case ":$PATH:" in *":$BIN:"*) ;; *) echo "Let op: $BIN staat niet in je PATH (het menu werkt wel)." ;; esac
echo "Start Maatwerk uit het menu van je bureaublad, of typ: maatwerk"
echo "Analyse (sporen scheiden, maten tellen): kies in Maatwerk \"Analyse installeren…\" (eenmalig ±0,7 GB downloaden)."
