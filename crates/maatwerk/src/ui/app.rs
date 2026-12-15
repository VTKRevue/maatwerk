//! The main window (DESIGN §7.1, layout 1 "Mengtafel onderaan"): frame layout, keyboard, overlays.
//!
//! [`MaatwerkApp::ui`] draws one frame into a `Ui`; `mod.rs` wraps it in an `eframe::App`, the tests drive it
//! with `egui_kittest`. All state that matters lives in the [`Controller`]; this struct only holds widget
//! state (field texts, the drag in progress, the timeline view).

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use web_time::Instant;

use egui::{Align2, Event, Frame, Id, Margin, RichText, Stroke, TextEdit, Ui};
use mw_core::Action;
use mw_core::action::Keymap;
use mw_core::anchors::section_name_suggestions;
use mw_core::command::SectionCmd;
use mw_core::time::SourceTime;

use super::controller::{Controller, ToastKind, UiEffect};
use super::demo::{self, Scene};
use super::timeline::{Geom, TimelineView};
use super::{console, eq, grid_edit, input, keys, menu, piano, score, settings, theme, timeline, topbar};

/// Section name entry (after `M`, or "Hernoemen" in the context menu).
#[derive(Debug, Clone, PartialEq)]
pub struct Naming {
    /// Section start.
    pub at: SourceTime,
    /// `Some(index)` = rename an existing section.
    pub rename: Option<usize>,
    /// Text typed so far.
    pub text: String,
    focus: bool,
}

/// Which file dialog is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    /// "Openen…"
    Open,
    /// "map met sporen…" on the row of "Openen…" (S3)
    StemsFolder,
    /// "Analysemap koppelen…"
    AnalysisDir,
    /// "Partituur koppelen…" (T5)
    Score,
    /// "MIDI meespelen…" → "MIDI-bestand kiezen…" (MS1)
    Midi,
    /// "Nieuw project…": where the show file goes (a save dialog).
    NewShow,
    /// "Nummer toevoegen aan project…"
    AddToShow,
    /// "Lege partituur maken…" (MS2): a save dialog for the MusicXML.
    EmptyScore,
    /// "Pakket maken…" → "Bewaren als…": where the package goes (a save dialog).
    Package,
    /// "Pakket openen" → "Andere map…": where the package is unpacked (a folder).
    UnpackFolder,
}

/// What a file dialog gave back: the chosen paths (several only for "Nummer toevoegen…"), `None` = cancelled.
type Picked = Option<Vec<PathBuf>>;

/// Widget state of the main window.
pub struct MaatwerkApp {
    /// The controller (all real state).
    pub ctrl: Controller,
    /// Keymap: the defaults with the overrides of `keymap.toml` (B2).
    pub keymap: Keymap,
    /// Edit mode of the `?` overlay (B2).
    pub key_edit: keys::KeyEdit,
    /// The piano drawer (K1).
    pub piano: piano::PianoView,
    /// The LOOPS lane's saved pills (L3).
    pub loop_strip: super::loop_strip::LoopStrip,
    /// The grid edit bar and the ruler menu (T4).
    pub grid_edit: grid_edit::GridEditView,
    /// Config folder for `settings.toml` and `keymap.toml`; `None` = never write (tests, unless they set one).
    pub config_dir: Option<PathBuf>,
    /// The settings window is open.
    pub settings_open: bool,
    /// The menu's small windows (Rooster, Loops, Sporen).
    pub tools: menu::Tools,
    /// The "Partituur" window (T5).
    pub score: score::ScoreView,
    /// "Lege partituur maken…" (MS2).
    pub empty_score: super::empty_score::EmptyScoreView,
    /// The notes and markers (panel in the console, window).
    pub notes: super::notes::NotesView,
    /// The package dialogs (phase 4a step 2).
    pub package: super::package::PackageView,
    /// "Probleem melden…", the update check, the manual's link (phase 4a step 4).
    pub support: super::support::SupportView,
    /// The browser version's "Probleem melden…" / "Idee voorstellen…" window (web extras phase C).
    pub melding: Option<super::melding::MeldingView>,
    /// The browser version's "Link kopiëren…" window (web extras phase D).
    pub link_dialog: Option<super::link_dialog::LinkDialog>,
    /// The "Rondleiding" (web extras phase E): its question, its step, where the window drew its parts.
    pub tour: super::tour::Tour,
    /// The phone layout (after 0.7.0, part 2; the browser version on a phone, [`crate::web::WebHost::phone`]): a
    /// two-row top bar, slim mixer strips, no piano, no EQ panel, no rondleiding. Read where each piece is drawn;
    /// what it hides keeps sounding as saved. Never on the desktop. Held wider than tall: [`Self::phone_landscape`].
    pub phone: bool,
    /// Tests: what the next file dialog answers (no real dialog is opened).
    #[cfg(test)]
    pub dialog_answer: Option<Option<PathBuf>>,
    /// The panel docked in the timeline's lower zone this frame (the piano).
    pub docked: Option<timeline::Docked>,
    /// Settings changed since the last write.
    pub(super) settings_dirty: bool,
    /// Command field text.
    pub cmd_text: String,
    /// Where the playhead was when `=` was typed in the command field: `=43` renumbers that bar (playback goes on).
    pub cmd_pinned: Option<SourceTime>,
    /// Inline error under the command field.
    pub cmd_error: Option<String>,
    pub(super) focus_cmd: bool,
    /// Section name field.
    pub naming: Option<Naming>,
    /// Timeline zoom/scroll.
    pub view: TimelineView,
    pub(super) drag: Option<timeline::DragOp>,
    /// Geometry of the last frame (tests use it to aim pointer events).
    pub geom: Option<Geom>,
    /// Typed path (fallback when no file dialog is available).
    pub path_text: String,
    /// The start screen (recent list, logo).
    pub start: super::start::StartScreen,
    /// The song list and the project dialogs (phase 4a step 2).
    pub show_view: super::show::ShowView,
    /// Downbeat number for "maat N begint hier" (T2).
    pub downbeat_number: i32,
    dialog: Option<(DialogKind, Instant, Receiver<Picked>)>,
    pub(crate) title_sent: Option<String>,
    started: Option<Instant>,
    first_frame_ms: Option<f64>,
    scene: Option<Scene>,
    themed: bool,
    /// `Controller::song_generation` the timeline view belongs to.
    view_song: u64,
    /// IPC server and mini window (DESIGN §8); `None` in tests and without a socket.
    #[cfg(unix)]
    pub remote: Option<super::remote::Remote>,
    /// Media keys and global shortcuts (B3, DESIGN §8); `None` in tests unless they set one.
    #[cfg(unix)]
    pub desktop: Option<crate::control::Desktop>,
    /// EQ panel widget state (S5).
    pub eq: eq::EqPanel,
    /// Window and screen of the last frame (diagnostics report).
    pub screen: Option<super::diagnose::ScreenInfo>,
    /// A text field had the focus at the end of the last frame (egui drops the focus on Esc before
    /// [`MaatwerkApp::handle_keys`] runs, so that Esc still belongs to the field).
    text_focus_prev: bool,
    /// Closing waits for an answer: stems are being separated ([`MaatwerkApp::close_guard`]).
    pub close_asked: bool,
    close_confirmed: bool,
    /// "Afsluiten" during a package task: close once it has stopped and cleaned up.
    close_after_package: bool,
}

impl std::fmt::Debug for MaatwerkApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MaatwerkApp").finish_non_exhaustive()
    }
}

impl MaatwerkApp {
    /// The phone layout on a phone held wider than tall (after 0.7.0, part 2, landscape): the top bar in one row,
    /// lower mixer strips, so the timeline keeps its ruler and loop lane.
    pub fn phone_landscape(&self, ctx: &egui::Context) -> bool {
        let r = ctx.content_rect();
        self.phone && r.width() > r.height()
    }

    /// A press of the calibration (T or Tik) now: `false` when it is the same tap as the previous one
    /// ([`super::calibrate::Calibration::press`]) or no calibration runs.
    pub fn calibration_press(&mut self, ctx: &egui::Context) -> bool {
        let now = ctx.input(|i| i.time);
        (self.ctrl.calibration.as_mut()).is_some_and(|c| c.press(now))
    }

    /// The pointer on Tik while calibrating: pressed (`true` when it is a tap) or released.
    pub fn calibration_pointer(&mut self, ctx: &egui::Context, pressed: bool) -> bool {
        let now = ctx.input(|i| i.time);
        let Some(c) = self.ctrl.calibration.as_mut() else {
            return false;
        };
        if pressed {
            c.pointer_press(now)
        } else {
            c.pointer_release();
            false
        }
    }

