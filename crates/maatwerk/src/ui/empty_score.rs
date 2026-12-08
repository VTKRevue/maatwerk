//! MS2 "Lege partituur maken…" (SPEC "Nieuw in 0.6" step 3, DESIGN §9): the menu asks for the `.mscz` (next to
//! the song by default), writes an empty band score as MusicXML ([`crate::score::musicxml`]) next to it under the
//! same name (it stays), MuseScore turns it into the `.mscz` on a worker thread (the MS1 command,
//! [`crate::midi::export::convert`]), and the result is linked as the song's score (T5) with the identity score
//! map: bar 63 in Maatwerk is bar 63 in MuseScore. Without MuseScore the MusicXML is linked. A linked score is
//! only replaced after asking; an existing file is never overwritten.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{Frame, Id, Margin};
use mw_core::command::ScoreMapCmd;

use super::app::{DialogKind, MaatwerkApp};
use super::controller::Controller;
use super::theme;
use crate::midi::export;
use crate::score::{self, musicxml};

/// The ☰ menu row.
pub const MENU_ROW: &str = "Lege partituur maken…";

/// State of "Lege partituur maken…".
#[derive(Default)]
pub struct EmptyScoreView {
    /// "Er is al een partituur gekoppeld": waiting for an answer.
    pub confirm: bool,
    /// The MuseScore conversion running.
    job: Option<Job>,
}

impl std::fmt::Debug for EmptyScoreView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmptyScoreView")
            .field("confirm", &self.confirm)
            .field("busy", &self.job.is_some())
            .finish()
    }
}

/// A conversion to `.mscz` on its way.
struct Job {
    /// The written MusicXML.
    musicxml: PathBuf,
    /// The song it was made for (another song open by then: not linked).
    song: u64,
    /// The grid and sections it was written from (they may change while MuseScore works).
    grid: mw_core::grid::Grid,
    sections: Vec<mw_core::Section>,
    /// The `.mscz` it converts to, or why not (Dutch: what was tried).
    rx: Receiver<Result<PathBuf, Vec<String>>>,
}

impl Controller {
    /// The line-up of the empty score (MS2): the open show's instruments (`Show::instruments`: its own list, else
    /// the band's default), the default without a show.
    pub fn lineup(&self) -> Vec<String> {
        match &self.show {
            Some(o) => o.show.instruments(),
            None => crate::show::BAND_INSTRUMENTS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
        }
    }
}

/// `path` with extension `.mscz` (the chosen name: `.musicxml` or `.xml` becomes `.mscz`, another extension is
/// part of the name).
fn with_mscz_ext(path: PathBuf) -> PathBuf {
    match path.extension().map(|e| e.to_string_lossy().to_lowercase()) {
        Some(e) if e == "mscz" => path,
        Some(e) if e == "musicxml" || e == "xml" => path.with_extension("mscz"),
        _ => {
            let mut s = path.into_os_string();
            s.push(".mscz");
            PathBuf::from(s)
        }
    }
}

