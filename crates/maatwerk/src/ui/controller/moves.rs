//! "Stuk verplaatsen" (0.7 laptop test, DESIGN §5 `stem_moves`): the maker moves the range of the active loop from
//! one strip's stem to another's (☰ → Sporen…, "Voor de band"). Adding and removing are undoable project edits; after
//! any change of the list (also by undo/redo) the song's tracks are decoded again with the moves applied
//! (`session::refresh_analysis` → `session::build` → `apply_stem_moves`) and handed to the engine; the playhead, the
//! transport and everything else stay.

use mw_core::{StemMove, StemMoveCmd, TrackId, TransportCmd};

use super::{Controller, LoadKind};
use crate::session::{self, OpenedSession};

/// Why "Verplaats" cannot run without a loop.
pub const MOVE_NO_LOOP: &str = "Zet eerst een loop over het stuk";
/// Why it cannot run with the same strip twice.
pub const MOVE_SAME: &str = "Kies twee verschillende sporen";
/// Toast after the tracks were loaded again.
pub const MOVED: &str = "Sporen aangepast.";
/// Toast when a new separation drops the moves.
pub const MOVES_CLEARED: &str = "De verplaatste stukken zijn gewist: de sporen zijn opnieuw gescheiden.";

impl Controller {
    /// The maker's "Stuk verplaatsen" applies to this song: a song with at least two stems (not in the browser, not
    /// a band member's copy of a package song, not a stem folder).
    pub fn stem_moves_editable(&self) -> bool {
        let folder = matches!(
            self.state.project.audio,
            mw_core::project::AudioSource::StemsFolder { .. }
        );
        let stems = self
            .state
            .project
            .tracks
            .iter()
            .filter(|t| !t.is_original())
            .count();
        !self.is_web() && !self.notes_locked() && !folder && stems >= 2 && self.has_session()
    }

    /// Why moving `from` → `to` over the active loop cannot run now (`None`: it can).
    pub fn stem_move_disabled(&self, from: &TrackId, to: &TrackId) -> Option<&'static str> {
        if self.state.active_loop.is_none() {
            Some(MOVE_NO_LOOP)
        } else if from == to {
            Some(MOVE_SAME)
        } else if self.loading() {
            Some(super::BUSY)
        } else {
            None
        }
    }

    /// Moves the active loop's range of `from`'s stem to `to` (one undo step); the tracks load again.
    pub fn add_stem_move(&mut self, from: TrackId, to: TrackId) {
        if let Some(why) = self.stem_move_disabled(&from, &to) {
            self.error(why);
            return;
        }
        let Some(l) = self.state.active_loop.as_ref() else {
            return;
        };
        let (start, end) = (l.start.0, l.end.0);
        self.execute_or_toast(StemMoveCmd::Add(StemMove { from, to, start, end }));
    }

    /// Removes move `index` (one undo step); the tracks load again.
    pub fn remove_stem_move(&mut self, index: usize) {
        self.execute_or_toast(StemMoveCmd::Remove { index });
    }

    /// After any change: when the list of moves differs from the one the loaded tracks have (add, remove, undo,
    /// redo), decode the song again with the moves applied. Not in the browser (there they come with the song)
    /// nor while something loads (a change cannot happen then; the load in flight sets its own list).
    pub(super) fn check_stem_moves(&mut self) {
        if self.is_web() || self.loading() || self.state.project.stem_moves == self.moves_loaded {
            return;
        }
        self.moves_loaded = self.state.project.stem_moves.clone();
        // The demo has no files to decode again.
        let Some(project_path) = (self.session.as_ref())
            .filter(|s| s.autosave)
            .map(|s| s.project_path.clone())
        else {
            return;
        };
        let Some(root) = (self.song_cache_root()).or_else(|| crate::analysis::cache_root().ok()) else {
            return;
        };
        let project = self.state.project.clone();
        self.spawn_loader(LoadKind::Moves, "Sporen".to_owned(), move |progress| {
            session::refresh_analysis(&project_path, &project, &root, progress)
        });
    }

    /// A `LoadKind::Moves` load failed: the loaded tracks no longer match any list, so the next change loads again.
    pub(super) fn moves_failed(&mut self) {
        self.moves_loaded = vec![StemMove {
            from: TrackId::new(""),
            to: TrackId::new(""),
            start: 0.0,
            end: 0.0,
        }];
    }

    /// The tracks with the moves applied are back (`LoadKind::Moves`): only the PCM changes (the project is the
    /// one the moves were made in); the lanes and K2 follow; playback goes on where it was.
    pub(super) fn install_moved(&mut self, opened: OpenedSession) {
        let playing = self.state.transport.playing;
        let playhead = self.playhead();
        let OpenedSession {
            tracks, envelopes, ..
        } = opened;
        self.load_tracks(tracks, envelopes);
        self.info(MOVED);
        if let Err(e) = self.execute(TransportCmd::Seek { to: playhead }) {
            self.error(e);
        }
        if playing {
            self.execute_or_toast(TransportCmd::Play { from: None });
        }
    }
}