    /// A window around a controller.
    pub fn new(ctrl: Controller) -> Self {
        MaatwerkApp {
            ctrl,
            keymap: Keymap::defaults(),
            key_edit: keys::KeyEdit::default(),
            piano: piano::PianoView::default(),
            loop_strip: Default::default(),
            grid_edit: grid_edit::GridEditView::default(),
            config_dir: None,
            settings_open: false,
            tools: menu::Tools::default(),
            score: score::ScoreView::default(),
            empty_score: Default::default(),
            notes: Default::default(),
            package: Default::default(),
            support: Default::default(),
            #[cfg(test)]
            dialog_answer: None,
            docked: None,
            settings_dirty: false,
            cmd_text: String::new(),
            cmd_pinned: None,
            cmd_error: None,
            focus_cmd: false,
            naming: None,
            view: TimelineView::default(),
            drag: None,
            geom: None,
            path_text: String::new(),
            start: Default::default(),
            show_view: Default::default(),
            downbeat_number: 1,
            dialog: None,
            title_sent: None,
            started: None,
            first_frame_ms: None,
            scene: None,
            themed: false,
            view_song: 0,
            #[cfg(unix)]
            remote: None,
            #[cfg(unix)]
            desktop: None,
            eq: eq::EqPanel::new(None),
            screen: None,
            text_focus_prev: false,
            melding: None,
            link_dialog: None,
            tour: Default::default(),
            phone: false,
            close_asked: false,
            close_confirmed: false,
            close_after_package: false,
        }
    }

    /// Measures time to the first frame from `t0`.
    pub fn with_start_time(mut self, t0: Instant) -> Self {
        self.started = Some(t0);
        self
    }

    /// Applies a demo scene on the next frame.
    pub fn with_scene(mut self, scene: Scene) -> Self {
        self.scene = Some(scene);
        self
    }

    /// Opens the demo song.
    pub fn open_demo(&mut self) {
        self.ctrl
            .install(demo::session(), false, Some(demo::DEMO_TITLE.to_owned()));
    }

    // ------------------------------------------------------------------------------------------ frame

    /// Draws one frame.
    pub fn ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if !self.themed {
            theme::apply(&ctx);
            self.themed = true;
        }
        if self.ctrl.waker.is_none() {
            let c = ctx.clone();
            self.ctrl.waker = Some(std::sync::Arc::new(move || c.request_repaint()));
        }
        self.screen = Some(super::diagnose::ScreenInfo::from_ctx(&ctx));
        let now = ctx.input(|i| i.time);
        self.ctrl.undo_key = keys::key_hint(&self.keymap, Action::Undo);
        self.ctrl.tick(now);
        if self.ctrl.song_generation() != self.view_song {
            // Another song was installed (not before: a failed open keeps the current view).
            self.view_song = self.ctrl.song_generation();
            self.view = TimelineView::default();
        }
        // The grid edit bar opened or closed: settle what waited for it (before the score's follow-up).
        self.ctrl.sync_grid_edit();
        score::tick(self);
        super::empty_score::tick(self);
        // A scene waits until the song is open (a file argument loads in the background).
        if self.ctrl.has_session()
            && !self.ctrl.loading()
            && let Some(scene) = self.scene.take()
        {
            self.apply_scene(scene);
        }
        self.poll_dialog();
        super::support::start_update_check(self, &ctx);
        super::support::poll_update(self);
        // The tour's keys first: while it shows, no other key reaches the window.
        super::tour::begin_frame(self, &ctx);
        self.handle_keys(&ctx);
        #[cfg(unix)]
        self.poll_remote(&ctx);
        #[cfg(unix)]
        self.poll_desktop();