/// `<stem>.mscz`, or `<stem> (2).mscz`, `<stem> (3).mscz`, … when it or its `.musicxml` exists: an existing score
/// is never overwritten.
pub fn free_name(mscz: &Path) -> PathBuf {
    let dir = mscz.parent().unwrap_or(Path::new(""));
    let stem = mscz
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut k = 1;
    loop {
        let name = if k == 1 {
            stem.clone()
        } else {
            format!("{stem} ({k})")
        };
        let p = dir.join(format!("{name}.mscz"));
        if !p.exists() && !p.with_extension("musicxml").exists() {
            return p;
        }
        k += 1;
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl MaatwerkApp {
    /// ☰ → "Lege partituur maken…": asks first when a score is linked, then where to save.
    pub fn start_empty_score(&mut self) {
        if self.ctrl.state.grid().is_none() {
            self.ctrl
                .error("Nog geen rooster: zonder maten valt er geen partituur te maken.");
            return;
        }
        if self.empty_score.job.is_some() {
            self.ctrl
                .info("MuseScore is nog bezig met de vorige lege partituur.");
            return;
        }
        if self.ctrl.state.project.score.is_some() {
            self.empty_score.confirm = true;
        } else {
            self.pick(DialogKind::EmptyScore);
        }
    }

    /// The save dialog's start: the song's folder and `<title>.mscz`.
    pub fn empty_score_default(&self) -> (Option<PathBuf>, String) {
        let s = self.ctrl.session.as_ref();
        let dir = s
            .and_then(|s| s.project_path.parent().map(Path::to_path_buf))
            .filter(|d| d.is_dir());
        let title = s.map(|s| s.title.trim().to_owned()).unwrap_or_default();
        let title: String = title
            .chars()
            .map(|c| {
                if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '-'
                } else {
                    c
                }
            })
            .collect();
        let title = if title.is_empty() {
            "Partituur".to_owned()
        } else {
            title
        };
        (dir, format!("{title}.mscz"))
    }

    /// Writes the empty score as `.musicxml` next to the chosen `.mscz` `path` and starts MuseScore's conversion.
    pub fn make_empty_score(&mut self, path: PathBuf) {
        let Some(grid) = self.ctrl.state.grid().cloned() else {
            self.ctrl
                .error("Nog geen rooster: zonder maten valt er geen partituur te maken.");
            return;
        };
        let sections = self.ctrl.state.project.sections.clone();
        let mscz = free_name(&with_mscz_ext(path));
        let path = mscz.with_extension("musicxml");
        let title = self
            .ctrl
            .session
            .as_ref()
            .map(|s| s.title.clone())
            .unwrap_or_default();
        let artist = self.ctrl.state.project.artist.clone();
        let lineup = self.ctrl.lineup();
        let xml = musicxml::empty_score(
            &grid,
            &sections,
            &musicxml::ScoreInfo {
                title: &title,
                artist: artist.as_deref(),
                instruments: &lineup,
            },
        );
        if let Err(e) = crate::analysis::cache::write_atomic(&path, xml.as_bytes()) {
            self.ctrl
                .error(format!("Lege partituur niet bewaard ({}): {e:#}", path.display()));
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cmd = self.ctrl.midi.config.musescore.clone();
        let waker = self.ctrl.waker.clone();
        let src = path.clone();
        let made = file_name(&mscz);
        let spawned = std::thread::Builder::new()
            .name("maatwerk-lege-partituur".into())
            .spawn(move || {
                let r = export::convert(&src, &mscz, cmd.as_deref(), export::TIMEOUT).map(|()| {
                    // Its own name inside, the drum kit onto a percussion staff (what MusicXML cannot say).
                    if let Err(e) = musicxml::finish_mscz(&mscz) {
                        tracing::warn!("lege partituur: {} niet afgewerkt: {e:#}", mscz.display());
                    }
                    mscz
                });
                let _ = tx.send(r);
                if let Some(w) = waker {
                    w();
                }
            });
        let job = Job {
            musicxml: path,
            song: self.ctrl.song_generation(),
            grid,
            sections,
            rx,
        };
        match spawned {
            Ok(_) => {
                self.ctrl.info(format!("MuseScore maakt {made}…"));
                self.empty_score.job = Some(job);
            }
            Err(e) => self.empty_score_done(&job, Err(vec![format!("{e}")])),
        }
    }

    /// The conversion finished: link the `.mscz`, else the MusicXML (with the grid it was written from).
    fn empty_score_done(&mut self, job: &Job, r: Result<PathBuf, Vec<String>>) {
        let musicxml = job.musicxml.as_path();
        if job.song != self.ctrl.song_generation() || !self.ctrl.has_session() {
            let made = r.as_ref().map_or_else(|_| musicxml.to_path_buf(), Clone::clone);
            self.ctrl.info(format!(
                "Lege partituur gemaakt: {} (niet gekoppeld: intussen is een ander nummer open).",
                made.display()
            ));
            return;
        }
        let grid = &job.grid;
        let project_path = self.ctrl.session.as_ref().expect("checked").project_path.clone();
        let expected = score::structure_hash(&musicxml::expected_played(grid, &job.sections));
        let map = musicxml::identity_map(grid);
        match r {
            Ok(mscz) => {
                // The link holds the structure MuseScore wrote (as "Partituur koppelen…" does).
                let (hash, same) = match score::load(&mscz) {
                    Ok(l) => {
                        let same = l.hash == expected;
                        (l.hash, same)
                    }
                    Err(e) => {
                        tracing::warn!("lege partituur: {} niet te lezen: {e}", mscz.display());
                        (expected, false)
                    }
                };
                let link = score::link(&project_path, &mscz, &hash);
                if self.ctrl.execute_or_toast(ScoreMapCmd::Link {
                    score: Some(link),
                    map,
                }) {
                    if same {
                        self.ctrl.info(format!(
                            "Lege partituur gemaakt en gekoppeld: {} ({} maten).",
                            file_name(&mscz),
                            grid.bar_count()
                        ));
                    } else {
                        self.ctrl.error(format!(
                            "Lege partituur gemaakt en gekoppeld: {}, maar MuseScore las de maten anders \
                             dan Maatwerk ze schreef. Kijk de koppeling na (Partituur… in het menu linksboven).",
                            file_name(&mscz)
                        ));
                    }
                }
            }
            Err(tried) => {
                let link = score::link(&project_path, musicxml, &expected);
                if self.ctrl.execute_or_toast(ScoreMapCmd::Link {
                    score: Some(link),
                    map,
                }) {
                    self.ctrl.error(format!(
                        "MuseScore kon er geen .mscz van maken (geprobeerd: {}). {} is gekoppeld: open het in \
                         MuseScore en bewaar het als .mscz, of zet het juiste commando bij Instellingen \
                         (MuseScore-commando).",
                        tried.join(", "),
                        file_name(musicxml)
                    ));
                }
            }
        }
    }

    /// The conversion is running.
    pub fn empty_score_busy(&self) -> bool {
        self.empty_score.job.is_some()
    }
}

/// Once per frame: a finished conversion is linked.
pub fn tick(app: &mut MaatwerkApp) {
    let Some(job) = &app.empty_score.job else {
        return;
    };
    let r = match job.rx.try_recv() {
        Ok(r) => r,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(vec!["de conversie stopte onverwacht".to_owned()]),
    };
    let job = app.empty_score.job.take().expect("checked");
    app.empty_score_done(&job, r);
}

/// "Er is al een partituur gekoppeld": replace the link or not.
pub fn window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.empty_score.confirm {
        return;
    }
    let linked = app
        .ctrl
        .state
        .project
        .score
        .as_ref()
        .map(|l| l.path.clone())
        .unwrap_or_default();
    let (mut make, mut cancel) = (false, false);
    let mut open = true;
    egui::Window::new("Lege partituur maken")
        .id(Id::unique("lege-partituur"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, -60.0])
        .frame(
            Frame::window(&ctx.global_style())
                .fill(theme::BAR_BG)
                .inner_margin(Margin::same(18)),
        )
        .show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(format!(
                "Dit nummer is al gekoppeld aan {linked}. De lege partituur komt in de plaats; het bestand zelf \
                 blijft staan."
            ));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                make = ui.button("Toch maken").clicked();
                cancel = ui.button("Annuleren").clicked();
            });
        });
    if make {
        app.empty_score.confirm = false;
        app.pick(DialogKind::EmptyScore);
    } else if cancel || !open {
        app.empty_score.confirm = false;
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use egui_kittest::kittest::NodeT;
    use egui_kittest::kittest::Queryable;
    #[cfg(unix)]
    use mw_core::RecBar;
    use mw_core::project::ScoreLink;

    use super::*;
    use crate::ui::controller::ToastKind;
    use crate::ui::demo;
    #[cfg(unix)]
    use crate::ui::test_support::script;
    use crate::ui::test_support::{T, setup_with, temp_dir};

    #[cfg(unix)]
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/score")
            .join(name)
    }

    /// The demo song with the synthetic grid of the MusicXML tests, saved in `dir`, with `musescore` as the
    /// MuseScore command.
    fn song(dir: &Path, musescore: &Path) -> T {
        let project_path = dir.join("Synthetisch.maatwerk.json");
        let musescore = musescore.display().to_string();
        let mut t = setup_with(1600.0, 1000.0, move |app| {
            let mut s = demo::session();
            let (g, sections) = crate::score::musicxml::tests::synthetic();
            s.project_path = project_path;
            s.project.grid = Some(g);
            s.project.sections = sections;
            s.project.artist = Some("Maatwerk".into());
            app.ctrl.install(s, true, Some("Synthetisch".into()));
            app.ctrl.midi.config.musescore = Some(vec![musescore]);
        });
        t.frames(2);
        t
    }

    fn wait(t: &mut T) {
        for _ in 0..500 {
            t.frames(1);
            if !t.app().empty_score_busy() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the conversion did not finish");
    }

    fn last_toast(t: &T) -> (ToastKind, String) {
        let x = t.app().ctrl.toasts.last().expect("a toast");
        (x.kind, x.text.clone())
    }

    /// MuseScore (here: a stand-in that copies MuseScore 4.7's own conversion of this MusicXML) makes the `.mscz`
    /// that was asked for, the MusicXML stays next to it under the same name; it is linked with the identity map,
    /// and an existing `.mscz` is never overwritten.
    #[cfg(unix)]
    #[test]
    fn makes_converts_and_links() {
        let dir = temp_dir("lege-partituur");
        let fake = dir.path().join("fake-mscore");
        script(
            &fake,
            &format!("cp '{}' \"$2\"", fixture("leeg-synthetisch.mscz").display()),
        );
        let mut t = song(dir.path(), &fake);
        // The menu offers it (a grid is there).
        t.press(crate::ui::menu::MENU);
        assert!(!t.h.get_by_label(MENU_ROW).accesskit_node().is_disabled());
        t.key(egui::Key::Escape, egui::Modifiers::NONE);
        assert_eq!(
            t.app().empty_score_default(),
            (Some(dir.path().to_path_buf()), "Synthetisch.mscz".to_owned())
        );
        // An existing score of the same name stays untouched.
        std::fs::write(dir.path().join("Synthetisch.mscz"), b"eigen partituur").unwrap();
        t.app_mut().make_empty_score(dir.path().join("Synthetisch"));
        wait(&mut t);
        let xml = std::fs::read_to_string(dir.path().join("Synthetisch (2).musicxml")).unwrap();
        assert!(xml.contains("<work-title>Synthetisch</work-title>"));
        assert!(xml.contains("<part-name>Drum Kit</part-name>"));
        assert_eq!(
            std::fs::read(dir.path().join("Synthetisch.mscz")).unwrap(),
            b"eigen partituur"
        );
        // The drum kit is on a percussion staff in the linked score, whose score inside has its name.
        let made = dir.path().join("Synthetisch (2).mscz");
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&made).unwrap()).unwrap();
        let mut mscx = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("Synthetisch (2).mscx").unwrap(), &mut mscx).unwrap();
        assert_eq!(mscx.matches("<StaffType group=\"percussion\">").count(), 1);
        let mut container = String::new();
        std::io::Read::read_to_string(
            &mut zip.by_name("META-INF/container.xml").unwrap(),
            &mut container,
        )
        .unwrap();
        assert!(
            container.contains("full-path=\"Synthetisch (2).mscx\""),
            "{container}"
        );
        assert!(!container.contains("leeg-synthetisch"), "{container}");
        drop(zip);
        assert_eq!(crate::score::load(&made).unwrap().played.len(), 16);
        let p = t.app().ctrl.state.project.clone();
        assert_eq!(p.score.as_ref().unwrap().path, "Synthetisch (2).mscz");
        let grid = p.grid.clone().unwrap();
        assert_eq!(p.score_map, crate::score::musicxml::identity_map(&grid));
        // The structure MuseScore wrote is the one Maatwerk meant: no question about the link.
        let (kind, text) = last_toast(&t);
        assert_eq!(kind, ToastKind::Info, "{text}");
        assert!(
            text.contains("gekoppeld: Synthetisch (2).mscz (16 maten)"),
            "{text}"
        );
        t.frames(2);
        assert!(t.app().score.ask.is_none());
        // Bar 15 in Maatwerk is bar 15 of the score.
        assert_eq!(p.score_map.rec_to_score(RecBar(15)), Some((15, 1)));
        // One undo step.
        t.app_mut().ctrl.undo();
        assert!(t.app().ctrl.state.project.score.is_none());
    }

    /// The grid of the moment it was asked is linked, even when it changes while MuseScore works (review 4a M9).
    #[cfg(unix)]
    #[test]
    fn links_the_grid_it_was_made_from() {
        let dir = temp_dir("lege-partituur-rooster");
        let fake = dir.path().join("fake-mscore");
        script(
            &fake,
            &format!(
                "sleep 0.3; cp '{}' \"$2\"",
                fixture("leeg-synthetisch.mscz").display()
            ),
        );
        let mut t = song(dir.path(), &fake);
        let grid = t.app().ctrl.state.grid().cloned().unwrap();
        t.app_mut().make_empty_score(dir.path().join("Synthetisch.mscz"));
        // Meanwhile the first bars are renumbered.
        let mut moved = grid.clone();
        moved.first_number = 10;
        t.app_mut()
            .ctrl
            .execute_or_toast(mw_core::command::GridCmd::ReplaceGrid { grid: Some(moved) });
        wait(&mut t);
        let p = t.app().ctrl.state.project.clone();
        assert_eq!(p.score.as_ref().unwrap().path, "Synthetisch.mscz");
        assert_eq!(p.score_map, crate::score::musicxml::identity_map(&grid));
        assert_eq!(last_toast(&t).0, ToastKind::Info, "{:?}", last_toast(&t));
    }

    /// Without a working MuseScore the MusicXML is linked, with a toast that says what to do.
    #[test]
    fn without_musescore_the_musicxml_is_linked() {
        let dir = temp_dir("lege-partituur-zonder");
        let mut t = song(dir.path(), Path::new("geen-musescore-hier"));
        t.app_mut().make_empty_score(dir.path().join("Synthetisch.mscz"));
        wait(&mut t);
        let link = t.app().ctrl.state.project.score.clone().unwrap();
        assert_eq!(link.path, "Synthetisch.musicxml");
        let (kind, text) = last_toast(&t);
        assert_eq!(kind, ToastKind::Error);
        assert!(
            text.contains("geen-musescore-hier (niet gevonden)")
                && text.contains("Synthetisch.musicxml is gekoppeld"),
            "{text}"
        );
    }

    /// A linked score is only replaced after asking.
    #[test]
    fn asks_before_replacing_a_linked_score() {
        let dir = temp_dir("lege-partituur-vraag");
        let mut t = song(dir.path(), Path::new("false"));
        let link = ScoreLink {
            path: "eigen.mscz".into(),
            ..Default::default()
        };
        let map = t.app().ctrl.state.project.score_map.clone();
        assert!(t.app_mut().ctrl.execute_or_toast(ScoreMapCmd::Link {
            score: Some(link.clone()),
            map,
        }));
        t.app_mut().start_empty_score();
        t.frames(2);
        t.h.get_by_label_contains("al gekoppeld aan eigen.mscz");
        t.press("Annuleren");
        assert!(!t.app().empty_score.confirm);
        assert_eq!(t.app().ctrl.state.project.score.as_ref(), Some(&link));
        assert!(t.h.query_by_label_contains("al gekoppeld aan").is_none());
    }

    #[test]
    fn file_names() {
        assert_eq!(with_mscz_ext("a/b".into()), PathBuf::from("a/b.mscz"));
        assert_eq!(with_mscz_ext("a/b.MSCZ".into()), PathBuf::from("a/b.MSCZ"));
        assert_eq!(with_mscz_ext("a/b.musicxml".into()), PathBuf::from("a/b.mscz"));
        assert_eq!(
            with_mscz_ext("a/Song 1.0".into()),
            PathBuf::from("a/Song 1.0.mscz")
        );
        // A free name: neither the score nor its MusicXML exists.
        let dir = temp_dir("lege-partituur-naam");
        let want = dir.path().join("Lied.mscz");
        assert_eq!(free_name(&want), want);
        std::fs::write(dir.path().join("Lied.musicxml"), b"x").unwrap();
        std::fs::write(dir.path().join("Lied (2).mscz"), b"x").unwrap();
        assert_eq!(free_name(&want), dir.path().join("Lied (3).mscz"));
    }
}
