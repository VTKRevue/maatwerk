//! Support in the window (phase 4a step 4): "Probleem melden…" (☰), the update card ("Nieuwe versie … beschikbaar")
//! and the manual's link. The logic (repo, issue link, curl, versions) is in [`crate::support`].

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{Align2, Frame, Id, Margin, RichText, Stroke};

use super::app::MaatwerkApp;
use super::theme;
use crate::support::{self, Release};

/// The ☰ row (it replaced "Diagnoserapport bewaren…": the menu is full).
pub const MENU_ROW: &str = "Probleem melden…";
/// The window's buttons.
pub const SHOW_REPORT: &str = "Toon rapport";
pub const OPEN_ISSUE: &str = "Issue openen op GitHub";
/// The update card's buttons.
pub const DOWNLOAD: &str = "Downloaden";
pub const LATER: &str = "Later";
/// The manual's link (the `?` overlay, the start screen).
pub const MANUAL: &str = "Handleiding";
/// The setting's checkbox.
pub const SETTING: &str = "Op nieuwe versies controleren (één keer per dag, via GitHub)";

/// What "Probleem melden…" saved: the report's path, or why it failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub saved: Result<PathBuf, String>,
}

/// Support state of the window.
#[derive(Debug)]
pub struct SupportView {
    /// The GitHub repo (`MAATWERK_REPO` of the build; tests set it). `None`: no GitHub button, no update check, no
    /// manual link.
    pub repo: Option<String>,
    /// The "Probleem melden" window is open.
    pub problem: Option<Problem>,
    /// Where the report goes; `None` = `Documenten/Maatwerk` (tests set a temp folder).
    pub report_dir: Option<PathBuf>,
    /// The curl program (tests: a stand-in script).
    pub curl: PathBuf,
    /// The update check was considered (once per run, at the first frame).
    started: bool,
    /// The running check's answer.
    check: Option<Receiver<Option<Release>>>,
    /// The newer version the card offers.
    pub offer: Option<Release>,
    /// Tests: the URLs and files that would have been opened (nothing is started).
    #[cfg(test)]
    pub opened: Vec<String>,
}

impl Default for SupportView {
    fn default() -> Self {
        SupportView {
            repo: support::build_repo(),
            problem: None,
            report_dir: None,
            curl: PathBuf::from("curl"),
            started: false,
            check: None,
            offer: None,
            #[cfg(test)]
            opened: Vec::new(),
        }
    }
}

#[cfg(all(test, unix))]
impl SupportView {
    /// The update check is running.
    pub fn checking(&self) -> bool {
        self.check.is_some()
    }
}

/// Opens `url` in the browser (tests only record it).
pub fn open_url(app: &mut MaatwerkApp, url: &str) {
    #[cfg(test)]
    {
        app.support.opened.push(url.to_owned());
    }
    #[cfg(not(test))]
    if let Err(e) = support::open_url(url) {
        app.ctrl.error(format!("Kan de browser niet openen: {e}"));
    }
}

/// The manual's address, when the build knows its repo.
pub fn manual_url(app: &MaatwerkApp) -> Option<String> {
    app.support.repo.as_deref().map(support::manual_url)
}

// ------------------------------------------------------------------------------------------ Probleem melden

/// "Probleem melden…": saves the diagnostics report (no dialog) and opens the window that says where.
pub fn open_problem(app: &mut MaatwerkApp) {
    let dir = (app.support.report_dir.clone()).unwrap_or_else(support::report_dir);
    let path = dir.join(crate::diag::report_file_name(crate::diag::unix_now()));
    let text = super::diagnose::report_text(app);
    let saved = std::fs::create_dir_all(&dir)
        .map_err(anyhow::Error::from)
        .and_then(|()| crate::analysis::cache::write_atomic(&path, text.as_bytes()))
        .map(|()| path.clone())
        .map_err(|e| format!("{}: {e:#}", path.display()));
    match &saved {
        Ok(p) => tracing::info!("diagnoserapport bewaard: {}", p.display()),
        Err(e) => tracing::warn!("diagnoserapport niet bewaard: {e}"),
    }
    app.support.problem = Some(Problem { saved });
}

/// The "Probleem melden" window (modal; Esc or "Sluiten" closes it).
pub fn problem_window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let Some(problem) = app.support.problem.clone() else {
        return;
    };
    let repo = app.support.repo.clone();
    let (mut reveal, mut issue, mut close) = (false, false, false);
    egui::Modal::new(Id::unique("probleem-melden"))
        .frame(
            Frame::popup(&ctx.global_style())
                .fill(theme::BAR_BG)
                .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
                .inner_margin(Margin::same(18)),
        )
        .show(ctx, |ui| {
            ui.set_width(500.0);
            ui.label(RichText::new("Probleem melden").strong().size(16.0));
            ui.add_space(6.0);
            ui.label(if repo.is_some() {
                "Stuur dit rapport door, of open een issue op GitHub."
            } else {
                "Stuur dit rapport door."
            });
            ui.add_space(8.0);
            match &problem.saved {
                Ok(path) => {
                    ui.label("Het diagnoserapport is bewaard in:");
                    ui.add(
                        egui::Label::new(
                            RichText::new(path.display().to_string())
                                .color(theme::TEXT2)
                                .monospace(),
                        )
                        .wrap(),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(crate::diag::report::PATHS_NOTE)
                            .size(12.0)
                            .color(theme::TEXT_DIM),
                    );
                    if repo.is_some() {
                        ui.label(
                            RichText::new(
                                "Op GitHub: beschrijf wat je deed en wat er gebeurde, en sleep het rapport in het \
                                 venster.",
                            )
                            .size(12.0)
                            .color(theme::TEXT_DIM),
                        );
                    }
                }
                Err(e) => {
                    ui.label(RichText::new(format!("Het rapport kon niet bewaard worden ({e}).")).color(theme::ERROR));
                }
            }
            ui.add_space(12.0);
            let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.horizontal(|ui| {
                if problem.saved.is_ok() {
                    reveal = ui.button(SHOW_REPORT).on_hover_text("De map met het rapport tonen").clicked();
                    if repo.is_some() {
                        issue = ui
                            .button(OPEN_ISSUE)
                            .on_hover_text("De browser opent een ingevuld formulier")
                            .clicked();
                    }
                }
                close = ui.button("Sluiten").clicked() || esc;
            });
        });
    let path = problem.saved.ok();
    if reveal && let Some(p) = &path {
        #[cfg(test)]
        app.support.opened.push(p.display().to_string());
        #[cfg(not(test))]
        if let Err(e) = support::reveal(p) {
            app.ctrl.error(format!("Kan de map niet tonen: {e}"));
        }
    }
    if issue && let (Some(repo), Some(p)) = (&repo, &path) {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        open_url(app, &support::issue_url(repo, &name));
    }
    if close {
        app.support.problem = None;
    }
}

