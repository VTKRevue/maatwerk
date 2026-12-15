//! MIDI play-along (MS1): the controller's side of [`crate::midi`].
//!
//! - **Load**: "MIDI meespelen…" reads a `.mid` ([`Controller::load_midi_file`]) or exports the linked score with
//!   MuseScore ([`Controller::load_midi_from_score`]); on a worker thread, with the SoundFont (loaded once).
//! - **Map**: every frame ([`Controller::midi_tick`]) the song is mapped again when the grid, the score map or the
//!   linked score's structure changed, or a new file arrived; the engine gets it with the next sync (`SetMidi`).
//!   Grid and map changes wait until they stood still for [`REMAP_DEBOUNCE_S`] (no re-attack storm while a bar
//!   line is dragged). The linked score is read again with every newly read MIDI (and when the link changes), so
//!   the mapping uses the structure the export was made from; when that differs from the link, the score window
//!   asks ("Partituur gewijzigd").
//! - **Follow the files**: the source (`.mid`, or the `.mscz` for an export) is checked every 2 s; a newer file is
//!   read (exported) again, so "bewaren in MuseScore, opnieuw afspelen" just works.
//! - **Remember**: the choices live in the project as `"midi": {…}` ([`MidiSettings`]; mw-core keeps it as an
//!   unknown field), restored when the song opens. Not undoable, like the mixer's playback state.
//! - **Mix**: the MIDI strip has a level, mute and solo like a track: a soloed MIDI strip silences the tracks that
//!   are not soloed; a soloed track silences the MIDI unless it is soloed too.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
// File modification times: std (from the file system; never reached on the web, W3a).
use std::time::SystemTime;

use mw_audio::facade::{MidiSong, MidiSpec, SoundFont};
use mw_core::Grid;
use mw_core::ScoreMap;

use super::Controller;
use crate::midi::{self, MidiFile, MidiSettings, Mode, Report, export, soundfont};
use crate::score::{self, PlayedBar};

/// How often the source file's modification time is checked (s).
const POLL_S: f64 = 2.0;
/// A grid or score-map change is mapped once it stood still this long (s).
pub const REMAP_DEBOUNCE_S: f64 = 0.15;

/// What a load produced.
struct Loaded {
    file: MidiFile,
    /// The `.mid` read (the export in the cache, or the user's file).
    path: PathBuf,
    soundfont: SoundFont,
}

/// Where the MIDI comes from, resolved.
#[derive(Debug, Clone, PartialEq)]
enum Source {
    File(PathBuf),
    Score(PathBuf),
}

/// User configuration (`settings.toml`): the MuseScore command and an own SoundFont.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MidiConfig {
    /// `musescore = "…"` (one program) or `["prog", "arg", …]`, `~` expanded.
    pub musescore: Option<Vec<String>>,
    /// `soundfont = "…"`, `~` expanded.
    pub soundfont: Option<PathBuf>,
}

/// What the mapping was made from.
#[derive(Debug, Clone, PartialEq)]
struct MapKey {
    grid: Option<Grid>,
    map: ScoreMap,
    /// Structure hash of the score as read with the file ([`MidiPlay::played`]).
    played: Option<String>,
    file_gen: u64,
}

/// When the linked score was read: for which file read and which link.
type PlayedKey = (u64, Option<(String, String)>);
/// The linked score as read: its structure hash and unrolled bars.
type Played = (String, Arc<Vec<PlayedBar>>);

/// The MIDI play-along state of the open song.
#[derive(Default)]
pub struct MidiPlay {
    /// The project's choices; `None` = no MIDI.
    pub settings: Option<MidiSettings>,
    /// The read file.
    pub file: Option<Arc<MidiFile>>,
    file_gen: u64,
    soundfont: Option<SoundFont>,
    song: Option<Arc<MidiSong>>,
    key: Option<MapKey>,
    /// How the last mapping went.
    pub report: Option<Report>,
    /// The linked score's unrolled bars and structure hash, read for the current file and link.
    played: Option<(PlayedKey, Option<Played>)>,
    /// The score read with the MIDI differs from the link: the score window asks (taken by `ui::score`).
    pub score_changed: bool,
    /// A grid or map change waiting for [`REMAP_DEBOUNCE_S`] of quiet: the key and since when.
    remap_wait: Option<(MapKey, f64)>,
    loading: Option<Receiver<Result<Loaded, String>>>,
    /// What is loading ("MIDI maken met MuseScore…"), for the window.
    pub busy: Option<String>,
    /// The last load error (Dutch), for the window.
    pub error: Option<String>,
    source: Option<(Source, Option<SystemTime>)>,
    next_poll: f64,
    song_gen: u64,
    /// The `settings.toml` part.
    pub config: MidiConfig,
    /// The settings window's MuseScore test (`--version`) while it runs.
    musescore_check: Option<Receiver<Result<(String, String), String>>>,
    /// Its last answer: the version line and the command, or a Dutch error.
    pub musescore_version: Option<Result<(String, String), String>>,
}