        // A phone held wider than tall: the top bar in one row, low mixer strips (after 0.7.0, part 2).
        let low = self.phone_landscape(&ctx);
        egui::Panel::top("bovenbalk")
            .frame(
                Frame::new()
                    .fill(theme::BAR_BG)
                    // 6 above and below: the command field's label and preview line reach into it (topbar).
                    .inner_margin(Margin::symmetric(16, if low { 3 } else { 6 }))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ui, |ui| topbar::show(self, ui));
        self.docked = None;
        // The timeline area between the top bar and the console (the EQ panel floats over it).
        let mut timeline_area = None;
        if self.ctrl.has_session() {
            // The timeline's lower zone (with the piano, if open) gets at least DRAG_H, the console the rest (UI-8).
            let below = ui.available_rect_before_wrap();
            let banners = usize::from(self.ctrl.pending_grid.is_some())
                + usize::from(self.ctrl.analysis_banner())
                + usize::from(self.score.ask.is_some())
                + usize::from(self.ctrl.stems_waiting())
                + usize::from(self.ctrl.web_reload_bar().is_some())
                + usize::from(self.ctrl.web_link_notice().is_some());
            let banner = banners as f32 * BANNER_H;
            let central_fixed =
                CENTRAL_MARGIN_Y + banner + timeline::fixed_h(&self.ctrl, ui.ctx(), self.phone);
            self.docked = self.docked_panel();
            let middle = self.docked.map_or(console::DRAG_H, |d| d.want);
            let layout = console::Layout::for_height(below.height(), central_fixed, middle, self.phone, low);
            timeline_area = Some(egui::Rect::from_min_max(
                below.min,
                egui::pos2(below.right(), below.bottom() - layout.panel_h),
            ));
            egui::Panel::bottom("mengtafel")
                .frame(Frame::new().fill(theme::BG).inner_margin(layout.panel_margin()))
                .resizable(false)
                .exact_size(layout.panel_h)
                .show(ui, |ui| console::show(self, ui, layout));
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::BG).inner_margin(Margin::symmetric(
                CENTRAL_MARGIN_X as i8,
                (CENTRAL_MARGIN_Y / 2.0) as i8,
            )))
            .show(ui, |ui| {
                if self.ctrl.has_session() {
                    self.banner(ui);
                    timeline::show(self, ui);
                } else {
                    super::start::show(self, ui);
                }
            });

        let has = self.ctrl.has_session();
        let zone = self.geom.and_then(|g| g.panel).filter(|_| has);
        // A phone has neither the piano (K1, K2) nor the EQ panel (after 0.7.0, part 2): only hidden, not closed.
        piano::show(
            self,
            &ctx,
            zone.filter(|_| self.ctrl.state.view.piano_open && !self.phone),
        );
        grid_edit::show(self, &ctx, zone.filter(|_| self.ctrl.state.view.grid_edit_open));
        grid_edit::ramp_window(self, &ctx);
        // The EQ panel floats over the timeline area, above the console.
        eq::show(self, &ctx, timeline_area);
        self.naming_popup(&ctx);
        menu::windows(self, &ctx);
        super::show::windows(self, &ctx);
        super::package::windows(self, &ctx);
        super::support::problem_window(self, &ctx);
        super::melding::window(self, &ctx);
        super::link_dialog::window(self, &ctx);
        menu::logout_question(self, &ctx);
        menu::install_window(self, &ctx);
        menu::redo_window(self, &ctx);
        super::empty_score::window(self, &ctx);
        settings::window(self, &ctx);
        // A calibration only runs with its window open: closing Instellingen (button, ×, Esc) stops it.
        if !self.settings_open && self.ctrl.calibration.is_some() {
            self.ctrl.finish_calibration(false);
        }
        settings::persist(self, &ctx);
        self.shortcuts_overlay(&ctx);
        self.loading_overlay(&ctx);
        self.close_guard(&ctx);
        self.toasts(&ctx);
        // Last: over everything, with the areas drawn this frame.
        super::tour::show(self, &ctx);
        self.window_title(&ctx);
        self.schedule_repaint(&ctx);
        self.text_focus_prev = ctx.text_edit_focused();
        #[cfg(unix)]
        self.publish_remote(&ctx);
        #[cfg(unix)]
        self.publish_desktop();
        if self.first_frame_ms.is_none()
            && let Some(t0) = self.started
        {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            self.first_frame_ms = Some(ms);
            tracing::info!("eerste frame na {ms:.1} ms");
            if std::env::var_os("MAATWERK_TIMING").is_some() {
                eprintln!("maatwerk: eerste frame na {ms:.1} ms");
            }
        }
    }

    /// The panel that docks in the middle zone (the piano or the grid edit bar), if one is open.
    fn docked_panel(&self) -> Option<timeline::Docked> {
        let v = &self.ctrl.state.view;
        if v.grid_edit_open {
            return Some(grid_edit::docked(
                self.grid_edit.more && self.ctrl.state.grid().is_some(),
            ));
        }
        (v.piano_open && !self.phone).then_some(timeline::Docked {
            want: console::DRAG_H,
            min: piano::DRAWER_H,
            max: piano::DRAWER_MAX_H,
        })
    }

    fn schedule_repaint(&self, ctx: &egui::Context) {
        match self.repaint_after() {
            Some(s) if s <= 0.0 => ctx.request_repaint(),
            Some(s) => ctx.request_repaint_after(std::time::Duration::from_secs_f64(s)),
            None => {}
        }
    }

    /// When the next frame is needed without input: `Some(0)` = at once (playing, dragging), `None` = not.
    pub fn repaint_after(&self) -> Option<f64> {
        if self.ctrl.playing() || self.drag.is_some() || self.loop_strip.dragging() {
            return Some(0.0);
        }
        let mut after: Option<f64> = None;
        let mut want = |s: f64| after = Some(after.map_or(s, |a| a.min(s)));
        if self.ctrl.load_progress().is_some()
            || self.ctrl.package_busy()
            || self.ctrl.engine_loading().is_some()
            || self.dialog.is_some()
        {
            want(0.1);
        }
        if let Some(s) = self.ctrl.autosave_in() {
            want(s + 0.02);
        }
        if let Some(s) = self.ctrl.midi_remap_in() {
            want(s + 0.01);
        }
        let gone = (self.ctrl.toasts.iter()).filter_map(|t| t.lifetime().map(|life| t.at + life));
        if let Some(at) = gone.min_by(f64::total_cmp) {
            want((at - self.ctrl.now()).max(0.05));
        }
        // Meters fall back after a sound while stopped too (the piano, the end of playback): keep drawing them
        // until they are dark, at 15 Hz (laptop feedback: idle repaints; ≈ 50 frames after a stop).
        if super::console::meters_lit(self.ctrl.status()) {
            want(METER_FALL_S);
        }
        // The K2 spectrum above the piano: its debounce and the thread's result.
        if self.ctrl.state.view.piano_open && self.ctrl.selection_spectrum.pending() {
            want(0.05);
        }
        after
    }

    fn window_title(&mut self, ctx: &egui::Context) {
        let title = match &self.ctrl.session {
            Some(_) => format!("Maatwerk — {}", self.ctrl.song_label().unwrap_or_default()),
            None => "Maatwerk".to_owned(),
        };
        if self.title_sent.as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title_sent = Some(title);
        }
    }

    // ------------------------------------------------------------------------------------------ keys

    /// A modal window that reads its own keys is open (a problem report, a melding, "Link kopiëren", the logout
    /// question): no key reaches the app or another window behind it (review fix 4).
    pub fn modal_open(&self) -> bool {
        self.support.problem.is_some()
            || self.melding.is_some()
            || self.link_dialog.is_some()
            || self.ctrl.web.as_ref().is_some_and(|w| w.logout_ask)
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        if self.ctrl.state.view.shortcuts_open {
            self.capture_clipboard(&events);
        }
        let presses = input::presses(&events);
        if presses.is_empty() {
            return;
        }
        let text_focus = ctx.text_edit_focused() || self.text_focus_prev;
        let mut consumed: Vec<usize> = Vec::new();
        for p in presses {
            // Modal: the shortcut overlay waits for a new chord (B2).
            if self.ctrl.state.view.shortcuts_open && self.key_edit.capture.is_some() {
                if !p.repeat {
                    self.capture_key(p.key, p.modifiers);
                }
                consumed.push(p.index);
                continue;
            }
            // Modal: the shortcut overlay closes on Esc (and on `?` through the keymap below); the arrows and
            // PageUp/PageDown scroll its list (not the song underneath).
            if self.ctrl.state.view.shortcuts_open {
                let page = super::overlay::size(ctx.content_rect()).y - 120.0;
                let dy = match (p.key, p.modifiers.is_none()) {
                    (egui::Key::Escape, _) => {
                        self.ctrl.state.view.shortcuts_open = false;
                        consumed.push(p.index);
                        continue;
                    }
                    (egui::Key::ArrowDown, true) => -OVERLAY_LINE,
                    (egui::Key::ArrowUp, true) => OVERLAY_LINE,
                    (egui::Key::PageDown, true) => -page,
                    (egui::Key::PageUp, true) => page,
                    (egui::Key::End, true) if !text_focus => -1e5,
                    (egui::Key::Home, true) if !text_focus => 1e5,
                    _ => 0.0,
                };
                // The search field has the focus: the arrows and pages still scroll (Home/End are the field's).
                if dy != 0.0 {
                    self.key_edit.scroll += dy;
                    consumed.push(p.index);
                    continue;
                }
            }
            // The "… opnieuw" confirmation has the keyboard: its window reads Enter (start) and Esc (cancel). So do
            // the modal windows (their Esc closes them, not a window behind them).
            if self.ctrl.analysis.redo_confirm.is_some() || self.modal_open() {
                continue;
            }
            // The project's dialogs and window close on Esc (a field being edited takes its Esc first).
            if p.key == egui::Key::Escape
                && !text_focus
                && self.package.make.is_none()
                && self.show_view.escape()
            {
                consumed.push(p.index);
                continue;
            }
            // The settings window closes on Esc (a field being edited takes its Esc first); a calibration running
            // in it stops first.
            if self.settings_open && p.key == egui::Key::Escape && !text_focus {
                if self.ctrl.calibration.is_some() {
                    self.ctrl.finish_calibration(false);
                } else {
                    self.settings_open = false;
                }
                consumed.push(p.index);
                continue;
            }
            // So do the "Lege partituur maken" question and then the notes window.
            if p.key == egui::Key::Escape && !text_focus && (self.empty_score.confirm || self.tools.notes) {
                if self.empty_score.confirm {
                    self.empty_score.confirm = false;
                } else {
                    self.tools.notes = false;
                }
                consumed.push(p.index);
                continue;
            }
            // A text field, the "Bewaar als…" dialog or a package dialog has the keyboard.
            if text_focus || self.eq.saving() || super::package::dialog_open(self) {
                continue;
            }
            // Modal: calibrating the latency (settings): T taps along with the click, Esc stops.
            if self.ctrl.calibration.is_some() && p.modifiers.is_none() {
                match p.key {
                    egui::Key::T => {
                        if !p.repeat && self.calibration_press(ctx) {
                            self.ctrl.calibration_tap();
                        }
                        consumed.push(p.index);
                        continue;
                    }
                    egui::Key::Escape => {
                        self.ctrl.finish_calibration(false);
                        consumed.push(p.index);
                        continue;
                    }
                    _ => {}
                }
            }
            // Modal: tap mode (T2).
            if self.ctrl.taps.is_some() && p.modifiers.is_none() {
                match p.key {
                    egui::Key::T => {
                        if !p.repeat {
                            self.ctrl.tap();
                        }
                        consumed.push(p.index);
                        continue;
                    }
                    egui::Key::Escape => {
                        self.ctrl.cancel_taps();
                        consumed.push(p.index);
                        continue;
                    }
                    _ => {}
                }
            }
            if p.key == egui::Key::Escape && self.drag.is_some() {
                self.drag = None;
                consumed.push(p.index);
                continue;
            }
            if p.key == egui::Key::Escape && self.ctrl.state.view.grid_edit_open {
                self.ctrl.state.view.grid_edit_open = false;
                consumed.push(p.index);
                continue;
            }
            if p.key == egui::Key::Escape && self.ctrl.state.view.eq_open {
                self.ctrl.close_eq();
                consumed.push(p.index);
                continue;
            }
            // The browser version's start screen: Enter goes on with the last song (web extras phase D).
            if p.key == egui::Key::Enter
                && p.modifiers.is_none()
                && !self.ctrl.has_session()
                && !self.ctrl.loading()
                && self.ctrl.is_web()
            {
                self.ctrl.web_continue();
                consumed.push(p.index);
                continue;
            }
            let Some(c) = input::chord(p.key, p.modifiers) else {
                continue;
            };
            let scope = if self.ctrl.state.view.grid_edit_open {
                mw_core::action::ActionScope::GridEdit
            } else {
                mw_core::action::ActionScope::Global
            };
            let Some(action) = input::lookup(&self.keymap, c, scope) else {
                continue;
            };
            consumed.push(p.index);
            if p.repeat && !input::repeatable(action) {
                continue;
            }
            if action == Action::CmdFocus {
                if self.ctrl.loading() {
                    continue;
                }
                // A digit starts the input; `/` opens the field empty.
                self.cmd_text = input::digit(c.key).map(|d| d.to_string()).unwrap_or_default();
                self.cmd_error = None;
                self.focus_cmd = true;
                continue;
            }
            let now = self.ctrl.now();
            self.ctrl.usage.count(crate::usage::Feature::Sneltoets, now);
            let fx = self.ctrl.run_action(action);
            self.apply_effect(fx);
        }
        if !consumed.is_empty() {
            ctx.input_mut(|i| {
                let mut k = 0;
                i.events.retain(|e| {
                    let keep = !consumed.contains(&k) && !matches!(e, Event::Text(_));
                    k += 1;
                    keep
                });
            });
        }
    }

    /// Carries out what the controller could not do without widgets.
    pub fn apply_effect(&mut self, fx: UiEffect) {
        match fx {
            UiEffect::None => {}
            UiEffect::FocusCommandBar => self.focus_cmd = true,
            UiEffect::NameSection { at } => {
                self.naming = Some(Naming {
                    at,
                    rename: None,
                    text: String::new(),
                    focus: true,
                })
            }
            UiEffect::RenameSection(i) => self.start_rename(i),
            UiEffect::EditMarker(i) => {
                self.notes.start_edit(&self.ctrl.state, i, true);
                // Where the text can be typed: the panel, or else its window.
                if !self.notes.panel_shown {
                    self.tools.notes = true;
                }
            }
        }
    }

    pub(super) fn start_rename(&mut self, index: usize) {
        if let Some(s) = self.ctrl.state.project.sections.get(index) {
            self.naming = Some(Naming {
                at: s.at,
                rename: Some(index),
                text: s.name.clone(),
                focus: true,
            });
        }
    }

    /// Runs the command field.
    /// The position the command field resolves against: the pinned one for `=43`, else the playhead.
    pub fn cmd_at(&self) -> SourceTime {
        match self.cmd_pinned {
            Some(t) if self.cmd_text.trim_start().starts_with('=') => t,
            _ => self.ctrl.playhead(),
        }
    }

    /// Pins the bar `=` names when its typing starts; unpins otherwise.
    pub fn pin_cmd(&mut self) {
        let eq = self.cmd_text.trim_start().starts_with('=');
        if !eq {
            self.cmd_pinned = None;
        } else if self.cmd_pinned.is_none() {
            self.cmd_pinned = Some(self.ctrl.playhead());
        }
    }

    pub fn submit_cmd(&mut self) {
        let text = self.cmd_text.trim().to_owned();
        if text.is_empty() {
            self.cmd_error = None;
            return;
        }
        let at = self.cmd_at();
        match self.ctrl.run_cmdbar_at(&text, at) {
            Ok(fx) => {
                self.cmd_text.clear();
                self.cmd_pinned = None;
                self.cmd_error = None;
                self.apply_effect(fx);
            }
            Err(e) => {
                self.cmd_error = Some(e);
                self.focus_cmd = true;
            }
        }
    }

    // ------------------------------------------------------------------------------------------ file dialogs

    /// Opens a file dialog (xdg portal) on a worker thread.
    pub fn pick(&mut self, kind: DialogKind) {
        if self.dialog.is_some() {
            return;
        }
        #[cfg(test)]
        if let Some(answer) = self.dialog_answer.take() {
            self.dialog_result_for_test(kind, answer);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.pick_native(kind);
        // The browser version has no file dialogs (WEB-CONCEPT §3); its rows are hidden, so this is a safety net.
        #[cfg(target_arch = "wasm32")]
        self.ctrl.error(format!(
            "Bestanden kiezen kan niet in de browserversie ({kind:?})."
        ));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn pick_native(&mut self, kind: DialogKind) {
        let (tx, rx) = std::sync::mpsc::channel();
        let show_name = super::show::show_file_name(&self.show_view.new_title).unwrap_or_default();
        let show_dir = self.ctrl.new_show_folder();
        let (score_dir, score_name) = self.empty_score_default();
        let package_dest = self.ctrl.package_dest(self.package.pending_no_audio());
        let unpack_parent = (self.ctrl.package.ask_unpack.as_ref())
            .map(|a| a.parent.clone())
            .filter(|p| p.is_dir());
        let spawned = std::thread::Builder::new()
            .name("maatwerk-dialoog".into())
            .spawn(move || {
                let d = rfd::FileDialog::new();
                // Several songs at once; audio and song files only (not any .json).
                if kind == DialogKind::AddToShow {
                    let r = d
                        .set_title("Nummers toevoegen aan het project")
                        .add_filter(
                            "Audio of nummer",
                            &["mp3", "wav", "flac", "ogg", "m4a", "maatwerk.json"],
                        )
                        .pick_files();
                    let _ = tx.send(r);
                    return;
                }
                let r = match kind {
                    DialogKind::Open => d
                        .set_title("Nummer, project of pakket openen")
                        .add_filter(
                            "Audio, nummer, project of pakket",
                            &[
                                "mp3",
                                "wav",
                                "flac",
                                "ogg",
                                "m4a",
                                "json",
                                crate::show::EXTENSION,
                                crate::show::PACKAGE_EXTENSION,
                            ],
                        )
                        .pick_file(),
                    DialogKind::AddToShow => None, // pick_files above
                    DialogKind::NewShow => {
                        let d = d
                            .set_title("Nieuw project bewaren")
                            .set_file_name(show_name)
                            .add_filter("Maatwerk-project", &[crate::show::EXTENSION]);
                        match show_dir {
                            Some(dir) => d.set_directory(dir),
                            None => d,
                        }
                        .save_file()
                    }
                    DialogKind::StemsFolder => d.set_title("Map met sporen kiezen").pick_folder(),
                    DialogKind::AnalysisDir => d.set_title("Analysemap kiezen").pick_folder(),
                    DialogKind::Score => d
                        .set_title("Partituur koppelen")
                        .add_filter("MuseScore-partituur", &["mscz"])
                        .pick_file(),
                    DialogKind::Midi => d
                        .set_title("MIDI meespelen")
                        .add_filter("MIDI-bestand", &["mid", "midi"])
                        .pick_file(),
                    DialogKind::EmptyScore => {
                        let d = d
                            .set_title("Lege partituur maken")
                            .add_filter("MuseScore-partituur", &["mscz"])
                            .set_file_name(score_name);
                        match score_dir {
                            Some(dir) => d.set_directory(dir),
                            None => d,
                        }
                        .save_file()
                    }
                    DialogKind::Package => {
                        let d = d
                            .set_title("Pakket bewaren")
                            .add_filter("Maatwerk-pakket", &[crate::show::PACKAGE_EXTENSION]);
                        match package_dest {
                            Some((dir, name)) => d.set_directory(dir).set_file_name(name),
                            None => d,
                        }
                        .save_file()
                    }
                    DialogKind::UnpackFolder => {
                        let d = d.set_title("Map kiezen waarin het pakket uitgepakt wordt");
                        match unpack_parent {
                            Some(dir) => d.set_directory(dir),
                            None => d,
                        }
                        .pick_folder()
                    }
                };
                let _ = tx.send(r.map(|p| vec![p]));
            });
        match spawned {
            Ok(_) => self.dialog = Some((kind, Instant::now(), rx)),
            Err(e) => self.ctrl.error(format!("Bestandskiezer kon niet starten: {e}")),
        }
    }

    /// A file dialog that comes back empty at once, as when the portal is missing (tests).
    #[cfg(test)]
    pub fn fail_dialog_for_test(&mut self) {
        self.dialog_result_for_test(DialogKind::Open, None);
    }

    /// A file dialog of `kind` that comes back at once with `path` (tests).
    #[cfg(test)]
    pub fn dialog_result_for_test(&mut self, kind: DialogKind, path: Option<PathBuf>) {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(path.map(|p| vec![p])).unwrap();
        self.dialog = Some((kind, Instant::now(), rx));
    }

    fn poll_dialog(&mut self) {
        let Some((kind, started, rx)) = &self.dialog else {
            return;
        };
        let (kind, started) = (*kind, *started);
        match rx.try_recv() {
            Ok(Some(paths)) => {
                self.dialog = None;
                for path in paths {
                    self.open_kind(kind, path);
                }
            }
            Ok(None) => {
                self.dialog = None;
                // A cancel is a cancel: nothing is made. On Linux rfd reports a missing portal (and zenity) as a
                // cancel too; nobody cancels within half a second, so then the typed path opens in the menu.
                if cfg!(target_os = "linux") && started.elapsed().as_secs_f64() < 0.5 {
                    self.tools.path_field = true;
                    self.ctrl.error(
                        "Geen bestandskiezer beschikbaar (xdg-desktop-portal). Typ het pad in het menu (linksboven).",
                    );
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.dialog = None;
                self.ctrl.error("De bestandskiezer is onverwacht gestopt.");
            }
        }
    }

    /// Opens a path as a song or attaches it as an analysis folder. The view is reset only when another song
    /// is installed (see [`MaatwerkApp::ui`]).
    pub fn open_kind(&mut self, kind: DialogKind, path: PathBuf) {
        match kind {
            DialogKind::Open | DialogKind::StemsFolder => self.ctrl.open_path(path),
            DialogKind::AnalysisDir if !score::is_mscz(&path) => self.ctrl.attach_analysis(path),
            // A typed `.mscz` path behind "Koppelen" links a score.
            DialogKind::AnalysisDir | DialogKind::Score => self.link_score(path),
            DialogKind::Midi => self.ctrl.load_midi_file(path),
            DialogKind::NewShow => {
                let title = self.show_view.new_title.clone();
                self.ctrl.new_show(path, &title);
            }
            DialogKind::AddToShow => self.ctrl.add_to_show(path),
            DialogKind::EmptyScore => self.make_empty_score(path),
            DialogKind::Package => super::package::save_chosen(self, path),
            DialogKind::UnpackFolder => {
                if let Some(a) = self.ctrl.package.ask_unpack.as_mut() {
                    a.set_parent(path);
                }
            }
        }
    }

    /// Opens or attaches a typed path ("of typ een pad"): trimmed, a leading `~` is the home folder.
    pub fn open_typed(&mut self, kind: DialogKind) {
        let text = self.path_text.trim();
        if !text.is_empty() {
            let path = PathBuf::from(crate::settings::expand_home(text));
            self.open_kind(kind, path);
        }
    }

    // ------------------------------------------------------------------------------------------ demo scenes

    fn apply_scene(&mut self, scene: Scene) {
        if !self.ctrl.has_session() {
            return;
        }
        // A scene edits the song: never write that into a real project file.
        if let Some(s) = self.ctrl.session.as_mut() {
            s.autosave = false;
        }
        let run = |app: &mut MaatwerkApp, s: &str| {
            if let Err(e) = app.ctrl.run_cmdbar(s) {
                app.ctrl.error(e);
            }
        };
        match scene {
            Scene::Plain => {}
            Scene::Tour(n) => {
                self.apply_scene(Scene::Notes);
                run(self, "63-66");
                self.ctrl.play_pause();
                self.view.center_on_bars = Some((55, 77));
                match n {
                    0 => super::tour::ask(self),
                    n => super::tour::start_at(self, usize::from(n) - 1),
                }
            }
            Scene::PianoStill => self.ctrl.state.view.piano_open = true,
            Scene::MainWindow
            | Scene::Shortcuts
            | Scene::MixerSolo
            | Scene::Piano
            | Scene::ShortcutsEdit
            | Scene::Menu
            | Scene::MenuWindows
            | Scene::LoopOptions => {
                run(self, "63-66");
                run(self, "70%");
                self.ctrl.run_action(Action::ClickToggle);
                self.ctrl.play_pause();
                self.view.center_on_bars = Some((55, 77));
                if scene == Scene::Shortcuts {
                    self.ctrl.state.view.shortcuts_open = true;
                }
                if scene == Scene::Menu {
                    self.tools.open_menu = true;
                }
                if scene == Scene::LoopOptions {
                    run(self, "+2st");
                    run(self, "-30c");
                    let policy = mw_core::LoopPolicy {
                        preroll_bars: 1,
                        preroll_every_pass: false,
                        count_in: true,
                        gap_s: 1.5,
                    };
                    self.ctrl
                        .execute_or_toast(mw_core::command::LoopCmd::SetPolicy(policy));
                    self.tools.open_loop_options = true;
                }
                if scene == Scene::MenuWindows {
                    use mw_core::command::LoopCmd;
                    let name = Some("Solo".to_owned());
                    self.ctrl.execute_or_toast(LoopCmd::Save { name });
                    run(self, "35-38");
                    self.ctrl.execute_or_toast(LoopCmd::Save { name: None });
                    run(self, "63-66");
                    self.tools.grid = true;
                    self.tools.loops = true;
                    self.tools.tracks = true;
                }
                if scene == Scene::Piano {
                    self.ctrl.state.view.piano_open = true;
                    self.piano.last = Some(45);
                }
                if scene == Scene::ShortcutsEdit {
                    // Shown, never saved: this window writes no keymap.toml.
                    use mw_core::action::{Key, KeyChord};
                    self.config_dir = None;
                    self.ctrl.state.view.shortcuts_open = true;
                    self.keymap.set(Action::LoopToggle, vec![KeyChord::plain(Key::J)]);
                    self.key_edit = keys::KeyEdit {
                        on: true,
                        capture: Some((Action::ClickToggle, 0)),
                        note: Some((
                            keys::taken(KeyChord::plain(Key::M), Action::SectionMarkHere),
                            true,
                        )),
                        ..Default::default()
                    };
                }
                if scene == Scene::MixerSolo {
                    use mw_core::command::MixerCmd;
                    use mw_core::mixer::{ChannelMode, TrackId};
                    self.ctrl.mixer(MixerCmd::Solo {
                        track: TrackId::new("bass"),
                        on: true,
                    });
                    self.ctrl.mixer(MixerCmd::SetGain {
                        track: TrackId::new("bass"),
                        db: 3.0,
                    });
                    self.ctrl.mixer(MixerCmd::SetGain {
                        track: TrackId::new("vocals"),
                        db: -6.0,
                    });
                    self.ctrl.mixer(MixerCmd::SetChannelMode {
                        track: TrackId::new("other"),
                        mode: ChannelMode::Side,
                    });
                }
            }
            Scene::Loops => {
                use mw_core::command::{LoopCmd, MixerCmd};
                for (bars, name) in [
                    ("57-64", Some("Chorus 2")),
                    ("59-60", Some("Lastige fill")),
                    ("65-72", None),
                ] {
                    run(self, bars);
                    let name = name.map(str::to_owned);
                    self.ctrl.execute_or_toast(LoopCmd::Save { name });
                }
                run(self, "63-66");
                self.ctrl.mixer(MixerCmd::Solo {
                    track: mw_core::mixer::TrackId::new("bass"),
                    on: true,
                });
                self.ctrl.state.view.piano_open = true;
                self.view.center_on_bars = Some((53, 75));
            }
            Scene::GridEdit => {
                use mw_core::command::GridCmd;
                // The analysis found a stray 2-beat bar 45; the edit bar lists it.
                let g = super::demo::grid_with_stray_bar();
                self.ctrl.execute_or_toast(GridCmd::ReplaceGrid {
                    grid: Some(g.clone()),
                });
                self.ctrl.history.clear();
                self.ctrl.toasts.clear();
                self.ctrl.seek(g.bar_start(mw_core::RecBar(44)));
                self.view.center_on_bars = Some((40, 52));
                self.ctrl.state.view.grid_edit_open = true;
            }
            Scene::GridEditDisagreement => {
                self.ctrl.state.view.grid_edit_open = true;
                if let Some(&(a, b)) = self.ctrl.tempo_disagreements().first() {
                    self.ctrl.seek(SourceTime(a));
                    self.view.center_on_secs = Some((a - 6.0, b + 6.0));
                }
            }
            Scene::GridEditRamp => {
                // The last chord of a song whose beats stop before it (Trage Wals: 335,0 s of 337,3 s).
                let end = self.ctrl.song_end().0;
                let t = ((end - 2.3) * 10.0).floor() / 10.0;
                self.ctrl.seek(SourceTime(t));
                self.ctrl.state.view.grid_edit_open = true;
                self.grid_edit.more = true;
                if let Some(g) = self.ctrl.state.grid() {
                    let n = g.bar_count() as i32;
                    self.view.center_on_bars = Some((n - 12, n + 3));
                }
                grid_edit::open_ramp(self, t);
            }
            Scene::GridEditCompound | Scene::GridEditTapped | Scene::GridEditMore => {
                self.grid_edit.more = scene == Scene::GridEditMore;
                use mw_core::command::GridCmd;
                // Triplet eighths found as beats (Trage Wals): ÷3 in 12/8, bar 43 numbered mid-song; the compound
                // scene keeps the analysis' stray bar (listed in the bar).
                let g = match scene {
                    Scene::GridEditTapped => super::demo::triplet_grid(),
                    _ => super::demo::trage_wals_grid(),
                };
                self.ctrl.execute_or_toast(GridCmd::ReplaceGrid {
                    grid: Some(g.clone()),
                });
                let mut d = mw_core::grid::GridDerive::infer(&g);
                d.set_stuk(0, |r| super::controller::set_factor(r, 3, 1));
                // Tel 1 three found beats later: on the demo's bar 1 (it has a 1-beat pickup).
                d.nudge(0, 3).expect("nudge");
                if scene == Scene::GridEditTapped {
                    // From bar 61 on a tapped region at another tempo, from bar 91 on 3/4.
                    let t61 = d.grid().expect("derived").bar_start(mw_core::RecBar(60)).0;
                    let r = d.split_region(t61, false).expect("region");
                    let taps = (0..12).map(|k| t61 + 0.02 + 1.2 * f64::from(k)).collect();
                    d.tap_stuk(r, taps).expect("taps");
                    let t = t61 + 1.2 * 4.0 * 20.0;
                    let t = d.detected[d.index_near(t)];
                    let r = d.split_region(t, false).expect("region");
                    d.regions[r].taps.clear();
                    d.set_stuk(r, |x| {
                        (x.merge, x.sub, x.lead) = (3, 0, 0);
                        (x.beats_per_bar, x.sig) = (3, mw_core::TimeSig::new(9, 8));
                    });
                }
                let g0 = d.grid().expect("derived");
                d.number_bar(&g0, mw_core::RecBar(42), 43);
                self.ctrl.execute_or_toast(GridCmd::Derive(Box::new(d)));
                self.ctrl.history.clear();
                self.ctrl.toasts.clear();
                let g = self.ctrl.state.grid().expect("grid").clone();
                let (bar, view) = if scene == Scene::GridEditTapped {
                    (62, (58, 70))
                } else {
                    (42, (40, 47))
                };
                self.ctrl.seek(g.bar_start(mw_core::RecBar(bar)));
                self.view.center_on_bars = Some(view);
                self.ctrl.state.view.grid_edit_open = true;
            }
            Scene::Gridless => {
                let _ = self
                    .ctrl
                    .execute(mw_core::command::GridCmd::ReplaceGrid { grid: None });
                self.ctrl.history.clear();
                self.ctrl.toasts.clear();
                let hint = self.ctrl.no_grid_hint();
                self.ctrl.info(hint);
                self.ctrl.seek(SourceTime(74.0));
                self.view.center_on_secs = Some((60.0, 110.0));
            }
            Scene::StemMoves => {
                use mw_core::{StemMove, StemMoveCmd, TrackId};
                let title = Some(super::demo::DEMO_TITLE.to_owned());
                self.ctrl.install(super::demo::six_stem_session(), false, title);
                let mv = |from: &str, to: &str, start: f64, end: f64| {
                    StemMoveCmd::Add(StemMove {
                        from: TrackId::new(from),
                        to: TrackId::new(to),
                        start,
                        end,
                    })
                };
                self.ctrl.execute_or_toast(mv("guitar", "vocals", 83.4, 91.0));
                self.ctrl.execute_or_toast(mv("vocals", "other", 129.0, 139.0));
                self.tools.move_from = Some(TrackId::new("guitar"));
                run(self, "63-66");
                self.tools.tracks = true;
                self.view.center_on_bars = Some((55, 77));
            }
            Scene::ConsoleParts(dry, parts) => {
                use mw_core::command::MixerCmd;
                use mw_core::mixer::{Part, TrackId};
                let title = Some(super::demo::DEMO_TITLE.to_owned());
                self.ctrl.install(super::demo::six_stem_session(), false, title);
                if let Some(s) = self.ctrl.session.as_mut() {
                    s.autosave = false;
                }
                // With `MAATWERK_DEMO_MIDI` its strip too (the widest console of a real song).
                if let Some(p) = std::env::var_os("MAATWERK_DEMO_MIDI") {
                    self.ctrl.load_midi_file(PathBuf::from(p));
                }
                let v = || TrackId::new("vocals");
                let c = &mut self.ctrl;
                c.mixer(MixerCmd::SetDryOffered {
                    track: v(),
                    on: dry.is_some(),
                });
                c.mixer(MixerCmd::SetDry {
                    track: v(),
                    on: dry == Some(true),
                });
                c.mixer(MixerCmd::SetPartsShown {
                    track: v(),
                    on: parts.is_some(),
                });
                c.mixer(MixerCmd::SetPartsOpen {
                    track: v(),
                    open: parts == Some(true),
                });
                if dry.is_some() && parts.is_some() {
                    c.mixer(MixerCmd::SetPartGain {
                        track: v(),
                        part: Part::Backing,
                        db: -4.5,
                    });
                    c.mixer(MixerCmd::SetPartMute {
                        track: v(),
                        part: Part::Lead,
                        on: true,
                    });
                }
                run(self, "63-66");
                self.ctrl.run_action(Action::ClickToggle);
                self.ctrl.play_pause();
                self.view.center_on_bars = Some((55, 77));
            }
            Scene::EqPanel | Scene::EqConsole | Scene::EqSave => {
                use mw_core::command::{EqCmd, MixerCmd};
                use mw_core::mixer::{CutSlope, Eq, EqBand, EqTarget, TrackId};
                run(self, "63-66");
                self.ctrl.play_pause();
                self.view.center_on_bars = Some((55, 77));
                let band = |freq, gain, q| EqBand::Bell { freq, gain, q };
                let bass = Eq {
                    bypass: false,
                    bands: vec![
                        EqBand::LowCut {
                            freq: 45.0,
                            slope: CutSlope::Db24,
                        },
                        band(100.0, -3.0, 1.0),
                        band(800.0, 5.0, 1.4),
                        EqBand::HighShelf {
                            freq: 2500.0,
                            gain: 3.0,
                            q: 0.71,
                        },
                        EqBand::HighCut {
                            freq: 6000.0,
                            slope: CutSlope::Db12,
                        },
                    ],
                    extra: Default::default(),
                };
                let rest = Eq {
                    bands: vec![band(1500.0, 4.0, 0.8)],
                    ..Default::default()
                };
                for (id, eq) in [("bass", bass), ("other", rest)] {
                    if self.ctrl.state.project.tracks.iter().any(|t| t.id.as_str() == id) {
                        let target = EqTarget::Track(TrackId::new(id));
                        self.ctrl.execute_or_toast(EqCmd::LoadPreset { target, eq });
                    }
                }
                self.ctrl.mixer(MixerCmd::Solo {
                    track: TrackId::new("bass"),
                    on: true,
                });
                if scene == Scene::EqConsole {
                    let target = EqTarget::Track(TrackId::new("other"));
                    self.ctrl.execute_or_toast(EqCmd::SetBypass { target, on: true });
                    self.ctrl.set_master_db(-2.0);
                } else {
                    self.ctrl.open_eq(EqTarget::Track(TrackId::new("bass")));
                    self.eq.select(EqTarget::Track(TrackId::new("bass")), Some(2));
                    if scene == Scene::EqSave {
                        self.eq.open_save();
                    }
                }
            }
            Scene::Score => {
                if let Some(p) = std::env::var_os("MAATWERK_DEMO_SCORE") {
                    self.link_score(PathBuf::from(p));
                }
                self.view.center_on_bars = Some((50, 62));
            }
            Scene::Midi => {
                if let Some(p) = std::env::var_os("MAATWERK_DEMO_MIDI") {
                    self.ctrl.load_midi_file(PathBuf::from(p));
                }
                self.ctrl.edit_midi(|s| s.mode = crate::midi::Mode::Alternate);
                self.tools.midi = true;
                run(self, "63-66");
                self.ctrl.play_pause();
                self.view.center_on_bars = Some((55, 77));
            }
            Scene::Settings => self.settings_open = true,
            Scene::NameDialog => super::show::open_name_dialog(self),
            Scene::EmptyScoreConfirm => self.empty_score.confirm = true,
            Scene::Problem => super::support::open_problem(self),
            Scene::InstallAnalysis => {
                // The data folder only names the place in the text; the window's button is not pressed.
                self.ctrl.analysis.data = crate::analysis::setup::DataDir::from_env().ok();
                self.ctrl.analysis.confirm_open = true;
            }
            Scene::Update => {
                let (a, b, _) = crate::support::parse_version(crate::support::VERSION).unwrap_or_default();
                let version = format!("{a}.{}.0", b + 1);
                let repo = self
                    .support
                    .repo
                    .clone()
                    .unwrap_or_else(|| "voorbeeld/maatwerk".to_owned());
                self.support.offer = Some(crate::support::Release {
                    url: format!("https://github.com/{repo}/releases/tag/v{version}"),
                    version,
                });
            }
            Scene::SongList => self.show_view.open_list = true,
            Scene::ShowWindow => self.show_view.window = true,
            Scene::Package | Scene::PackageProgress => {
                self.show_view.window = true;
                if scene == Scene::Package {
                    super::package::open_make_dialog(self);
                } else {
                    let song =
                        (self.ctrl.show_entries().into_iter().nth(1)).map_or_else(String::new, |e| e.label());
                    self.ctrl.fake_package_task("Pakket maken", 0.42, &song);
                }
            }
            Scene::Notes | Scene::NotesLocked => {
                use mw_core::command::MarkerCmd;
                self.ctrl.set_song_notes(
                    "Bridge: maat 52 is een halve maat (2/4).\nIntro: hi-hat in triolen, piano speelt de shuffle.\n\
                     Solo vanaf het origineel overnemen, niet van de karaokeversie.",
                );
                let at = |app: &MaatwerkApp, bar: u32, s: f64| match app.ctrl.state.grid() {
                    Some(g) if (bar as usize) < g.bar_count() => {
                        mw_core::time::SourceTime(g.bar_start(mw_core::RecBar(bar)).0 + s)
                    }
                    _ => mw_core::time::SourceTime(f64::from(bar) * 2.0 + s),
                };
                for (bar, s, text) in [
                    (9, 0.0, "zang begint een tel vroeger"),
                    (52, 0.4, "gitaar dubbel?"),
                    (60, 0.0, "break: alles stil behalve drums"),
                    (77, 1.0, "blazers: unisono of terts?"),
                ] {
                    let at = at(self, bar, s);
                    let text = text.to_owned();
                    self.ctrl.execute_or_toast(MarkerCmd::Add { at, text });
                }
                self.ctrl.history.clear();
                self.view.center_on_bars = Some((44, 70));
                if scene == Scene::NotesLocked {
                    self.notes.demo_locked = true;
                    self.tools.notes = true;
                }
            }
            Scene::CommandField => {
                run(self, "61");
                self.view.center_on_bars = Some((55, 77));
                self.cmd_text = "chorus 2".to_owned();
                self.focus_cmd = true;
            }
        }
    }

    // ------------------------------------------------------------------------------------------ pieces

    fn banner(&mut self, ui: &mut Ui) {
        version_bar(self, ui);
        // A link's speed and mix, in force for now (web extras phase D).
        if let Some(text) = self.ctrl.web_link_notice() {
            Frame::new()
                .fill(theme::ACCENT_BG)
                .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
                .corner_radius(8)
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("Deze link zette: {text} —")).color(theme::ACCENT_SOFT))
                            .on_hover_text(
                                "Enkel voor nu: je eigen instellingen blijven bewaard, tenzij je zelf iets verandert.",
                            );
                        if ui
                            .button(LINK_RESTORE)
                            .on_hover_text("Terug naar je eigen snelheid en sporen")
                            .clicked()
                        {
                            self.ctrl.web_link_restore();
                        }
                    });
                });
            ui.add_space(6.0);
        }
        score::banner(self, ui);
        if self.ctrl.analysis_banner() {
            Frame::new()
                .fill(theme::SURFACE2)
                .stroke(Stroke::new(1.0, theme::BORDER2))
                .corner_radius(8)
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(self.ctrl.analysis_banner_text()).color(theme::TEXT))
                            .on_hover_text("Zonder analyse kun je het rooster ook met de hand zetten: Rooster… in het menu.");
                        if ui.button(super::controller::INSTALL_BUTTON).clicked() {
                            self.ctrl.analysis.confirm_open = true;
                        }
                        if ui.button("Niet nu").clicked() {
                            self.ctrl.dismiss_analysis_banner();
                        }
                    });
                });
            ui.add_space(6.0);
        }
        if self.ctrl.stems_waiting() {
            Frame::new()
                .fill(theme::ACCENT_BG)
                .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
                .corner_radius(8)
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} —", super::controller::STEMS_READY))
                                .color(theme::ACCENT_SOFT),
                        );
                        if ui.button("Nu laden").clicked() {
                            self.ctrl.load_waiting_stems();
                        }
                        ui.label(
                            RichText::new("(of vanzelf bij de volgende pauze; het afspelen hapert even)")
                                .color(theme::TEXT3),
                        );
                    });
                });
            ui.add_space(6.0);
        }
        if self.ctrl.pending_grid.is_none() {
            return;
        }
        Frame::new()
            .fill(theme::ACCENT_BG)
            .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Verfijnd rooster klaar — toepassen?").color(theme::ACCENT_SOFT));
                    if ui.button("Toepassen").clicked() {
                        self.ctrl.apply_pending_grid();
                    }
                    if ui.button("Nee, mijn rooster houden").clicked() {
                        self.ctrl.dismiss_pending_grid();
                    }
                    let undo = match keys::key_hint(&self.keymap, Action::Undo) {
                        Some(k) => format!("(ongedaan te maken met {k})"),
                        None => "(ongedaan te maken)".to_owned(),
                    };
                    ui.label(RichText::new(undo).color(theme::TEXT3));
                });
            });
        ui.add_space(6.0);
    }

    fn naming_popup(&mut self, ctx: &egui::Context) {
        let Some(n) = self.naming.as_mut() else { return };
        let pos = match self.geom {
            Some(g) => {
                let x = g.x(n.at.0).clamp(g.rect.left() + 4.0, g.rect.right() - 300.0);
                egui::pos2(x, g.sections.top())
            }
            None => egui::pos2(200.0, 200.0),
        };
        // Renaming: the section's own name is no suggestion.
        let mut sections = self.ctrl.state.project.sections.clone();
        if let Some(i) = n.rename
            && i < sections.len()
        {
            sections.remove(i);
        }
        let mut commit: Option<String> = None;
        let mut cancel = false;
        egui::Area::new(Id::unique("sectienaam"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(theme::BAR_BG)
                    .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
                    .show(ui, |ui| {
                        ui.set_width(280.0);
                        let title = if n.rename.is_some() {
                            "Sectie hernoemen"
                        } else {
                            "Nieuwe sectie"
                        };
                        let where_ = self.ctrl.state.position_info(n.at);
                        ui.label(RichText::new(format!("{title} · {where_}")).color(theme::TEXT3));
                        let id = Id::unique("sectienaam-veld");
                        let out = TextEdit::singleline(&mut n.text)
                            .id(id)
                            .hint_text("Verse 1, Chorus, …")
                            .desired_width(f32::INFINITY)
                            .lock_focus(true)
                            .show(ui);
                        let r = out.response.response;
                        if n.focus {
                            r.request_focus();
                            n.focus = false;
                        }
                        n.text.retain(|c| c != '\t');
                        let suggestions = section_name_suggestions(&sections, &n.text);
                        let (enter, esc, tab) = ui.input(|i| {
                            (
                                i.key_pressed(egui::Key::Enter),
                                i.key_pressed(egui::Key::Escape),
                                i.key_pressed(egui::Key::Tab),
                            )
                        });
                        if r.has_focus()
                            && tab
                            && let Some(s) = suggestions.first()
                        {
                            n.text = s.clone();
                            move_cursor_to_end(ui.ctx(), id, &n.text);
                        }
                        if enter && (r.has_focus() || r.lost_focus()) {
                            commit = Some(n.text.trim().to_owned());
                        }
                        if esc {
                            cancel = true;
                        }
                        ui.horizontal_wrapped(|ui| {
                            for s in suggestions.iter().take(8) {
                                if ui.small_button(s).clicked() {
                                    commit = Some(s.clone());
                                }
                            }
                        });
                        ui.label(
                            RichText::new("Enter = bewaren · Tab = eerste voorstel · Esc = annuleren")
                                .small()
                                .color(theme::TEXT_DIM),
                        );
                    });
            });
        if cancel {
            self.naming = None;
        } else if let Some(name) = commit {
            let n = self.naming.take().expect("naming open");
            let name = if name.is_empty() {
                format!("Sectie {}", self.ctrl.state.project.sections.len() + 1)
            } else {
                name
            };
            match n.rename {
                Some(index) => {
                    self.ctrl.execute_or_toast(SectionCmd::Rename { index, name });
                }
                None => {
                    self.ctrl.add_section(n.at, name);
                }
            }
        }
    }

    fn shortcuts_overlay(&mut self, ctx: &egui::Context) {
        if !self.ctrl.state.view.shortcuts_open {
            self.key_edit = keys::KeyEdit::default();
            return;
        }
        use super::overlay::OverlayRequest;
        let mut open = true;
        let size = super::overlay::size(ctx.content_rect());
        let global = self.global_rows();
        let r = theme::window("Sneltoetsen")
            .id(Id::unique("sneltoetsen"))
            .fixed_size(size)
            .anchor(Align2::CENTER_TOP, [0.0, super::overlay::top(ctx.content_rect())])
            .show(ctx, |ui| {
                theme::window_body(ui, "Sneltoetsen", Some(&mut open), |ui| {
                    super::overlay::shortcuts(
                        ui,
                        &self.keymap,
                        &mut self.key_edit,
                        size,
                        global.as_ref(),
                        self.support.repo.is_some(),
                        self.ctrl.is_web(),
                    )
                })
            });
        match r.and_then(|r| r.inner).flatten() {
            Some(OverlayRequest::Capture(a, i)) => {
                let again = self.key_edit.capture == Some((a, i));
                self.key_edit.capture = (!again).then_some((a, i));
                self.key_edit.note = None;
            }
            Some(OverlayRequest::Reset(a)) => self.reset_keys(a),
            Some(OverlayRequest::Global(a)) => self.global_ask(a),
            Some(OverlayRequest::Manual) => {
                if let Some(url) = super::support::manual_url(self) {
                    super::support::open_url(self, &url);
                }
            }
            None => {}
        }
        if !open {
            self.ctrl.state.view.shortcuts_open = false;
        }
    }

    fn loading_overlay(&mut self, ctx: &egui::Context) {
        let Some(p) = self.ctrl.load_progress() else {
            return;
        };
        // Modal (UI-3): the backdrop blocks the timeline, the console and the fields until the result is
        // installed; the keyboard transport (Space, ←/→, Enter) keeps working through the controller.
        egui::Modal::new(Id::unique("laden"))
            .frame(theme::window_frame())
            .show(ctx, |ui| {
                // Within a phone's width too (review of 0.7.0, phone #2).
                ui.set_width(theme::fit_w(ui.ctx(), 380.0));
                ui.add(egui::ProgressBar::new(p.fraction).show_percentage());
                ui.label(RichText::new(p.text).color(theme::TEXT3));
                // Not on a phone (after 0.7.0, part 2): no keyboard there.
                if !self.phone {
                    ui.label(
                        RichText::new("Afspelen en springen kan intussen met het toetsenbord.")
                            .small()
                            .color(theme::TEXT_DIM),
                    );
                }
                theme::window_title(ui, &p.title, None);
            });
    }

    /// Closing the window while a heavy analysis job runs (a separation, a re-run, a vocal extra) or a package task
    /// runs asks first: it stops the job (a first separation starts over the next time the song is opened; the
    /// others say where to start them again: `Controller::close_question`) or the package task (which cleans up
    /// its temp files before the window closes).
    fn close_guard(&mut self, ctx: &egui::Context) {
        let package = self.ctrl.package_progress();
        if ctx.input(|i| i.viewport().close_requested())
            && !self.close_confirmed
            && (self.ctrl.close_question().is_some() || package.is_some())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_asked = true;
        }
        if self.close_after_package && package.is_none() {
            self.close_after_package = false;
            self.close_confirmed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !self.close_asked || self.close_after_package {
            return;
        }
        let text = match (&package, self.ctrl.close_question()) {
            (Some(p), _) => format!(
                "{} is bezig ({:.0} %). Afsluiten stopt het; er blijft niets half achter.",
                p.title,
                (p.fraction * 100.0).floor()
            ),
            (None, Some(text)) => text,
            (None, None) => {
                // Done in the meantime: nothing to lose any more.
                self.close_asked = false;
                return;
            }
        };
        let (mut close, mut cancel, mut open) = (false, false, true);
        egui::Modal::new(Id::unique("afsluiten-tijdens-scheiden"))
            .frame(theme::window_frame())
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(text);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    close = ui.button("Afsluiten").clicked();
                    cancel = ui.button("Annuleren").clicked();
                });
                theme::window_title(ui, "Maatwerk afsluiten", Some(&mut open));
            });
        cancel |= !open;
        if close && package.is_some() {
            // Stop it; the window closes once the task has cleaned up.
            self.ctrl.stop_package_task();
            self.close_asked = false;
            self.close_after_package = true;
        } else if close {
            self.close_confirmed = true;
            self.close_asked = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if cancel {
            self.close_asked = false;
        }
    }

    /// The toasts at the top right of the drag zone: the sticky ones first, in their own area that takes clicks (an
    /// error goes with a click, it shows a ×; a toast with a folder has "Toon in map" and "Sluiten"), then the info
    /// toasts, which let clicks through (they go by themselves). Above them the update card (`ui::support`).
    fn toasts(&mut self, ctx: &egui::Context) {
        let top_right = match self.geom.filter(|_| self.ctrl.has_session()) {
            Some(g) => egui::pos2(g.drag.right() - 12.0, g.drag.top() + 12.0),
            None => ctx.content_rect().right_top() + egui::vec2(-16.0, 76.0),
        };
        // The update card first (phase 4a step 4), the toasts below it.
        let mut y = super::support::update_card(self, ctx, top_right);
        if self.ctrl.toasts.is_empty() {
            return;
        }
        let (mut gone, mut shown): (Option<usize>, Option<usize>) = (None, None);
        // Sticky first (errors and toasts with a folder: they take clicks), then the passing ones.
        for sticky in [true, false] {
            if !self.ctrl.toasts.iter().any(|t| t.lifetime().is_none() == sticky) {
                continue;
            }
            let area = egui::Area::new(Id::unique(("meldingen", sticky)))
                .order(egui::Order::Tooltip)
                .pivot(Align2::RIGHT_TOP)
                .fixed_pos(egui::pos2(top_right.x, y))
                .interactable(sticky)
                .show(ctx, |ui| {
                    // A phone's screen is narrower (after 0.7.0, part 2): the toast wraps within it.
                    ui.set_max_width(460.0f32.min(top_right.x - 12.0));
                    let toasts = self.ctrl.toasts.iter().enumerate();
                    for (i, t) in toasts.filter(|(_, t)| t.lifetime().is_none() == sticky) {
                        let (fill, border, color) = match t.kind {
                            ToastKind::Info => (theme::SURFACE2, theme::BORDER2, theme::TEXT),
                            ToastKind::Error => (theme::ERROR_BG, theme::MUTE, theme::ERROR),
                        };
                        // An error goes with a click anywhere on it (its ×); a folder toast has its buttons.
                        let click_away = sticky && t.folder.is_none();
                        let frame = Frame::new()
                            .fill(fill)
                            .stroke(Stroke::new(1.0, border))
                            .corner_radius(8)
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal_top(|ui| {
                                    let w = ui.available_width() - 18.0;
                                    ui.scope(|ui| {
                                        ui.set_max_width(w);
                                        ui.add(egui::Label::new(RichText::new(&t.text).color(color)).wrap());
                                    });
                                    if click_away {
                                        ui.label(RichText::new("×").color(color));
                                    }
                                });
                                if t.folder.is_some() {
                                    ui.horizontal(|ui| {
                                        if ui.button(super::package::SHOW_FOLDER).clicked() {
                                            shown = Some(i);
                                        }
                                        if ui.button("Sluiten").clicked() {
                                            gone = Some(i);
                                        }
                                    });
                                }
                            });
                        if click_away {
                            let r = ui.interact(
                                frame.response.rect,
                                Id::unique(("melding", i)),
                                egui::Sense::click(),
                            );
                            r.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, TOAST_CLOSE)
                            });
                            if r.clicked() {
                                gone = Some(i);
                            }
                        }
                        ui.add_space(4.0);
                    }
                });
            y = area.response.rect.bottom();
        }
        if let Some(i) = shown
            && let Some(dir) = self.ctrl.toasts.get(i).and_then(|t| t.folder.clone())
        {
            self.ctrl.toasts.remove(i);
            if let Err(e) = super::package::show_folder(&dir) {
                self.ctrl.error(format!("Kan de map niet tonen: {e}"));
            }
        } else if let Some(i) = gone {
            self.ctrl.toasts.remove(i);
        }
    }
}

