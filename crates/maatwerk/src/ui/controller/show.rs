//! The open show ("project" in the UI; phase 4a step 2, DESIGN "Changes in 0.4.0"): the controller's side of
//! [`crate::show`].
//!
//! - **Open** ([`Controller::open_show`], also through [`Controller::open_path`] for a `.maatwerkproject`): the
//!   show file is read, remembered, and its `last_song` (else the first song in show order that exists) opens.
//! - **Membership**: after every installed song ([`Controller::link_show`]) the open song is looked up in the
//!   show by its file. In it: `last_song` follows (show file written). Not in it (a song opened directly, the
//!   demo): the show closes, as before projects existed, unless the song belongs to one of the recent projects
//!   (by its `id`, and that show file points at it): then that project opens around it. A show whose open song
//!   failed to load closes too ([`Controller::close_show_without_its_song`]); taking the open song out opens the
//!   next song of the show (the show closes only when none is left).
//! - **Edits** (☰ and the "Project…" window): new show, add a song (its song file gets an `id`, and is created
//!   for an audio file without one), remove (files stay), show number, title and artist. The show file is small
//!   and written at once ([`crate::show::save`]), unless someone else changed the file since it was read: then
//!   it is read again and the edit is dropped (a toast says so). A song that is not open is written directly,
//!   the open song through the usual autosave.

use std::path::{Path, PathBuf};

use mw_core::project::{AudioSource, Project};

use super::{Controller, clean_title, title_for};
use crate::project_io;
use crate::show::{self, Show, ShowSong, SongStatus};

/// The show that is open.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenShow {
    /// The `.maatwerkproject` file.
    pub path: PathBuf,
    /// Its contents (as last written).
    pub show: Show,
    /// Id of the open song when it belongs to the show.
    pub open_song: Option<String>,
    /// The file's text as last read or written (to notice a change by someone else).
    pub on_disk: String,
}

/// One song of the open show, for the song list and the "Project…" window.
#[derive(Debug, Clone, PartialEq)]
pub struct ShowEntry {
    /// The song's id in the show.
    pub id: String,
    /// Show number.
    pub number: Option<u32>,
    /// The song file (absolute).
    pub path: PathBuf,
    /// The song's name (the file name, cleaned, when it has none or is not found).
    pub title: String,
    /// The artist, when known.
    pub artist: Option<String>,
    /// The cheap checks ([`SongStatus`]).
    pub status: SongStatus,
    /// It is the open song.
    pub open: bool,
}

impl ShowEntry {
    /// "06. Trage Wals — Testartiest".
    pub fn label(&self) -> String {
        show::song_label(self.number, &self.title, self.artist.as_deref())
    }
}