// ------------------------------------------------------------------------------------------ update check

/// At the first frame: offers the newer version an earlier check found, and checks again when a day has passed
/// (only with a repo, the setting on and a state folder: never the demo or the tests unless they ask). The check
/// runs curl on its own thread; the answer arrives in [`poll_update`].
pub fn start_update_check(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if std::mem::replace(&mut app.support.started, true) {
        return;
    }
    let (Some(repo), Some(dir)) = (app.support.repo.clone(), app.ctrl.state_dir.clone()) else {
        return;
    };
    if !app.ctrl.settings.update_check {
        return;
    }
    let mut s = crate::sessie::Sessie::load(&dir);
    app.support.offer = s.update.offer();
    let now = crate::diag::unix_now();
    if !s.update.due(now) {
        return;
    }
    // The time is written first: a check that fails is not repeated before tomorrow either.
    s.update.checked = Some(crate::sessie::rfc3339_utc(now));
    if let Err(e) = s.save(&dir) {
        tracing::warn!("sessie.json niet bewaard: {e:#}");
    }
    let (tx, rx) = mpsc::channel();
    let curl = app.support.curl.clone();
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("maatwerk-update".into())
        .spawn(move || {
            let found = match support::fetch_latest(&curl, &repo) {
                Ok(r) => {
                    tracing::info!("nieuwste versie op GitHub: {} ({})", r.version, r.url);
                    Some(r)
                }
                Err(e) => {
                    tracing::info!("geen updatecontrole: {e:#}");
                    None
                }
            };
            let _ = tx.send(found);
            ctx.request_repaint();
        });
    match spawned {
        Ok(_) => app.support.check = Some(rx),
        Err(e) => tracing::warn!("updatecontrole niet gestart: {e}"),
    }
}

/// The check's answer: remembered in `sessie.json`; a newer version (not hidden by "Later") goes on the card.
pub fn poll_update(app: &mut MaatwerkApp) {
    let Some(rx) = &app.support.check else {
        return;
    };
    let found = match rx.try_recv() {
        Ok(found) => found,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => None,
    };
    app.support.check = None;
    let (Some(r), Some(dir)) = (found, app.ctrl.state_dir.clone()) else {
        return;
    };
    let mut s = crate::sessie::Sessie::load(&dir);
    s.update.latest = Some(r.version);
    s.update.url = Some(r.url);
    if let Err(e) = s.save(&dir) {
        tracing::warn!("sessie.json niet bewaard: {e:#}");
    }
    app.support.offer = s.update.offer();
}

/// The card at the top right (above the toasts): "Nieuwe versie X beschikbaar" with "Downloaden" and "Later".
/// Returns the y below it (where the toasts start).
pub fn update_card(app: &mut MaatwerkApp, ctx: &egui::Context, top_right: egui::Pos2) -> f32 {
    let Some(offer) = app.support.offer.clone() else {
        return top_right.y;
    };
    let (mut download, mut later) = (false, false);
    let area = egui::Area::new(Id::unique("nieuwe-versie"))
        .order(egui::Order::Tooltip)
        .pivot(Align2::RIGHT_TOP)
        .fixed_pos(top_right)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::SURFACE2)
                .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
                .corner_radius(8)
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Nieuwe versie {} beschikbaar", offer.version))
                                .color(theme::TEXT),
                        );
                        ui.add_space(8.0);
                        download = ui
                            .button(DOWNLOAD)
                            .on_hover_text("De downloadpagina op GitHub openen")
                            .clicked();
                        later = ui
                            .button(LATER)
                            .on_hover_text("Niet meer tonen tot er een nog nieuwere versie is")
                            .clicked();
                    });
                });
            ui.add_space(4.0);
        });
    if download {
        open_url(app, &offer.url);
        app.support.offer = None;
    } else if later {
        app.support.offer = None;
        if let Some(dir) = app.ctrl.state_dir.clone() {
            let mut s = crate::sessie::Sessie::load(&dir);
            s.update.later = Some(offer.version);
            if let Err(e) = s.save(&dir) {
                tracing::warn!("sessie.json niet bewaard: {e:#}");
            }
        }
    }
    area.response.rect.bottom()
}