/// Accessible name of an error toast's click target (a click takes it away).
pub const TOAST_CLOSE: &str = "Foutmelding wegklikken";

/// Moves a text field's cursor to the end of `text`.
pub(super) fn move_cursor_to_end(ctx: &egui::Context, id: Id, text: &str) {
    if let Some(mut s) = TextEdit::load_state(ctx, id) {
        let c = egui::text::CCursor::new(text.chars().count());
        s.cursor.set_char_range(Some(egui::text::CCursorRange::one(c)));
        s.store(ctx, id);
    }
}

/// How far an arrow key scrolls the `?` overlay's list.
const OVERLAY_LINE: f32 = 28.0;
/// While stopped, falling meters are redrawn this often (s).
pub const METER_FALL_S: f64 = 1.0 / 15.0;

/// Vertical inner margins of the central panel (top + bottom), and its margin left and right.
const CENTRAL_MARGIN_Y: f32 = 16.0;
const CENTRAL_MARGIN_X: f32 = 16.0;
/// Height of one banner (refined grid, analysis installation): frame + spacing.
const BANNER_H: f32 = 44.0;

/// The link notice's button (web extras phase D).
pub const LINK_RESTORE: &str = "Terugzetten";
/// The version bar's button (web extras phase D).
pub const RELOAD: &str = "Herladen";