/// Trimmed, single spaces; `None` when empty.
fn tidy(text: &str) -> Option<String> {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

impl Controller {
    /// The open song's label: "06. Trage Wals — Testartiest" (the number only when it belongs to the open show).
    pub fn song_label(&self) -> Option<String> {
        let s = self.session.as_ref()?;
        let number = (self.show.as_ref())
            .and_then(|o| o.show.song(o.open_song.as_deref()?))
            .and_then(|x| x.number);
        Some(show::song_label(
            number,
            &s.title,
            self.state.project.artist.as_deref(),
        ))
    }

    /// The open song belongs to the open show.
    pub fn in_show(&self) -> bool {
        self.show.as_ref().is_some_and(|o| o.open_song.is_some())
    }

    /// Opens the show file `path`: remembered, then its last song (or the first in show order that exists) opens
    /// unless it is open already.
    pub fn open_show(&mut self, path: PathBuf) {
        if self.loading() {
            self.info("Er wordt al iets geladen.");
            return;
        }
        let path = show::canonical(&path);
        let (loaded, on_disk) = match show::read(&path) {
            Ok(s) => s,
            Err(e) => {
                self.error(format!("{e:#}"));
                return;
            }
        };
        self.show = Some(OpenShow {
            path: path.clone(),
            show: loaded,
            open_song: None,
            on_disk,
        });
        self.show_gen += 1;
        let open_song = self.find_open_song();
        let start = self.show_start_song();
        let o = self.show.as_mut().expect("just set");
        o.open_song = open_song.clone();
        let title = o.show.title.clone();
        let empty = o.show.songs.is_empty();
        match start {
            Some((id, file)) if Some(&id) != open_song.as_ref() => self.open_path(file),
            Some(_) => self.remember_song(),
            None if empty => {
                self.remember_show_only(&path, &title);
                self.info(format!(
                    "Project {title} is nog leeg: voeg nummers toe via het menu (linksboven) → Project…"
                ));
            }
            None => {
                self.remember_show_only(&path, &title);
                self.error(format!("Geen enkel nummer van {title} is gevonden."));
            }
        }
    }

    /// Records the show in `sessie.json` while its song is not (yet) the open one.
    fn remember_show_only(&self, path: &Path, title: &str) {
        if let Some(dir) = &self.state_dir {
            crate::sessie::remember_project(dir, path, title);
        }
    }

    /// The song an opened show starts with: `last_song` if its file is there, else the first in show order whose
    /// file is there.
    fn show_start_song(&self) -> Option<(String, PathBuf)> {
        let o = self.show.as_ref()?;
        let file = |s: &ShowSong| Show::song_path(&o.path, s);
        let last = (o.show.last_song.as_deref())
            .and_then(|id| o.show.song(id))
            .filter(|s| file(s).is_file());
        let pick = last.or_else(|| o.show.ordered().into_iter().find(|s| file(s).is_file()))?;
        Some((pick.id.clone(), file(pick)))
    }

    /// The id of the open song in the open show, by its file.
    pub(super) fn find_open_song(&self) -> Option<String> {
        if self.is_web() {
            return self.web_open_song();
        }
        let (o, s) = (self.show.as_ref()?, self.session.as_ref()?);
        o.show.find(&o.path, &s.project_path).map(|x| x.id.clone())
    }

    /// After a song was installed: the open show follows it (`last_song`) or, when the song is not in it, closes;
    /// then a recent project the song belongs to opens around it.
    pub(super) fn link_show(&mut self) {
        if self.show.is_some() {
            self.show_gen += 1;
            match self.find_open_song() {
                Some(id) => return self.follow_open_song(id),
                None => self.show = None,
            }
        }
        self.reopen_recent_show();
    }

    /// The open song (`id`) is in the open show: it becomes the show's `last_song`.
    fn follow_open_song(&mut self, id: String) {
        let Some(o) = self.show.as_mut() else { return };
        o.open_song = Some(id.clone());
        if o.show.last_song.as_ref() != Some(&id) {
            o.show.last_song = Some(id);
            self.save_show();
        }
    }

    /// A song opened on its own (a recent song, the file manager) that is in one of the recent projects (same
    /// song `id`, and that show file points at this song file): that project opens around it. Reads only the
    /// recent show files (at most [`crate::sessie::MAX_RECENT`] small files).
    fn reopen_recent_show(&mut self) {
        let Some(dir) = self.state_dir.clone() else { return };
        let Some(file) = (self.session.as_ref())
            .filter(|s| s.autosave)
            .map(|s| show::canonical(&s.project_path))
        else {
            return;
        };
        let Some(id) = self.state.project.id.clone() else {
            return;
        };
        for path in crate::sessie::recent_projects(&dir) {
            let Ok((loaded, on_disk)) = show::read(&path) else {
                continue;
            };
            let ours =
                (loaded.song(&id)).is_some_and(|x| show::canonical(&Show::song_path(&path, x)) == file);
            if ours {
                self.show = Some(OpenShow {
                    path: show::canonical(&path),
                    show: loaded,
                    open_song: None,
                    on_disk,
                });
                self.show_gen += 1;
                self.follow_open_song(id);
                return;
            }
        }
    }

    /// The open show closes when a song is open that is not in it (the show's song failed to load, or the open
    /// song was taken out); `last.project` is forgotten, so the next start opens the song alone.
    pub(super) fn close_show_without_its_song(&mut self) {
        if self.session.is_some() && self.show.is_some() && !self.in_show() {
            self.show = None;
            self.show_gen += 1;
            self.remember_song();
        }
    }

    /// Opens the show's song `id` (the song list).
    pub fn open_show_song(&mut self, id: &str) {
        let Some(o) = &self.show else { return };
        let Some(song) = o.show.song(id) else { return };
        let file = Show::song_path(&o.path, song);
        if o.open_song.as_deref() == Some(id) {
            return;
        }
        if self.is_web() {
            self.request_web_song(id);
            return;
        }
        if !file.is_file() {
            self.error(format!("Nummer niet gevonden: {}", file.display()));
            return;
        }
        self.open_path(file);
    }

    /// The songs of the open show in show order, with their status (reads every song file: call it when the
    /// list opens, not every frame). The open song comes from memory.
    pub fn show_entries(&self) -> Vec<ShowEntry> {
        let Some(o) = &self.show else { return Vec::new() };
        if let Some(w) = &self.web {
            return self.web_show_entries(o, &w.songs);
        }
        let root = self
            .cache_root
            .clone()
            .or_else(|| crate::analysis::cache_root().ok());
        (o.show.ordered().into_iter())
            .map(|s| {
                let path = Show::song_path(&o.path, s);
                let open = o.open_song.as_deref() == Some(s.id.as_str());
                let (title, artist, status) = match (open, self.session.as_ref()) {
                    (true, Some(sess)) => {
                        let mut st = SongStatus::of_project(&path, &self.state.project, root.as_deref());
                        st.stems |= self.has_stems();
                        (sess.title.clone(), self.state.project.artist.clone(), st)
                    }
                    _ => match project_io::load(&path) {
                        Ok(p) => (
                            (p.title.clone())
                                .filter(|t| !t.trim().is_empty())
                                .unwrap_or_else(|| clean_title(&title_for(&path))),
                            p.artist.clone().filter(|a| !a.trim().is_empty()),
                            SongStatus::of_project(&path, &p, root.as_deref()),
                        ),
                        Err(_) => (clean_title(&title_for(&path)), None, SongStatus::default()),
                    },
                };
                ShowEntry {
                    id: s.id.clone(),
                    number: s.number,
                    path,
                    title,
                    artist,
                    status,
                    open,
                }
            })
            .collect()
    }

    /// [`Controller::show_entries`] of the browser version: the loader's list (titles and artists as it gives
    /// them; the open song's from memory). Every song is there with its stems (a package); the grid and score
    /// status are not known without loading the song, so they stay at "unknown" (the list hides the dots).
    fn web_show_entries(&self, o: &OpenShow, songs: &[crate::web::WebShowSong]) -> Vec<ShowEntry> {
        (o.show.ordered().into_iter())
            .map(|s| {
                let open = o.open_song.as_deref() == Some(s.id.as_str());
                let listed = songs.iter().find(|x| x.key == s.id);
                let (title, artist) = match (open, self.session.as_ref(), listed) {
                    (true, Some(sess), _) => (sess.title.clone(), self.state.project.artist.clone()),
                    (_, _, Some(x)) => (x.title.clone(), x.artist.clone()),
                    _ => (s.id.clone(), None),
                };
                ShowEntry {
                    id: s.id.clone(),
                    number: s.number,
                    path: Show::song_path(&o.path, s),
                    title,
                    artist,
                    status: SongStatus {
                        found: true,
                        stems: true,
                        ..Default::default()
                    },
                    open,
                }
            })
            .collect()
    }

    /// Writes the open show; an error is a toast. When the file changed on disk since Maatwerk read or wrote it
    /// (edited by hand, another Maatwerk, a sync program), nothing is written: the show is read again (this
    /// edit is lost) and a toast says so. A file that is gone is written again.
    fn save_show(&mut self) -> bool {
        // The browser version's show is the loader's: only the last song is kept (in its store).
        if self.is_web() {
            self.web_remember();
            return true;
        }
        let Some(o) = self.show.as_mut() else { return false };
        if let Ok(now) = std::fs::read_to_string(&o.path)
            && now != o.on_disk
        {
            let name = o.show.title.clone();
            match show::read(&o.path) {
                Ok((loaded, on_disk)) => {
                    o.show = loaded;
                    o.on_disk = on_disk;
                    o.open_song = None;
                    self.show_gen += 1;
                    self.show.as_mut().expect("still open").open_song = self.find_open_song();
                    self.error(format!(
                        "Project {name} werd intussen buiten Maatwerk gewijzigd. Maatwerk las het opnieuw; \
                         doe je laatste wijziging nog eens."
                    ));
                }
                Err(e) => self.error(format!(
                    "Project niet bewaard: het bestand werd gewijzigd ({e:#})."
                )),
            }
            return false;
        }
        let text = o.show.to_json_string();
        match crate::analysis::cache::write_atomic(&o.path, text.as_bytes()) {
            Ok(()) => {
                o.on_disk = text;
                true
            }
            Err(e) => {
                self.error(format!("Project niet bewaard: {e:#}"));
                false
            }
        }
    }

    /// "Nieuw project…": a show titled `title` at `path` (`.maatwerkproject` added when missing) with the open
    /// song in it. Never overwrites a file. `false` when nothing was made.
    pub fn new_show(&mut self, path: PathBuf, title: &str) -> bool {
        let Some(title) = tidy(title).filter(|t| !crate::package::safe_name(t, "").is_empty()) else {
            self.error("Geef het project een naam (met letters of cijfers).");
            return false;
        };
        let mut path = path;
        let has_ext = (path.extension()).is_some_and(|e| e.eq_ignore_ascii_case(show::EXTENSION));
        if !has_ext {
            let mut name = path.file_name().unwrap_or_default().to_owned();
            name.push(format!(".{}", show::EXTENSION));
            path.set_file_name(name);
        }
        if path.exists() {
            self.error(format!(
                "{} bestaat al; open het met Openen… of kies een andere naam.",
                path.display()
            ));
            return false;
        }
        let new = Show::new(&title);
        if let Err(e) = show::save(&path, &new) {
            self.error(format!("Project niet gemaakt: {e:#}"));
            return false;
        }
        let on_disk = new.to_json_string();
        self.show = Some(OpenShow {
            path: show::canonical(&path),
            show: new,
            open_song: None,
            on_disk,
        });
        self.show_gen += 1;
        if self.session.as_ref().is_some_and(|s| s.autosave) {
            self.add_open_song_to_show();
        } else {
            let p = self.show.as_ref().map(|o| o.path.clone()).unwrap_or_default();
            self.remember_show_only(&p, &title);
        }
        self.info(format!("Project {title} gemaakt: {}", path.display()));
        true
    }

    /// Renames the open show (its `title`; the file keeps its name). Empty is refused.
    pub fn set_show_title(&mut self, title: &str) {
        let Some(title) = tidy(title) else {
            self.error("Een project heeft een naam nodig.");
            return;
        };
        let Some(o) = self.show.as_mut() else { return };
        if o.show.title == title {
            return;
        }
        o.show.title = title.clone();
        self.show_gen += 1;
        if self.save_show() {
            let path = self.show.as_ref().map(|o| o.path.clone()).unwrap_or_default();
            self.remember_show_only(&path, &title);
        }
    }

    /// Where "Nieuw project…" proposes to save: the parent of the open song's folder (songs usually sit in a
    /// folder each), else the home folder.
    pub fn new_show_folder(&self) -> Option<PathBuf> {
        let song = &self.session.as_ref().filter(|s| s.autosave)?.project_path;
        let dir = song.parent()?;
        Some(dir.parent().unwrap_or(dir).to_path_buf())
    }

    /// A song id for `project` in the open show: its own, unless it has none or another song of the show has it
    /// (a copied song file), then a new one.
    fn id_for(&self, project: &Project) -> String {
        let taken = |id: &str| self.show.as_ref().is_some_and(|o| o.show.song(id).is_some());
        match project.id.as_deref() {
            Some(id) if !id.is_empty() && !taken(id) => id.to_owned(),
            _ => show::new_id(),
        }
    }

    /// Adds the open song to the open show (its id written into the song file, which is created if needed).
    pub fn add_open_song_to_show(&mut self) {
        if self.show.is_none() || self.in_show() {
            return;
        }
        let Some(project_path) = (self.session.as_ref())
            .filter(|s| s.autosave)
            .map(|s| s.project_path.clone())
        else {
            self.error("Open eerst een echt nummer (niet de demo).");
            return;
        };
        let id = self.id_for(&self.state.project);
        if self.state.project.id.as_deref() != Some(id.as_str()) {
            self.state.project.id = Some(id.clone());
            self.after_change();
        }
        // The song file must exist (and carry the id) before the show points at it.
        self.flush_save();
        if self.save_error().is_some() || !project_path.exists() {
            return;
        }
        self.push_song(id.clone(), &project_path);
        if let Some(o) = self.show.as_mut() {
            o.open_song = Some(id.clone());
            o.show.last_song = Some(id);
        }
        self.save_show();
        self.remember_song();
    }

    /// Appends a song entry for `song_file` (path relative to the show file).
    fn push_song(&mut self, id: String, song_file: &Path) {
        let Some(o) = self.show.as_mut() else { return };
        let path = show::relative_path(&o.path, song_file);
        o.show.songs.push(ShowSong {
            id,
            number: None,
            path,
            extra: Default::default(),
        });
        self.show_gen += 1;
    }

    /// "Nummer toevoegen aan project…": `file` is an audio file, a song file or a folder with stems that was
    /// opened before. The song file gets an id (created for an audio file without one); the open song goes
    /// through [`Controller::add_open_song_to_show`].
    pub fn add_to_show(&mut self, file: PathBuf) {
        if self.show.is_none() {
            self.error("Maak of open eerst een project.");
            return;
        }
        if show::is_show_file(&file) {
            self.error("Dat is een project, geen nummer.");
            return;
        }
        let song_file = if project_io::is_project_file(&file) {
            file.clone()
        } else if file.is_dir() {
            project_io::project_path_for_folder(&file)
        } else {
            project_io::project_path_for_audio(&file)
        };
        let song_file = std::path::absolute(&song_file).unwrap_or(song_file);
        let open = self.session.as_ref().map(|s| show::canonical(&s.project_path));
        if open.as_ref() == Some(&show::canonical(&song_file)) {
            if self.in_show() {
                self.info("Dit nummer staat al in het project.");
            }
            self.add_open_song_to_show();
            return;
        }
        if let Some(o) = &self.show
            && o.show.find(&o.path, &song_file).is_some()
        {
            self.info("Dat nummer staat al in het project.");
            return;
        }
        let project = if song_file.exists() {
            match project_io::load(&song_file) {
                Ok(p) => Some(p),
                Err(e) => {
                    self.error(format!("{e:#}"));
                    return;
                }
            }
        } else if file.is_dir() {
            self.error("Open de map met sporen eerst één keer; voeg ze daarna toe.");
            return;
        } else if file.is_file() {
            None
        } else {
            self.error(format!("{} bestaat niet", file.display()));
            return;
        };
        let mut project = project
            .unwrap_or_else(|| Project::new(AudioSource::single(project_io::file_name(&file), None, None)));
        let id = self.id_for(&project);
        if project.id.as_deref() != Some(id.as_str()) || !song_file.exists() {
            project.id = Some(id.clone());
            if let Err(e) = project_io::save_atomic(&song_file, &project, false) {
                self.error(format!("{e:#}"));
                return;
            }
        }
        self.push_song(id, &song_file);
        self.save_show();
    }

    /// Takes song `id` out of the open show (its files stay).
    pub fn remove_from_show(&mut self, id: &str) {
        let Some(o) = self.show.as_mut() else { return };
        // The song after it in show order (else the one before): opened instead when the open song goes.
        let order: Vec<String> = o.show.ordered().iter().map(|s| s.id.clone()).collect();
        let at = order.iter().position(|s| s == id);
        let before = o.show.songs.len();
        o.show.songs.retain(|s| s.id != id);
        if o.show.songs.len() == before {
            return;
        }
        if o.show.last_song.as_deref() == Some(id) {
            o.show.last_song = None;
        }
        let was_open = o.open_song.as_deref() == Some(id);
        if was_open {
            o.open_song = None;
        }
        self.show_gen += 1;
        self.save_show();
        if was_open && let Some(at) = at {
            let next = (order.iter().skip(at + 1).chain(order[..at].iter().rev()))
                .find(|s| {
                    self.show
                        .as_ref()
                        .and_then(|o| o.show.song(s).map(|x| Show::song_path(&o.path, x).is_file()))
                        == Some(true)
                })
                .cloned();
            if let Some(next) = next {
                self.open_show_song(&next);
                return;
            }
        }
        self.close_show_without_its_song();
    }

    /// Sets the show number of song `id`: 1–99, or none.
    pub fn set_show_number(&mut self, id: &str, number: Option<u32>) -> Result<(), String> {
        if number.is_some_and(|n| !(1..=99).contains(&n)) {
            return Err("Een shownummer is 1 tot 99 (of leeg).".to_owned());
        }
        let Some(song) = (self.show.as_mut()).and_then(|o| o.show.songs.iter_mut().find(|s| s.id == id))
        else {
            return Ok(());
        };
        if song.number != number {
            song.number = number;
            self.show_gen += 1;
            self.save_show();
        }
        Ok(())
    }

    /// "Naam en artiest…" of the open song: not an undo step, autosaved. Empty artist = none.
    pub fn set_song_artist(&mut self, artist: &str) {
        if self.session.is_none() {
            return;
        }
        let artist = tidy(artist);
        if self.state.project.artist != artist {
            self.state.project.artist = artist;
            self.show_gen += 1;
            self.after_change();
        }
    }

    /// Title and artist of the show's song `id` (the "Project…" window): the open song through the autosave,
    /// another song's file directly.
    pub fn set_show_song_name(&mut self, id: &str, title: &str, artist: &str) {
        let Some(o) = &self.show else { return };
        if o.open_song.as_deref() == Some(id) {
            self.set_song_title(title);
            self.set_song_artist(artist);
            self.show_gen += 1;
            return;
        }
        let Some(file) = o.show.song(id).map(|s| Show::song_path(&o.path, s)) else {
            return;
        };
        let mut project = match project_io::load(&file) {
            Ok(p) => p,
            Err(e) => {
                self.error(format!("{e:#}"));
                return;
            }
        };
        let title = tidy(title).filter(|t| *t != clean_title(&title_for(&file)));
        let artist = tidy(artist);
        if project.title != title || project.artist != artist {
            project.title = title;
            project.artist = artist;
            if let Err(e) = project_io::save_atomic(&file, &project, false) {
                self.error(format!("{e:#}"));
            }
            self.show_gen += 1;
        }
    }

    /// Changes of the open show or its songs' names (the UI's song list reads [`Controller::show_entries`]
    /// again when this moved).
    pub fn show_generation(&self) -> u64 {
        self.show_gen
    }
}