impl std::fmt::Debug for MidiPlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiPlay")
            .field("settings", &self.settings)
            .field("busy", &self.busy)
            .finish_non_exhaustive()
    }
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl Controller {
    /// The MIDI play-along is set up for this song (the strip shows).
    pub fn midi_active(&self) -> bool {
        self.midi.settings.is_some()
    }

    /// The mapped song is ready (it plays).
    pub fn midi_ready(&self) -> bool {
        self.midi.song.is_some()
    }

    /// Reads a `.mid` chosen by hand ("MIDI meespelen…" → "MIDI-bestand kiezen…").
    pub fn load_midi_file(&mut self, path: PathBuf) {
        let mut s = self.midi.settings.clone().unwrap_or_default();
        s.path = Some(self.midi_relative(&path));
        s.from_score = false;
        self.set_midi_settings(Some(s));
        self.start_midi_load(Source::File(path));
    }

    /// Exports the linked score with MuseScore and reads that ("Uit de gekoppelde partituur").
    pub fn load_midi_from_score(&mut self) {
        let Some(mscz) = self.linked_score_path() else {
            self.error("Koppel eerst een partituur (Partituur koppelen… in het menu linksboven).");
            return;
        };
        let mut s = self.midi.settings.clone().unwrap_or_default();
        s.path = None;
        s.from_score = true;
        self.set_midi_settings(Some(s));
        self.start_midi_load(Source::Score(mscz));
    }

    /// Reads the source again; a score is exported again by MuseScore (its cached export is deleted first).
    pub fn reload_midi(&mut self) {
        if let Some(src) = self.midi_source() {
            if let Source::Score(mscz) = &src
                && let Some(cache) = self.midi_cache_root()
                && let Ok(out) = export::cached_path(&cache, mscz)
            {
                let _ = std::fs::remove_file(out);
            }
            self.start_midi_load(src);
        }
    }

    fn midi_cache_root(&self) -> Option<PathBuf> {
        (self.cache_root.clone()).or_else(|| crate::analysis::cache::cache_root().ok())
    }

    /// The MuseScore command of the settings window (one program; `None` = the defaults), also in the settings
    /// (saved with them).
    pub fn set_musescore(&mut self, program: Option<String>) {
        self.midi.config.musescore = program
            .map(|p| crate::settings::expand_home(p.trim()))
            .filter(|p| !p.is_empty())
            .map(|p| vec![p]);
        self.settings.musescore = self.midi.config.musescore.clone();
        self.midi.musescore_version = None;
    }

    /// Runs `<MuseScore command> --version` on a thread (the settings window's test button).
    pub fn check_musescore(&mut self) {
        let cmd = self.midi.config.musescore.clone();
        let (tx, rx) = mpsc::channel();
        let waker = self.waker.clone();
        let spawned = std::thread::Builder::new()
            .name("maatwerk-mscore".into())
            .spawn(move || {
                let _ = tx.send(export::version(cmd.as_deref(), export::VERSION_TIMEOUT));
                if let Some(w) = waker {
                    w();
                }
            });
        self.midi.musescore_version = None;
        match spawned {
            Ok(_) => self.midi.musescore_check = Some(rx),
            Err(e) => self.midi.musescore_version = Some(Err(format!("Testen kon niet starten: {e}"))),
        }
    }

    /// The MuseScore test runs.
    pub fn musescore_checking(&self) -> bool {
        self.midi.musescore_check.is_some()
    }

    /// No more MIDI for this song.
    pub fn remove_midi(&mut self) {
        self.set_midi_settings(None);
        self.reset_midi();
        self.after_change();
    }

    /// A fresh play-along state for the song; the configuration, the loaded SoundFont and the MuseScore test stay.
    fn reset_midi(&mut self) {
        let old = std::mem::take(&mut self.midi);
        self.midi = MidiPlay {
            config: old.config,
            soundfont: old.soundfont,
            musescore_check: old.musescore_check,
            musescore_version: old.musescore_version,
            song_gen: self.song_gen,
            ..MidiPlay::default()
        };
    }

    /// Changes the project's MIDI choices (strip, mode, parts) and syncs.
    pub fn edit_midi(&mut self, f: impl FnOnce(&mut MidiSettings)) {
        if let Some(mut s) = self.midi.settings.clone() {
            f(&mut s);
            self.set_midi_settings(Some(s));
            self.after_change();
        }
    }

    /// Part `name` on or off.
    pub fn set_midi_part(&mut self, name: &str, on: bool) {
        self.edit_midi(|s| {
            s.off.retain(|n| n != name);
            if !on {
                s.off.push(name.to_owned());
            }
        });
    }

    /// Every part on (`true`) or off.
    pub fn set_all_midi_parts(&mut self, on: bool) {
        let names: Vec<String> = (self.midi.file.iter())
            .flat_map(|f| f.parts.iter().map(|p| p.name.clone()))
            .collect();
        self.edit_midi(|s| s.off = if on { Vec::new() } else { names });
    }

    fn set_midi_settings(&mut self, s: Option<MidiSettings>) {
        let extra = &mut self.state.project.extra;
        match &s {
            Some(s) => {
                extra.insert(
                    midi::PROJECT_KEY.to_owned(),
                    serde_json::to_value(s).expect("plain data"),
                );
            }
            None => {
                extra.remove(midi::PROJECT_KEY);
            }
        }
        self.midi.settings = s;
    }

    /// `path` relative to the project file's folder when it is inside it (else absolute).
    fn midi_relative(&self, path: &Path) -> String {
        let abs = crate::project_io::canonical(path);
        let base =
            (self.session.as_ref()).and_then(|s| s.project_path.parent().map(crate::project_io::canonical));
        match base.as_ref().and_then(|b| abs.strip_prefix(b).ok()) {
            Some(rel) => rel.to_string_lossy().replace('\\', "/"),
            None => abs.to_string_lossy().into_owned(),
        }
    }

    fn linked_score_path(&self) -> Option<PathBuf> {
        let link = self.state.project.score.as_ref()?;
        let project = &self.session.as_ref()?.project_path;
        Some(score::resolve(project, link))
    }

    /// The source the settings name.
    fn midi_source(&self) -> Option<Source> {
        let s = self.midi.settings.as_ref()?;
        if s.from_score {
            return self.linked_score_path().map(Source::Score);
        }
        let p = PathBuf::from(s.path.as_ref()?);
        if p.is_absolute() {
            return Some(Source::File(p));
        }
        let base = self.session.as_ref()?.project_path.parent()?.to_path_buf();
        Some(Source::File(base.join(p)))
    }

    fn start_midi_load(&mut self, src: Source) {
        let data = crate::analysis::setup::DataDir::from_env().ok().map(|d| d.root);
        let sf_path = soundfont::find(data.as_deref(), self.midi.config.soundfont.as_deref());
        let have_sf = self.midi.soundfont.clone();
        let musescore = self.midi.config.musescore.clone();
        let cache = self.midi_cache_root();
        let (tx, rx) = mpsc::channel();
        let waker = self.waker.clone();
        self.midi.busy = Some(match &src {
            Source::Score(_) => "MIDI maken met MuseScore…".to_owned(),
            Source::File(_) => "MIDI lezen…".to_owned(),
        });
        self.midi.error = None;
        self.midi.source = Some((
            src.clone(),
            match &src {
                Source::File(p) | Source::Score(p) => mtime(p),
            },
        ));
        let job = move || -> Result<Loaded, String> {
            let path = match &src {
                Source::File(p) => p.clone(),
                Source::Score(mscz) => {
                    let cache = cache.ok_or("Geen cachemap voor de MIDI-export.")?;
                    let out = export::cached_path(&cache, mscz)?;
                    if !out.is_file() {
                        export::export(mscz, &out, musescore.as_deref(), export::TIMEOUT)?;
                    }
                    out
                }
            };
            let file = MidiFile::read(&path)?;
            if file.notes.is_empty() {
                return Err("Het MIDI-bestand bevat geen noten.".into());
            }
            let soundfont = match have_sf {
                Some(s) => s,
                None => {
                    let p = sf_path.ok_or_else(|| soundfont::missing(data.as_deref()))?;
                    SoundFont::load(&p)?
                }
            };
            Ok(Loaded {
                file,
                path,
                soundfont,
            })
        };
        let spawned = std::thread::Builder::new()
            .name("maatwerk-midi".into())
            .spawn(move || {
                let _ = tx.send(job());
                if let Some(w) = waker {
                    w();
                }
            });
        match spawned {
            Ok(_) => self.midi.loading = Some(rx),
            Err(e) => {
                self.midi.busy = None;
                self.error(format!("MIDI laden kon niet starten: {e}"));
            }
        }
    }

    /// Once per frame (from [`Controller::tick`]): a newly opened song restores its MIDI; loads finish; the
    /// source files are watched; the mapping follows grid, score map and score.
    pub(super) fn midi_tick(&mut self) {
        if self.midi.song_gen != self.song_gen {
            self.midi_after_open();
        }
        if let Some(rx) = &self.midi.loading {
            match rx.try_recv() {
                Ok(r) => {
                    self.midi.loading = None;
                    self.midi.busy = None;
                    match r {
                        Ok(l) => {
                            let name = l
                                .path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            let parts = l.file.parts.len();
                            self.midi.soundfont = Some(l.soundfont);
                            self.midi.file = Some(Arc::new(l.file));
                            self.midi.file_gen += 1;
                            let from_score = self.midi.settings.as_ref().is_some_and(|s| s.from_score);
                            self.info(if from_score {
                                format!("MIDI uit de partituur: {parts} partijen.")
                            } else {
                                format!("{name}: {parts} partijen.")
                            });
                        }
                        Err(e) => {
                            self.midi.error = Some(e.clone());
                            self.error(e);
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.midi.loading = None;
                    self.midi.busy = None;
                    self.error("MIDI laden is onverwacht gestopt.");
                }
            }
        }
        if self.midi.loading.is_none() && self.now >= self.midi.next_poll {
            self.midi.next_poll = self.now + POLL_S;
            if let Some((src, seen)) = &self.midi.source {
                let p = match src {
                    Source::File(p) | Source::Score(p) => p,
                };
                let now = mtime(p);
                if now.is_some() && now != *seen && self.midi.file.is_some() {
                    let src = src.clone();
                    self.start_midi_load(src);
                }
            }
        }
        if let Some(rx) = &self.midi.musescore_check {
            match rx.try_recv() {
                Ok(r) => {
                    self.midi.musescore_version = Some(r);
                    self.midi.musescore_check = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.midi.musescore_check = None,
            }
        }
        self.midi_remap();
    }

    /// The song opened: read its MIDI choices and load the source.
    fn midi_after_open(&mut self) {
        self.reset_midi();
        let s = (self.state.project.extra.get(midi::PROJECT_KEY))
            .and_then(|v| serde_json::from_value::<MidiSettings>(v.clone()).ok());
        self.midi.settings = s;
        if let Some(src) = self.midi_source() {
            self.start_midi_load(src);
        }
    }

    /// The linked score's unrolled bars, read again for a newly read file or a changed link (not keyed on the
    /// link's hash: a score saved in MuseScore keeps its link until the map is made again). Flags
    /// [`MidiPlay::score_changed`] when the structure read differs from the link.
    fn midi_played(&mut self) -> Option<Played> {
        let link = self.state.project.score.as_ref();
        let key: PlayedKey = (
            self.midi.file_gen,
            link.map(|l| (l.path.clone(), l.sha256.clone())),
        );
        if let Some((k, played)) = &self.midi.played
            && *k == key
        {
            return played.clone();
        }
        let fresh = (self.linked_score_path())
            .and_then(|p| score::load(&p).ok())
            .map(|l| (l.hash, Arc::new(l.played)));
        if let (Some(l), Some((hash, _))) = (link, &fresh)
            && l.sha256 != *hash
        {
            self.midi.score_changed = true;
        }
        self.midi.played = Some((key, fresh.clone()));
        fresh
    }

    /// Maps the file again when what it depends on changed (a grid or map change once it stood still).
    fn midi_remap(&mut self) {
        let (Some(file), Some(sf)) = (self.midi.file.clone(), self.midi.soundfont.clone()) else {
            self.midi.song = None;
            return;
        };
        let played = self.midi_played();
        let key = MapKey {
            grid: self.state.project.grid.clone(),
            map: self.state.project.score_map.clone(),
            played: played.as_ref().map(|(h, _)| h.clone()),
            file_gen: self.midi.file_gen,
        };
        if self.midi.key.as_ref() == Some(&key) {
            self.midi.remap_wait = None;
            return;
        }
        // Only the grid or the map changed (a drag, arrow presses): wait until it stands still.
        let layout_only =
            (self.midi.key.as_ref()).is_some_and(|k| k.file_gen == key.file_gen && k.played == key.played);
        if layout_only {
            match &self.midi.remap_wait {
                Some((k, since)) if *k == key => {
                    if self.now - since < REMAP_DEBOUNCE_S {
                        return;
                    }
                }
                _ => {
                    self.midi.remap_wait = Some((key, self.now));
                    return;
                }
            }
        }
        self.midi.remap_wait = None;
        self.midi.key = Some(key);
        let Some(grid) = self.state.project.grid.clone() else {
            self.midi.song = None;
            self.midi.report = None;
            return;
        };
        let map = self.state.project.score_map.clone();
        let score = played.as_ref().map(|(_, p)| (&map, p.as_slice()));
        let (song, report) = midi::mapped_song(&file, &sf, &grid, score);
        if let Some(m) = &report.mismatch
            && self.midi.report.as_ref().and_then(|r| r.mismatch.as_ref()) != Some(m)
        {
            self.error(m.clone());
        }
        self.midi.song = song;
        self.midi.report = Some(report);
        self.sync();
    }

    /// Seconds until a waiting grid or map change is mapped (the UI draws a frame then).
    pub fn midi_remap_in(&self) -> Option<f64> {
        let (_, since) = self.midi.remap_wait.as_ref()?;
        Some((since + REMAP_DEBOUNCE_S - self.now).max(0.0))
    }

    /// The parts that are off, as the engine's mask.
    fn midi_parts_off(&self) -> u64 {
        let (Some(s), Some(f)) = (&self.midi.settings, &self.midi.file) else {
            return 0;
        };
        (f.parts.iter().enumerate())
            .filter(|(_, p)| s.off.contains(&p.name))
            .fold(0, |m, (i, _)| m | (1 << i))
    }

    /// Any track is soloed.
    fn any_track_solo(&self) -> bool {
        self.mix_tracks().iter().any(mw_core::Track::soloed)
    }

    /// The MIDI strip is soloed (and playing).
    pub(super) fn midi_solo(&self) -> bool {
        self.midi.song.is_some() && self.midi.settings.as_ref().is_some_and(|s| s.solo)
    }

    /// Per project track: heard now (not muted, not silenced by a soloed track or by the soloed MIDI strip, and
    /// while its parts play at least one of them on, 0.7.0). The one rule for the engine's mix, the console's
    /// dimming, the timeline lanes, the diagnose report and the remote/mini window.
    pub fn tracks_heard(&self) -> Vec<bool> {
        // As the strips act (on a phone without their parts: `mix_tracks`).
        let tracks = &*self.mix_tracks();
        let midi_solo = self.midi_solo();
        let some_part = |t: &mw_core::Track| match (self.strip_source(t), t.shown_parts()) {
            (mw_core::mixer::StripSource::Parts { .. }, Some(p)) => {
                mw_core::mixer::Part::ALL.into_iter().any(|x| p.part_audible(x))
            }
            _ => true,
        };
        (mw_core::mixer::audibility(tracks, self.state.listen).into_iter())
            .zip(tracks)
            .map(|(a, t)| a && (!midi_solo || t.soloed()) && some_part(t))
            .collect()
    }

    /// The MIDI strip is heard (not muted, its fader above the bottom, no other solo; review of 0.7.0, desktop #1:
    /// at −∞ it is silent, so "afwisselend" falls back to "samen" as for a muted MIDI).
    pub fn midi_audible(&self) -> bool {
        let Some(s) = &self.midi.settings else {
            return false;
        };
        let silent = mw_core::mixer::gain_or_silent(s.gain_db).is_none();
        !s.mute && !silent && (s.solo || !self.any_track_solo())
    }

    /// Something of the MIDI is heard now: a mapped song, the strip audible, at least one part on.
    fn midi_heard(&self) -> bool {
        let parts = self.midi.file.as_ref().map_or(0, |f| f.parts.len());
        self.midi_ready() && self.midi_audible() && self.midi_parts_off().count_ones() < parts as u32
    }

    /// "Afwisselend" when something of the MIDI is heard, else "samen" (a muted MIDI does not silence every
    /// other pass).
    fn midi_mode(&self) -> Mode {
        match &self.midi.settings {
            Some(s) if self.midi_heard() => s.mode,
            _ => Mode::Together,
        }
    }

    /// What the engine gets (`SetMidi`).
    pub(super) fn desired_midi(&self) -> MidiSpec {
        let Some(s) = &self.midi.settings else {
            return MidiSpec::default();
        };
        MidiSpec {
            song: self.midi.song.clone(),
            gain_db: self.midi_audible().then_some(s.gain_db),
            mode: self.midi_mode().engine(),
            parts_off: self.midi_parts_off(),
        }
    }

    /// In "afwisselend" with a loop: whether the pass being heard is the MIDI's (`Some(true)`) or the recording's.
    pub fn midi_pass_is_midi(&self) -> Option<bool> {
        let pass = self.status().loop_pass;
        (self.midi_mode() == Mode::Alternate && pass > 0).then_some(pass.is_multiple_of(2))
    }
}