/// The browser version's quiet bar when the server has a newer version of the app (web extras phase D) or a new
/// package of the show (after 0.7.0, part 3): "Herladen" saves and reloads the page.
pub fn version_bar(app: &mut MaatwerkApp, ui: &mut Ui) {
    let Some(text) = app.ctrl.web_reload_bar() else {
        return;
    };
    Frame::new()
        .fill(theme::SURFACE2)
        .stroke(Stroke::new(1.0, theme::BORDER2))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).color(theme::TEXT));
                if ui
                    .button(RELOAD)
                    .on_hover_text("Je wijzigingen worden eerst bewaard")
                    .clicked()
                {
                    app.ctrl.web_page(super::controller::PageRequest::Reload);
                }
            });
        });
    ui.add_space(6.0);
}

/// No desktop surfaces without unix (B3; `ui::remote` has the real ones).
#[cfg(not(unix))]
impl MaatwerkApp {
    /// No global shortcuts here.
    pub fn global_rows(&self) -> Option<super::overlay::GlobalRows> {
        None
    }

    /// No global shortcuts here.
    pub fn global_ask(&mut self, _ask: super::overlay::GlobalAsk) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_demo_scene_never_autosaves() {
        // MAATWERK_DEMO_SCENE on a real file edits the song: that must not reach the project file.
        let engine = super::super::engine::FakeEngine::new();
        let ctrl = Controller::new(Box::new(engine), super::super::engine::EngineKind::Fake);
        let mut app = MaatwerkApp::new(ctrl);
        app.open_demo();
        app.ctrl.session.as_mut().unwrap().autosave = true;
        app.apply_scene(Scene::EqPanel);
        assert!(!app.ctrl.session.as_ref().unwrap().autosave);
        assert!(app.ctrl.state.view.eq_open, "the scene was applied");
    }
}
