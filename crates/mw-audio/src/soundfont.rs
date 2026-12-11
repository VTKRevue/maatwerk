//! A loaded SoundFont for the MIDI play-along (MS1). Outside `engine` so the facade (which carries it in
//! [`MidiSong`](crate::facade::MidiSong)) builds without the engine feature (W3a: the web UI).

use std::fmt;
use std::path::Path;
use std::sync::Arc;

/// A loaded SoundFont (`.sf2`), shared by every synth that plays it. Cheap to clone.
#[derive(Clone)]
pub struct SoundFont {
    pub(crate) inner: Arc<rustysynth::SoundFont>,
    name: Arc<str>,
}

impl fmt::Debug for SoundFont {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoundFont")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl SoundFont {
    /// Reads an `.sf2` file (Dutch error).
    pub fn load(path: &Path) -> Result<SoundFont, String> {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("{} kon niet gelezen worden: {e}", path.display()))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::read(&mut std::io::BufReader::new(file), &name)
    }

    /// Parses `.sf2` bytes (Dutch error).
    pub fn from_bytes(bytes: &[u8], name: &str) -> Result<SoundFont, String> {
        Self::read(&mut std::io::Cursor::new(bytes), name)
    }

    fn read(r: &mut impl std::io::Read, name: &str) -> Result<SoundFont, String> {
        let sf = rustysynth::SoundFont::new(r)
            .map_err(|e| format!("{name} is geen bruikbare SoundFont (.sf2): {e}"))?;
        Ok(SoundFont {
            inner: Arc::new(sf),
            name: name.into(),
        })
    }

    /// File name it was loaded from.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Number of presets (instruments and drum kits).
    pub fn presets(&self) -> usize {
        self.inner.get_presets().len()
    }
}
