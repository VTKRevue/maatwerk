# Maatwerk

Maatwerk helpt je om nummers op het gehoor uit te schrijven: je hoort een opname trager en in een lus, per
instrument apart, en je ziet altijd in welke maat je zit. Gemaakt voor de muzikanten van een revue, die hun
bandpartituren in MuseScore schrijven.

*English: a desktop app (Rust/egui) to transcribe songs by ear — slow down, loop, separate stems, count bars —
for Linux and Windows. The program and its manual are in Dutch.*

## Installeren en gebruiken

Download de nieuwste versie bij [Releases](https://github.com/VTKRevue/maatwerk/releases/latest):

- **Windows 10/11**: `maatwerk-<versie>-windows-x86_64.zip`, uitpakken, `Maatwerk.exe` starten.
- **Linux** (x86-64, glibc 2.35 of nieuwer: Ubuntu 22.04, Debian 12, Fedora, Arch, …):
  `maatwerk-<versie>-linux-x86_64.tar.gz`, uitpakken, `./install.sh` (installeert in `~/.local`).

Zelf sporen scheiden en maten tellen (de analyse) zit in beide downloads. De eerste keer vraagt Maatwerk hoe je
de sporen wil scheiden, en pas daarna of het de onderdelen mag downloaden (Python, PyTorch, beat_this en de
modellen; enkele minuten):

| Keuze | Sporen | Per nummer (laptop) | Downloaden | Op schijf |
|---|---|---|---|---|
| **goed** (standaard) | 6: zang, drums, bas, gitaar, piano, rest | ±1 uur | ±2,0 GB | ±2,8 GB |
| **snel** (Demucs) | 4: zang, drums, bas, rest | ±15 min | ±0,7 GB | ±1,5 GB |

Plus ±150 MB per geanalyseerd nummer. Twee extra's per nummer, enkel als je erom vraagt (☰ → Sporen…): **reverb
uit** (de zang zonder galm; ±30–40 min, de eerste keer ±0,9 GB downloaden) en **lead en backing** apart (±1 uur,
de eerste keer ±0,2 GB). Op een snelle pc gaat alles ±2–3× sneller. Op Windows is de analyse nog experimenteel.

Alles over installeren, een pakket openen, afspelen, vertragen, loops, sneltoetsen en een probleem melden staat in
de **[handleiding](docs/handleiding.md)**. Een probleem of idee? Open een
[issue](https://github.com/VTKRevue/maatwerk/issues/new) (in Maatwerk: menu ☰ → **Probleem melden…**).

## Zelf bouwen

Nodig: Rust (via [rustup](https://rustup.rs); de versie staat in `rust-toolchain.toml`), een C++20-compiler
(GCC 12 of nieuwer, of Visual Studio 2022), `git`, `curl`, en op Linux de ALSA-headers (`libasound2-dev` /
`alsa-lib-devel`).

```bash
. scripts/env.sh                  # MW_DEPS = .deps/ (eigen instellingen: scripts/env.local.sh, niet in git)
third_party/bungee/fetch.sh       # Bungee (tijdrekking, C++) op een vaste versie, gecontroleerd met sha256
third_party/soundfont/fetch.sh    # de General MIDI-SoundFont (MIDI meespelen; ook voor de tests)
cargo build --release -p maatwerk # target/release/maatwerk
scripts/gate.sh                   # fmt, clippy, tests, release-build en de controles op de binary
```

Op Windows dezelfde stappen in Git Bash. De GitHub-workflows (`.github/workflows/`) bouwen en testen elke push op
Linux en Windows, en maken bij een tag `v<versie>` de downloads; `scripts/package.sh` maakt de archieven ook
lokaal. Die hebben ook de analyse-onderdelen nodig: `third_party/uv/fetch.sh` (voor Windows met
`--platform windows`) en `third_party/beat_this/fetch.sh`.

| Map | Inhoud |
|---|---|
| `crates/mw-core` | domeinmodel: tijd, maten, secties, loops, commando's en undo, het projectformaat |
| `crates/mw-stretch` | tijdrekking: Bungee (C++, MPL-2.0) achter een Rust-interface |
| `crates/mw-audio` | decoderen, DSP, de audio-engine, uitvoer |
| `crates/maatwerk` | het programma: venster, projecten en pakketten, analyse, partituren (MuseScore), diagnose |
| `workers/` | Python-workers voor de analyse (tellen met beat_this, sporen scheiden met Roformer-modellen of Demucs) |
| `third_party/` | vaste versies en checksums van Bungee, de SoundFont, uv en beat_this |
| `assets/` | icoon, `.desktop`-bestand, bestandstypes, lettertypes, het logo van de revue |

Mappen (elk te verzetten met een omgevingsvariabele):

| Wat | Standaard (Linux) | Variabele |
|---|---|---|
| instellingen, eigen sneltoetsen, EQ-presets | `~/.config/maatwerk/` | `MAATWERK_CONFIG_DIR` |
| analysecache (sporen, maatroosters) | `~/.cache/maatwerk/` | `MAATWERK_CACHE_DIR` |
| SoundFont (`soundfonts/`), analyse-omgeving | `~/.local/share/maatwerk/` | `MAATWERK_DATA_DIR` |
| laatste project en nummer, crashrapporten | `~/.local/state/maatwerk/` | `MAATWERK_STATE_DIR` |

Op Windows zijn dat de gewone mappen onder `%APPDATA%` en `%LOCALAPPDATA%`; de SoundFont mag ook in `soundfonts/`
naast `Maatwerk.exe` staan. `maatwerk --diagnose` toont versie en build; `MAATWERK_DEMO=1 maatwerk` opent een
demonummer.

Bij het bouwen kan `MAATWERK_REPO=eigenaar/naam` meegegeven worden: dan krijgt het programma de knop "Issue openen
op GitHub", de dagelijkse controle op nieuwe versies en de links naar de handleiding (de releases van deze repo
doen dat).

## Licentie

GPL-2.0 of later ([LICENSE](LICENSE)). Ingebouwd: Bungee en Eigen (MPL-2.0), PFFFT (BSD-achtig), de lettertypes
Inter en JetBrains Mono (OFL-1.1) en Rust-crates onder hun eigen licenties (een overzicht zit in elke download).
De SoundFont TimGM6mb (GPL-2) is een apart bestand naast het programma.
