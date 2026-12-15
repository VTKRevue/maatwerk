//! Main-window side of the IPC (DESIGN §7.2, §8): single instance, requests from the socket, the mini-window
//! process, and the [`MiniStatus`] it shows.
//!
//! Requests run on the UI thread exactly like their keyboard counterparts ([`Controller::run_request`]). The
//! mini window is a child process (`maatwerk --mini`); `view.mini_open` follows it: `Ctrl+M` starts it or kills
//! it, and closing it by hand clears the flag. The flag is app state: it survives opening another song and is
//! remembered in `settings.toml` (`mini_open`), so the mini window comes back at the next start.
//!
//! The desktop surfaces (B3: media keys over MPRIS, global shortcuts over the portal; [`crate::control::Desktop`])
//! hand the same requests into the same queue; the main window publishes the media widget's status and shows the
//! shortcuts. A media key or shortcut that waited longer than the age rule (the main window drew no frames:
//! minimised or covered) is dropped, and the next frame says so.

use std::path::Path;
use std::process::Child;

use mw_core::Command;
use mw_core::command::{LoopCmd, TransportCmd};
use mw_core::state::ProjectState;
use mw_core::time::SourceTime;

use super::app::MaatwerkApp;
use super::controller::{Controller, UiEffect};
use super::overlay::{GlobalAsk, GlobalRows};
use super::theme;
use super::topbar::loop_label;
use crate::control::mpris::{MprisState, PlayerStatus};
use crate::control::portal::{KeysStatus, SHORTCUTS};
use crate::control::protocol::{MiniBar, MiniLoop, MiniSection, MiniStatus, MiniTrack};
use crate::control::{self, Bind, Request, Requests, Server};

/// Bars shown in the mini timeline when the playhead is in no section.
const BARS_WITHOUT_SECTION: i64 = 8;
/// Seconds shown when gridless and in no section.
const SECS_WITHOUT_GRID: f64 = 20.0;
/// While a mini window listens, the main window draws (and publishes) at least this often, so the mini window
/// can tell an idle main window from one without frames (minimised).
const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(1);

/// What a media key or global shortcut that came in too late gets (it was dropped).
pub const DROPPED_DESKTOP: &str =
    "Mediatoets kwam binnen terwijl het venster niet zichtbaar was (geminimaliseerd?)";

/// What [`claim`] decided.
#[derive(Debug)]
pub enum Claim {
    /// Another instance runs and got the file: exit.
    Forwarded,
    /// Another instance runs and refused (Dutch): exit with this error.
    Refused(String),
    /// This is the instance (`None`: no IPC, e.g. the socket could not be made).
    Serve(Option<Server>),
}

/// Single instance (DESIGN §8): become the server, or hand `file` to the running instance.
pub fn claim(file: Option<&Path>) -> Claim {
    let path = control::socket_path();
    match Server::bind(&path) {
        Ok(Bind::Server(s)) => Claim::Serve(Some(s)),
        Ok(Bind::Running(stream)) => match control::forward(stream, file) {
            Ok(None) => {
                match file {
                    Some(f) => eprintln!("Maatwerk draait al: {} wordt daar geopend.", f.display()),
                    None => eprintln!("Maatwerk draait al."),
                }
                Claim::Forwarded
            }
            Ok(Some(refusal)) => Claim::Refused(format!("Maatwerk draait al, maar weigerde: {refusal}")),
            Err(e) => {
                tracing::warn!("doorgeven aan de draaiende Maatwerk mislukt: {e}");
                Claim::Serve(None)
            }
        },
        Err(e) => {
            tracing::warn!("IPC-socket {} niet beschikbaar: {e}", path.display());
            Claim::Serve(None)
        }
    }
}

/// The IPC server plus the mini-window process.
#[derive(Debug)]
pub struct Remote {
    server: Server,
    mini: Option<Child>,
    /// Starts the mini-window process (tests start something harmless instead).
    pub(super) spawn: fn() -> std::io::Result<Child>,
    waker_set: bool,
    /// Frames published ([`MiniStatus::seq`]).
    published: u64,
}

impl Remote {
    /// Wraps a bound server.
    pub fn new(server: Server) -> Self {
        Remote {
            server,
            mini: None,
            spawn: || spawn_self(&["--mini"]),
            waker_set: false,
            published: 0,
        }
    }

