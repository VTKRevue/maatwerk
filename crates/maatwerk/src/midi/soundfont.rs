//! Where the General MIDI SoundFont of the play-along is (DESIGN §4.6, §13). It is a separate file, never part of
//! the binary: the pinned TimGM6mb (`third_party/soundfont/`) ships next to it. The Linux installers put it into
//! `{data}/soundfonts/`; the Windows zip has it in `soundfonts/` next to `Maatwerk.exe`.
//!
//! Order: `$MAATWERK_SOUNDFONT`; `soundfont = "…"` in `settings.toml`; `{data}/soundfonts/TimGM6mb.sf2`; any other
//! `.sf2` there (by name); `soundfonts/TimGM6mb.sf2` next to the program (the Windows zip, an unpacked Linux
//! archive); a General MIDI SoundFont of the system (Fedora's `fluid-soundfont-gm`, Debian's `timgm6mb-soundfont`).

use std::path::{Path, PathBuf};

/// Environment variable naming a `.sf2` (tests, the workstation).
pub const SOUNDFONT_ENV: &str = "MAATWERK_SOUNDFONT";
/// The SoundFont the installers put in `{data}/soundfonts/` (and the Windows zip next to the program).
pub const DEFAULT_FILE: &str = "TimGM6mb.sf2";
/// Shipped SoundFonts' folder in the data folder.
pub const FOLDER: &str = "soundfonts";

/// System General MIDI SoundFonts, tried last.
const SYSTEM: [&str; 4] = [
    "/usr/share/soundfonts/FluidR3_GM.sf2",
    "/usr/share/soundfonts/default.sf2",
    "/usr/share/sounds/sf2/FluidR3_GM.sf2",
    "/usr/share/sounds/sf2/TimGM6mb.sf2",
];

/// The candidates in order (existing or not).
pub fn candidates(data: Option<&Path>, configured: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = std::env::var_os(SOUNDFONT_ENV).filter(|p| !p.is_empty()) {
        out.push(PathBuf::from(p));
    }
    out.extend(configured.map(Path::to_path_buf));
    if let Some(d) = data {
        let dir = d.join(FOLDER);
        out.push(dir.join(DEFAULT_FILE));
        let mut others: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sf2")))
            .collect();
        others.sort();
        out.extend(others);
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        out.push(dir.join(FOLDER).join(DEFAULT_FILE));
    }
    out.extend(SYSTEM.iter().map(PathBuf::from));
    out
}

/// The first SoundFont that exists.
pub fn find(data: Option<&Path>, configured: Option<&Path>) -> Option<PathBuf> {
    candidates(data, configured).into_iter().find(|p| p.is_file())
}

/// The Dutch message when there is none.
pub fn missing(data: Option<&Path>) -> String {
    let dir = data.map_or_else(
        || "~/.local/share/maatwerk".to_owned(),
        |d| d.display().to_string(),
    );
    format!(
        "Geen MIDI-klanken (SoundFont) gevonden. Installeer Maatwerk opnieuw, of zet een \
         General MIDI-.sf2 in {dir}/{FOLDER}/."
    )
}