    /// The way in for the desktop surfaces ([`control::Desktop`]).
    pub fn requests(&self) -> Requests {
        self.server.requests()
    }

    /// Process id of the running mini window (tests, diagnostics report).
    pub fn mini_pid(&self) -> Option<u32> {
        self.mini.as_ref().map(Child::id)
    }

    /// A mini window is connected.
    #[cfg(test)]
    pub fn wants_status(&self) -> bool {
        self.server.wants_status()
    }
}

impl Drop for Remote {
    /// The main window closes: so does the mini window.
    fn drop(&mut self) {
        if let Some(mut c) = self.mini.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl MaatwerkApp {
    /// Once per frame, before the widgets: run the requests of the socket, the media keys and the global
    /// shortcuts, and keep the mini window in step with `view.mini_open`.
    pub(super) fn poll_remote(&mut self, ctx: &egui::Context) {
        let Some(r) = self.remote.as_mut() else {
            if self.ctrl.state.view.mini_open {
                self.ctrl.state.view.mini_open = false;
                self.ctrl.info("Het mini-venster is hier niet beschikbaar.");
            }
            return;
        };
        if !r.waker_set
            && let Some(w) = &self.ctrl.waker
        {
            r.server.set_waker(w.clone());
            r.waker_set = true;
        }
        while let Some(req) = self.remote.as_ref().and_then(|r| r.server.try_recv()) {
            if let Request::Open(_) = req {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            let fx = self.ctrl.run_request(req);
            self.apply_effect(fx);
        }
        if self
            .remote
            .as_ref()
            .is_some_and(|r| r.server.take_dropped_desktop())
        {
            self.ctrl.info(DROPPED_DESKTOP);
        }
        self.sync_mini();
    }

    /// At the end of the frame (after the widgets changed things): publish the status if someone listens,
    /// counting the frames ([`MiniStatus::seq`]), and draw again within [`HEARTBEAT`].
    pub(super) fn publish_remote(&mut self, ctx: &egui::Context) {
        if let Some(r) = &mut self.remote
            && r.server.wants_status()
        {
            r.published += 1;
            r.server.publish(MiniStatus {
                seq: r.published,
                ..self.ctrl.mini_status()
            });
            ctx.request_repaint_after(HEARTBEAT);
        }
    }

    /// Starts or kills the mini window to match `view.mini_open`; a mini window that exited (closed by hand)
    /// clears the flag. The flag goes to `settings.toml`.
    fn sync_mini(&mut self) {
        let Some(r) = self.remote.as_mut() else { return };
        if let Some(c) = &mut r.mini
            && !matches!(c.try_wait(), Ok(None))
        {
            r.mini = None;
            self.ctrl.state.view.mini_open = false;
        }
        match (self.ctrl.state.view.mini_open, &mut r.mini) {
            (true, None) => match (r.spawn)() {
                Ok(c) => r.mini = Some(c),
                Err(e) => {
                    self.ctrl.state.view.mini_open = false;
                    self.ctrl.error(format!("Mini-venster kon niet starten: {e}"));
                }
            },
            (false, Some(c)) => {
                let _ = c.kill();
                let _ = c.wait();
                r.mini = None;
            }
            _ => {}
        }
        if self.ctrl.settings.mini_open != self.ctrl.state.view.mini_open {
            self.ctrl.settings.mini_open = self.ctrl.state.view.mini_open;
            self.settings_dirty = true;
        }
    }
}

impl MaatwerkApp {
    /// Once per frame, before the widgets: follow the portal's status (B3; its requests come through
    /// [`MaatwerkApp::poll_remote`]). A binding the user confirmed turns the setting on, one he refused turns it
    /// off (no dialog at every start); the first failed request of the session is said.
    pub(super) fn poll_desktop(&mut self) {
        let Some(d) = &mut self.desktop else { return };
        let failure = d.failure();
        let want = match d.changed() {
            Some(KeysStatus::Active(_)) => Some(true),
            Some(KeysStatus::Refused) => {
                self.ctrl.info(
                    "Globale sneltoetsen geweigerd. Opnieuw aanvinken kan in Instellingen of in het overzicht (?).",
                );
                Some(false)
            }
            _ => None,
        };
        if let Some(e) = failure {
            self.ctrl.error(format!("Globale sneltoetsen: {e}"));
        }
        if let Some(on) = want
            && self.ctrl.settings.global_shortcuts != on
        {
            self.ctrl.settings.global_shortcuts = on;
            self.settings_dirty = true;
        }
    }

    /// At the end of the frame: what the media widget shows (a compare under a mutex; the MPRIS thread signals
    /// only changes).
    pub(super) fn publish_desktop(&self) {
        if let Some(d) = &self.desktop {
            d.mpris.publish(self.ctrl.player_status());
        }
    }

    /// The global shortcuts section of the `?` overlay and the settings; `None` without a desktop (tests).
    pub fn global_rows(&self) -> Option<GlobalRows> {
        let d = self.desktop.as_ref()?;
        let st = d.shortcuts.status();
        let rows = SHORTCUTS
            .iter()
            .map(|s| {
                let (keys, bound) = st.key_of(s);
                (keys, theme::printable(&s.action.label()), bound)
            })
            .collect();
        let media = match d.mpris.state() {
            MprisState::Active(_) => "Mediatoetsen: afspelen/pauze; vorige = terug naar het begin van de loop; \
                                      volgende = de loop een maat verder. Werkt ze niet? Speel dan eerst iets af in \
                                      Maatwerk: het bureaublad stuurt ze naar de speler die het laatst actief was."
                .to_owned(),
            MprisState::Starting => "Mediatoetsen: bezig met verbinden…".to_owned(),
            MprisState::Unavailable(_) => {
                "Mediatoetsen: niet beschikbaar (geen sessiebus).".to_owned()
            }
        };
        Some(GlobalRows {
            status: st.status_text(),
            rows,
            on: self.ctrl.settings.global_shortcuts,
            available: !matches!(st, KeysStatus::Unavailable(_)),
            can_change: matches!(st, KeysStatus::Active(_)),
            media,
        })
    }

    /// The global shortcuts' checkbox and button: use them (ask the portal; GNOME shows its dialog the first
    /// time) or not (release them), or open GNOME's dialog to change the keys.
    pub fn global_ask(&mut self, ask: GlobalAsk) {
        let Some(d) = &self.desktop else {
            self.ctrl.info("Globale sneltoetsen zijn hier niet beschikbaar.");
            return;
        };
        match ask {
            GlobalAsk::Use(on) => {
                if on {
                    d.shortcuts.bind();
                } else {
                    d.shortcuts.release();
                }
                self.ctrl.settings.global_shortcuts = on;
                self.settings_dirty = true;
            }
            GlobalAsk::Change => d.shortcuts.change(),
        }
    }
}

/// Starts this program again with `args`. On Linux through `/proc/self/exe`, which still works after the
/// binary was replaced on disk (an update while Maatwerk runs); else, or if that fails, the current path.
pub fn spawn_self(args: &[&str]) -> std::io::Result<Child> {
    let run = |exe: &Path| std::process::Command::new(exe).args(args).spawn();
    #[cfg(target_os = "linux")]
    if let Ok(c) = run(Path::new("/proc/self/exe")) {
        return Ok(c);
    }
    run(&std::env::current_exe()?)
}

impl Controller {
    /// Runs an IPC request with the same effect as the keyboard or a timeline gesture: `loop.set` and
    /// `transport.seek` are snapped with the snap setting, like a drag or click on the timeline.
    pub fn run_request(&mut self, req: Request) -> UiEffect {
        match req {
            Request::Action(a) => self.run_action(a),
            Request::Cmd(_) if !self.has_session() => {
                self.info("Open eerst een nummer.");
                UiEffect::None
            }
            Request::Cmd(c) => {
                let c = snapped(&self.state, *c);
                self.execute_or_toast(c);
                UiEffect::None
            }
            Request::Open(p) => {
                self.open_path(p);
                UiEffect::None
            }
        }
    }

    /// What the media widget (MPRIS) shows: the song, playing or not, and the bar at the playhead.
    pub fn player_status(&self) -> PlayerStatus {
        let Some(session) = &self.session else {
            return PlayerStatus::default();
        };
        let bar = self.state.position_info(self.playhead()).bar.map(|b| {
            if b.number.is_some() {
                format!("maat {b}")
            } else {
                b.to_string()
            }
        });
        PlayerStatus {
            playing: self.playing(),
            title: Some(session.title.clone()),
            bar,
        }
    }

    /// What the mini window shows.
    pub fn mini_status(&self) -> MiniStatus {
        let st = &self.state;
        let speed = st.project.playback.speed;
        let Some(song) = self.song_label() else {
            return MiniStatus {
                speed,
                message: self.toasts.last().map(|t| t.text.clone()),
                ..MiniStatus::default()
            };
        };
        let ph = self.playhead();
        let p = st.position_info(ph);
        let section = p.section.and_then(|i| {
            let s = st.project.sections.get(i)?;
            Some(MiniSection {
                name: s.name.clone(),
                start: s.at.0,
                end: st.section_end(i)?.0,
                color: s.color.clone(),
            })
        });
        let range = match (&section, st.grid()) {
            (Some(s), Some(g)) => {
                // One bar of context on each side (inside the song), so the section's edges show.
                let bar_at = |t: f64| g.bar_index_at_coord(g.beat_coord(SourceTime(t)));
                let before = g.bar_line_time(bar_at(s.start - 1e-6)).0;
                let after = g.bar_line_time(bar_at(s.end + 1e-6) + 1).0;
                let end = st.song_end().map_or(after, |e| e.0);
                (before.clamp(0.0, s.start), after.clamp(s.end, end.max(s.end)))
            }
            (Some(s), None) => (s.start, s.end),
            (None, Some(g)) => {
                let j = g.bar_index_at_coord(g.beat_coord(ph));
                let j0 = j.div_euclid(BARS_WITHOUT_SECTION) * BARS_WITHOUT_SECTION;
                (
                    g.bar_line_time(j0).0,
                    g.bar_line_time(j0 + BARS_WITHOUT_SECTION).0,
                )
            }
            (None, None) => {
                let a = (ph.0 / SECS_WITHOUT_GRID).floor() * SECS_WITHOUT_GRID;
                (a, a + SECS_WITHOUT_GRID)
            }
        };
        let (mut bars, mut beats) = (Vec::new(), Vec::new());
        if let Some(g) = st.grid() {
            for b in g.beats_in(SourceTime(range.0), SourceTime(range.1 + 1e-3)) {
                if b.is_downbeat() {
                    let label = st
                        .bar_label(b.bar)
                        .and_then(|l| l.number)
                        .map(|n| n.to_string())
                        .unwrap_or_default();
                    bars.push(MiniBar { at: b.time.0, label });
                } else {
                    beats.push(b.time.0);
                }
            }
        }
        let heard = self.tracks_heard();
        let tracks = self
            .mixer_tracks()
            .into_iter()
            .take(9)
            .enumerate()
            .map(|(k, t)| MiniTrack {
                slot: k as u8 + 1,
                name: t.display_name().to_owned(),
                audible: st
                    .project
                    .tracks
                    .iter()
                    .position(|x| x.id == t.id)
                    .is_some_and(|i| heard[i]),
                mute: t.mute,
                solo: t.soloed(),
            })
            .collect();
        MiniStatus {
            song: Some(song),
            playing: self.playing(),
            time: ph.0,
            bar: p.bar.map(|b| b.to_string()),
            beat: p.beat,
            section,
            range,
            bars,
            beats,
            snap: st.project.playback.snap,
            active_loop: st.active_loop.as_ref().map(|l| MiniLoop {
                start: l.start.0,
                end: l.end.0,
                on: st.loop_enabled,
                label: loop_label(st, l.start, l.end),
            }),
            speed,
            click: st.project.playback.click.on,
            grid: st.grid().is_some(),
            tracks,
            message: self.toasts.last().map(|t| t.text.clone()),
            seq: 0, // set when published
        }
    }
}

/// `loop.set` and `transport.seek` from outside land on the snap grid, like the timeline's drag and click.
fn snapped(st: &ProjectState, c: Command) -> Command {
    let sn = |t: SourceTime| st.snap_default(t);
    match c {
        Command::Loop(LoopCmd::Set { start, end }) => {
            let (a, b) = (sn(start), sn(end));
            let (start, end) = if a <= b { (a, b) } else { (b, a) };
            Command::Loop(LoopCmd::Set { start, end })
        }
        Command::Transport(TransportCmd::Seek { to }) => {
            Command::Transport(TransportCmd::Seek { to: sn(to) })
        }
        other => other,
    }
}
