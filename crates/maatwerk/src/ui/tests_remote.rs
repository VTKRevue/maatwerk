//! IPC glue (DESIGN §7.4 "same actions everywhere"): a request over a real socket has the same effect as the
//! key in the main window, and the [`MiniStatus`] of the demo song.

use std::time::{Duration, Instant};

use egui::Modifiers;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mw_core::command::{LoopCmd, MixerCmd, TransportCmd};
use mw_core::mixer::TrackId;
use mw_core::time::{Snap, SourceTime};
use mw_core::{Action, Command, MusicalPos, RecBar};

use super::app::MaatwerkApp;
use super::overlay::{GLOBAL_CHANGE, GLOBAL_USE};
use super::remote::Remote;
use super::test_support::{fake_app, harness, setup, temp_dir};
use crate::control::mpris::{BUS_NAME, Mpris, PlayerStatus};
use crate::control::portal::{Bound, Cmd, GlobalKeys, KeysStatus, SHORTCUTS, request_of};
use crate::control::protocol::{ClientMsg, MiniStatus, Role, ServerMsg};
use crate::control::{Bind, Bus, Client, Desktop, Request, Requests, Server};

/// A main window with the demo song.
fn demo() -> Harness<'static, MaatwerkApp> {
    setup().h
}

/// A main window with an IPC server on a temp socket, and a connected client.
struct Remoted {
    h: Harness<'static, MaatwerkApp>,
    client: Client,
    _dir: tempfile::TempDir,
}

fn remoted() -> Remoted {
    let dir = temp_dir("ipc");
    let sock = dir.path().join("mw.sock");
    let Bind::Server(server) = Server::bind(&sock).unwrap() else {
        panic!("fresh socket")
    };
    let (mut a, ..) = fake_app();
    a.open_demo();
    a.remote = Some(Remote::new(server));
    let client = Client::connect(&sock, Role::Ctl).unwrap();
    Remoted {
        h: harness(a, 1600.0, 1000.0),
        client,
        _dir: dir,
    }
}

/// What the user sees of the state (the mini status covers transport, loop, mixer, speed, click).
fn seen(app: &MaatwerkApp) -> (MiniStatus, mw_core::Project) {
    let mut st = app.ctrl.mini_status();
    st.message = None; // toasts carry timestamps of their own frame
    (st, app.ctrl.state.project.clone())
}

#[test]
fn socket_requests_do_what_the_keys_do() {
    let mut keys = demo();
    let mut r = remoted();
    let steps = [
        (egui::Key::ArrowRight, Modifiers::NONE, Action::BarNext),
        (egui::Key::ArrowRight, Modifiers::CTRL, Action::SectionNext),
        (egui::Key::L, Modifiers::NONE, Action::LoopToggle),
        (egui::Key::CloseBracket, Modifiers::NONE, Action::LoopShiftNext),
        (egui::Key::CloseBracket, Modifiers::CTRL, Action::LoopEndLonger),
        (egui::Key::ArrowDown, Modifiers::NONE, Action::SpeedDown),
        (egui::Key::K, Modifiers::NONE, Action::ClickToggle),
        (egui::Key::Num2, Modifiers::CTRL, Action::MuteSlot(2)),
        (egui::Key::Num3, Modifiers::ALT, Action::SoloSlot(3)),
        (egui::Key::O, Modifiers::NONE, Action::OriginalAb),
        (egui::Key::Num0, Modifiers::ALT, Action::MixClear),
        (egui::Key::Space, Modifiers::NONE, Action::PlayPause),
        (egui::Key::Space, Modifiers::NONE, Action::PlayPause),
    ];
    for (key, m, action) in steps {
        keys.key_press_modifiers(m, key);
        keys.run_steps(2);
        r.client.send(&ClientMsg::Action(action)).unwrap();
        let want = seen(keys.state());
        let t0 = Instant::now();
        while seen(r.h.state()) != want {
            assert!(
                t0.elapsed() < Duration::from_secs(3),
                "{action}: {:?}",
                seen(r.h.state()).0
            );
            r.h.run_steps(1);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    assert!(keys.state().ctrl.mini_status().active_loop.is_some());
}

#[test]
fn commands_from_outside_snap_like_the_timeline() {
    let mut r = remoted();
    let g = r.h.state().ctrl.state.grid().unwrap().clone();
    let (a, b) = (g.bar_start(RecBar(63)), g.bar_start(RecBar(67)));
    let send = |r: &mut Remoted, c: Command| {
        r.client.send(&ClientMsg::Cmd(Box::new(c))).unwrap();
    };
    // Reversed and a little off the lines.
    send(
        &mut r,
        Command::Loop(LoopCmd::Set {
            start: b + 0.05,
            end: a - 0.05,
        }),
    );
    let t0 = Instant::now();
    while r.h.state().ctrl.state.active_loop.is_none() {
        assert!(t0.elapsed() < Duration::from_secs(3));
        r.h.run_steps(1);
    }
    let snap = r.h.state().ctrl.state.project.playback.snap;
    let l = r.h.state().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (g.snap(a, snap), g.snap(b, snap)));
    assert_ne!(snap, Snap::Off);

    let beat = g.time(MusicalPos::at_beat(RecBar(70), 2)).unwrap();
    send(&mut r, Command::Transport(TransportCmd::Seek { to: beat + 0.03 }));
    // A mixer command passes unchanged.
    send(
        &mut r,
        Command::Mixer(MixerCmd::Mute {
            track: TrackId::new("bass"),
            on: true,
        }),
    );
    let t0 = Instant::now();
    loop {
        let st = &r.h.state().ctrl.state;
        if st
            .project
            .tracks
            .iter()
            .any(|t| t.id.as_str() == "bass" && t.mute)
        {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(3));
        r.h.run_steps(1);
    }
    assert_eq!(r.h.state().ctrl.playhead(), g.snap(beat + 0.03, snap));
}

#[test]
fn without_a_song_commands_are_refused_and_actions_hint() {
    let mut c = fake_app().0.ctrl;
    c.run_request(Request::Cmd(Box::new(Command::Transport(TransportCmd::Seek {
        to: SourceTime(5.0),
    }))));
    c.run_request(Request::Action(Action::BarNext));
    let st = c.mini_status();
    assert_eq!(st.song, None);
    assert_eq!(st.message.as_deref(), Some("Open eerst een nummer."));
    // The mini window itself can be toggled without a song.
    c.run_request(Request::Action(Action::ViewMini));
    assert!(c.state.view.mini_open);
}

#[test]
fn mini_status_of_the_demo_song() {
    let mut h = demo();
    let run = |h: &mut Harness<'static, MaatwerkApp>, s: &str| {
        h.state_mut().ctrl.run_cmdbar(s).unwrap();
        h.run_steps(1);
    };
    run(&mut h, "63-66");
    run(&mut h, "70%");
    let c = &mut h.state_mut().ctrl;
    c.run_action(Action::ClickToggle);
    c.mixer(MixerCmd::Solo {
        track: TrackId::new("bass"),
        on: true,
    });
    let g = c.state.grid().unwrap().clone();
    c.seek(g.time(MusicalPos::at_beat(RecBar(63), 1)).unwrap());
    h.run_steps(2);

    let st = h.state().ctrl.mini_status();
    assert_eq!(st.song.as_deref(), Some("Demonummer"));
    assert_eq!((st.bar.as_deref(), st.beat), (Some("63"), Some(2)));
    let sec = st.section.clone().unwrap();
    assert_eq!(sec.name, "Chorus 2");
    let (s61, s69) = (g.bar_start(RecBar(61)).0, g.bar_start(RecBar(69)).0);
    assert_eq!((sec.start, sec.end), (s61, s69));
    // One bar of context on each side.
    let (s60, s70) = (g.bar_start(RecBar(60)).0, g.bar_start(RecBar(70)).0);
    assert_eq!(st.range, (s60, s70));
    let labels: Vec<&str> = st.bars.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(
        labels,
        ["60", "61", "62", "63", "64", "65", "66", "67", "68", "69", "70"]
    );
    assert_eq!(st.beats.len(), 10 * 3);
    let l = st.active_loop.clone().unwrap();
    assert!(l.on);
    assert_eq!(l.label, "63–66");
    assert!((st.speed - 0.7).abs() < 1e-9);
    assert!(st.click && st.grid && !st.playing);
    let tracks: Vec<(u8, &str, bool, bool)> = st
        .tracks
        .iter()
        .map(|t| (t.slot, t.name.as_str(), t.audible, t.solo))
        .collect();
    assert_eq!(
        tracks,
        [
            (1, "Zang", false, false),
            (2, "Drums", false, false),
            (3, "Bas", true, true),
            (4, "Rest", false, false)
        ]
    );
    // Round trip through JSON keeps everything.
    let line = crate::control::protocol::line(&st);
    assert_eq!(crate::control::protocol::parse::<MiniStatus>(&line).unwrap(), st);
}

#[test]
fn ctrl_m_without_ipc_explains() {
    let mut h = demo();
    h.key_press_modifiers(Modifiers::CTRL, egui::Key::M);
    h.run_steps(2);
    let c = &h.state().ctrl;
    assert!(!c.state.view.mini_open);
    assert!(
        c.toasts.iter().any(|t| t.text.contains("mini-venster")),
        "{:?}",
        c.toasts
    );
}

/// The mini window's process: something harmless that runs until it is killed.
fn fake_mini() -> std::io::Result<std::process::Child> {
    std::process::Command::new("sleep").arg("600").spawn()
}

fn mini_pid(h: &Harness<'static, MaatwerkApp>) -> Option<u32> {
    h.state().remote.as_ref().unwrap().mini_pid()
}

/// Running (a reaped process has no `/proc` entry any more).
fn alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

fn saved_mini_open(dir: &std::path::Path) -> bool {
    crate::settings::Settings::load(dir).0.mini_open
}

#[test]
fn the_mini_window_follows_ctrl_m_and_survives_a_song_switch() {
    let mut r = remoted();
    let dir = r._dir.path().to_owned();
    let app = r.h.state_mut();
    app.remote.as_mut().unwrap().spawn = fake_mini;
    app.config_dir = Some(dir.clone());
    let ctrl_m = |h: &mut Harness<'static, MaatwerkApp>| {
        h.key_press_modifiers(Modifiers::CTRL, egui::Key::M);
        h.run_steps(2);
    };
    // On, off, on: a new process each time, the old one killed and reaped; settings.toml follows.
    ctrl_m(&mut r.h);
    let first = mini_pid(&r.h).expect("started");
    assert!(alive(first) && saved_mini_open(&dir));
    ctrl_m(&mut r.h);
    assert_eq!(mini_pid(&r.h), None);
    assert!(!alive(first) && !saved_mini_open(&dir));
    ctrl_m(&mut r.h);
    let second = mini_pid(&r.h).expect("started again");
    assert_ne!(first, second);
    assert!(saved_mini_open(&dir));
    // Another song: the same mini window stays.
    r.h.state_mut().open_demo();
    r.h.run_steps(2);
    assert!(r.h.state().ctrl.state.view.mini_open);
    assert_eq!(mini_pid(&r.h), Some(second));
    // Closed by hand: the flag clears (and is saved), nothing restarts it.
    std::process::Command::new("kill")
        .arg(second.to_string())
        .status()
        .unwrap();
    let t0 = Instant::now();
    while r.h.state().ctrl.state.view.mini_open {
        assert!(t0.elapsed() < Duration::from_secs(10));
        r.h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    r.h.run_steps(2);
    assert_eq!(mini_pid(&r.h), None);
    assert!(!alive(second) && !saved_mini_open(&dir));
    // Quitting the main window closes the mini window, but remembers it was open.
    ctrl_m(&mut r.h);
    let third = mini_pid(&r.h).expect("started");
    drop(r.h);
    assert!(!alive(third));
    assert!(saved_mini_open(&dir));
}

#[test]
fn an_open_mini_window_reopens_at_the_next_start() {
    let dir = temp_dir("ipc");
    crate::settings::Settings {
        mini_open: true,
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    let Bind::Server(server) = Server::bind(&dir.path().join("mw.sock")).unwrap() else {
        panic!("fresh socket")
    };
    // Like `ui::build_app`: the config first, then the song.
    let (mut a, ..) = fake_app();
    a.load_config(dir.path().to_owned());
    a.open_demo();
    let mut remote = Remote::new(server);
    remote.spawn = fake_mini;
    a.remote = Some(remote);
    let h = harness(a, 1600.0, 1000.0);
    assert!(h.state().ctrl.state.view.mini_open);
    let pid = mini_pid(&h).expect("the mini window is back");
    drop(h);
    assert!(!alive(pid));
}

#[test]
fn the_status_counts_frames_and_the_main_window_draws_at_least_once_a_second_for_the_mini() {
    let dir = temp_dir("ipc");
    let sock = dir.path().join("mw.sock");
    let Bind::Server(server) = Server::bind(&sock).unwrap() else {
        panic!("fresh socket")
    };
    let (mut a, ..) = fake_app();
    a.open_demo();
    a.remote = Some(Remote::new(server));
    let mut mini = Client::connect(&sock, Role::Mini).unwrap();
    let mut h = harness(a, 1600.0, 1000.0);
    let t0 = Instant::now();
    while !h.state().remote.as_ref().unwrap().wants_status() {
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut seq = || {
        h.run_steps(1);
        let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(delay <= Duration::from_secs(1), "{delay:?}");
        match mini.recv().unwrap() {
            Some(ServerMsg::Status(s)) => s.seq,
            other => panic!("{other:?}"),
        }
    };
    let (a, b) = (seq(), seq());
    assert!(a >= 1 && b > a, "{a} {b}");
}

#[test]
fn the_program_starts_itself_again() {
    // The test binary with harmless arguments: it lists no tests and exits.
    let mut c = super::remote::spawn_self(&["--list", "--exact", "geen-test"]).unwrap();
    assert!(c.wait().unwrap().success());
}

// ------------------------------------------------------------------------------------------ B3: desktop surfaces

/// A main window with the demo song, an IPC server and the desktop surfaces: the global shortcuts without a
/// portal thread (their status set by hand, their commands read here), and MPRIS on a bus that is not there (a
/// quiet no-op). `on` = the setting.
struct Desk {
    h: Harness<'static, MaatwerkApp>,
    /// What the UI asked of the portal.
    cmds: async_channel::Receiver<Cmd>,
    /// Where the surfaces put their requests.
    requests: Requests,
    dir: tempfile::TempDir,
}

fn desk_sized(on: bool, w: f32, h: f32) -> Desk {
    let dir = temp_dir("desk");
    let (mut a, ..) = fake_app();
    a.open_demo();
    a.config_dir = Some(dir.path().to_owned());
    a.ctrl.settings.global_shortcuts = on;
    let server = crate::control::test_server(dir.path());
    let requests = server.requests();
    a.remote = Some(Remote::new(server));
    let (shortcuts, cmds) = GlobalKeys::detached(KeysStatus::Ready);
    let nobus = format!("unix:path={}", dir.path().join("geen-bus").display());
    a.desktop = Some(Desktop::new(
        Mpris::start(Bus::Address(nobus), BUS_NAME, requests.clone()),
        shortcuts,
    ));
    Desk {
        h: harness(a, w, h),
        cmds,
        requests,
        dir,
    }
}

fn desk(on: bool) -> Desk {
    desk_sized(on, 1600.0, 1000.0)
}

impl Desk {
    /// Draws frames until `ok`.
    fn until(&mut self, what: &str, ok: impl Fn(&MaatwerkApp) -> bool) {
        let t0 = Instant::now();
        while !ok(self.h.state()) {
            assert!(t0.elapsed() < Duration::from_secs(5), "timeout: {what}");
            self.h.run_steps(1);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Sets the portal's status, as its thread would.
    fn set(&mut self, s: KeysStatus) {
        self.h.state().desktop.as_ref().unwrap().shortcuts.set(s);
        self.h.run_steps(2);
    }

    /// What the UI asked of the portal since the last call.
    fn asked(&self) -> Vec<Cmd> {
        std::iter::from_fn(|| self.cmds.try_recv().ok()).collect()
    }

    fn toasts(&self, start: &str) -> usize {
        let a = self.h.state();
        a.ctrl.toasts.iter().filter(|t| t.text.starts_with(start)).count()
    }

    /// Scrolls `window` with the mouse wheel until `label` is above `above` (accesskit's "scroll into view" and
    /// clicks do not reach a widget that is clipped away entirely).
    fn reveal(&mut self, window: &str, label: &str, above: &str) {
        let at = self.h.get_by_label(window).rect().center();
        self.h.hover_at(at);
        for _ in 0..60 {
            if self.h.get_by_label(label).rect().bottom() < self.h.get_by_label(above).rect().top() {
                self.h.run_steps(2);
                return;
            }
            self.h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -60.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
            self.h.run_steps(3);
        }
        panic!("{label} not scrolled into view");
    }

    fn saved(&self) -> crate::settings::Settings {
        crate::settings::Settings::load(self.dir.path()).0
    }
}

/// The keys as GNOME might describe the proposals.
fn as_gnome() -> Vec<Bound> {
    SHORTCUTS
        .iter()
        .map(|s| Bound {
            id: s.id.to_owned(),
            trigger: format!("Press {}", s.preferred),
        })
        .collect()
}

#[test]
fn global_shortcuts_do_what_the_keys_do() {
    let mut keys = demo();
    let mut d = desk(true);
    let steps = [
        (egui::Key::L, "loop-toggle"),
        (egui::Key::CloseBracket, "loop-shift-next"),
        (egui::Key::OpenBracket, "loop-shift-prev"),
        (egui::Key::ArrowDown, "speed-down"),
        (egui::Key::ArrowUp, "speed-up"),
        (egui::Key::ArrowDown, "speed-down"),
        (egui::Key::K, "click-toggle"),
        (egui::Key::Space, "play-pause"),
        (egui::Key::Enter, "loop-restart"),
        (egui::Key::Space, "play-pause"),
    ];
    for (key, id) in steps {
        keys.key_press(key);
        keys.run_steps(2);
        // What the portal thread sends for an activation.
        assert!(d.requests.send(request_of(id).unwrap()));
        let want = seen(keys.state());
        d.until(id, |a| seen(a) == want);
    }
}

#[test]
fn a_refused_dialog_turns_the_setting_off_and_the_checkbox_asks_again() {
    let mut d = desk(true);
    d.set(KeysStatus::Refused);
    d.until("refused", |a| !a.ctrl.settings.global_shortcuts);
    assert_eq!(d.toasts("Globale sneltoetsen geweigerd"), 1);
    d.h.run_steps(3);
    assert!(!d.saved().global_shortcuts, "saved: no dialog at the next start");
    // The `?` overlay lists them (the proposals) with the checkbox.
    d.h.state_mut().ctrl.state.view.shortcuts_open = true;
    d.h.run_steps(2);
    d.h.get_by_label(super::overlay::GLOBAL_TITLE);
    d.h.get_by_label("Ctrl + Alt + P");
    d.h.get_by_label_contains("Geweigerd in het venster van het bureaublad");
    d.h.get_by_label("Globale sneltoetsen (ook vanuit MuseScore): onderaan de lijst");
    // Below the main window's keys: End scrolls the list to them (and does nothing to the song).
    let speed = d.h.state().ctrl.state.project.playback.speed;
    d.h.key_press(egui::Key::End);
    d.h.run_steps(3);
    assert_eq!(d.h.state().ctrl.state.project.playback.speed, speed);
    d.h.get_by_label(GLOBAL_USE).click();
    d.h.run_steps(3);
    assert_eq!(d.asked(), [Cmd::Bind]);
    assert!(d.h.state().ctrl.settings.global_shortcuts);
    // GNOME's dialog confirmed: the keys as bound, and a button to change them.
    d.set(KeysStatus::Active(as_gnome()));
    d.h.get_by_label("Press CTRL+ALT+P");
    d.h.key_press(egui::Key::End);
    d.h.run_steps(3);
    d.h.get_by_label(GLOBAL_CHANGE).click();
    d.h.run_steps(2);
    assert_eq!(d.asked(), [Cmd::Change]);
    assert!(d.saved().global_shortcuts);
    // Unticked: released, and remembered.
    d.h.get_by_label(GLOBAL_USE).click();
    d.h.run_steps(3);
    assert_eq!(d.asked(), [Cmd::Release]);
    assert!(!d.saved().global_shortcuts);
    assert_eq!(d.toasts("Globale sneltoetsen geweigerd"), 1, "said once");
}

#[test]
fn a_failed_request_is_said_once_per_session() {
    let mut d = desk(true);
    d.h.state()
        .desktop
        .as_ref()
        .unwrap()
        .shortcuts
        .fail("aanvragen: kapot");
    d.h.run_steps(2);
    assert_eq!(d.toasts("Globale sneltoetsen: aanvragen: kapot"), 1);
    d.h.state()
        .desktop
        .as_ref()
        .unwrap()
        .shortcuts
        .fail("aanvragen: weer kapot");
    d.h.run_steps(2);
    assert_eq!(d.toasts("Globale sneltoetsen"), 1, "once per session");
    assert!(
        d.h.state().ctrl.settings.global_shortcuts,
        "a failure is no refusal"
    );
}

/// Review P3: a media key while the main window draws no frames (minimised) waits in the queue; when it is
/// older than the age rule it is dropped, and the next frame says why.
#[test]
fn a_media_key_that_waited_too_long_is_dropped_and_said() {
    let mut d = desk(true);
    assert!(d.requests.send(Request::Action(Action::PlayPause)));
    std::thread::sleep(Duration::from_millis(1100));
    d.h.run_steps(2);
    assert!(!d.h.state().ctrl.playing(), "not replayed");
    assert_eq!(d.toasts(super::remote::DROPPED_DESKTOP), 1);
    // A fresh one runs.
    assert!(d.requests.send(Request::Action(Action::PlayPause)));
    d.until("playing", |a| a.ctrl.playing());
    assert_eq!(d.toasts(super::remote::DROPPED_DESKTOP), 1);
}

#[test]
fn the_settings_window_lists_the_global_shortcuts() {
    let mut d = desk(false);
    d.h.state_mut().settings_open = true;
    d.h.run_steps(2);
    d.h.get_by_label(super::overlay::GLOBAL_TITLE);
    d.h.get_by_label("Ctrl + Alt + Enter");
    d.until("no bus", |a| {
        matches!(
            a.desktop.as_ref().unwrap().mpris.state(),
            crate::control::mpris::MprisState::Unavailable(_)
        )
    });
    d.h.run_steps(2);
    d.h.get_by_label_contains("Mediatoetsen: niet beschikbaar");
    assert_eq!(d.asked(), []);
    d.reveal("Instellingen", GLOBAL_USE, super::settings::CLOSE);
    d.h.get_by_label(GLOBAL_USE).click();
    d.h.run_steps(2);
    assert_eq!(d.asked(), [Cmd::Bind]);
    d.set(KeysStatus::Active(as_gnome()));
    // The diagnostics report says how both stand.
    let report = super::diagnose::report_text(d.h.state());
    assert!(
        report.contains("mediatoetsen: Unavailable(") && report.contains("globale sneltoetsen: Active("),
        "{report}"
    );
}

/// Review P3: at 1280×720 the settings window did not fit and could not be closed. Now its contents scroll, a
/// close button stays in view, and Esc closes it.
#[test]
fn the_settings_window_fits_720_and_closes() {
    let mut d = desk_sized(true, 1280.0, 720.0);
    for close_with_esc in [true, false] {
        d.h.state_mut().settings_open = true;
        d.h.run_steps(3);
        let window = d.h.get_by_label("Instellingen").rect();
        assert!(
            window.top() >= 50.0 && window.bottom() <= 720.0 - 50.0,
            "{window:?}"
        );
        let close = d.h.get_by_label(super::settings::CLOSE).rect();
        assert!(window.contains_rect(close), "{close:?} in {window:?}");
        // The last section is reachable by scrolling, above the close button.
        d.reveal("Instellingen", GLOBAL_USE, super::settings::CLOSE);
        assert!(window.contains_rect(d.h.get_by_label(GLOBAL_USE).rect()));
        d.h.run_steps(10);
        assert_eq!(d.h.get_by_label("Instellingen").rect(), window, "steady");
        if close_with_esc {
            d.h.key_press(egui::Key::Escape);
        } else {
            d.h.get_by_label(super::settings::CLOSE).click();
        }
        d.h.run_steps(2);
        assert!(!d.h.state().settings_open);
        assert!(d.h.state().ctrl.has_session(), "Esc closed only the window");
    }
}

#[test]
fn the_settings_file_keeps_global_shortcuts_off_and_the_cache_cap() {
    use crate::settings::Settings;
    let dir = temp_dir("config");
    Settings {
        global_shortcuts: false,
        cache_max_gb: 4.5,
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    let (mut a, ..) = fake_app();
    a.load_config(dir.path().to_owned());
    assert!(!a.ctrl.settings.global_shortcuts, "no dialog at start");
    a.ctrl.settings.save(dir.path()).unwrap();
    let s = Settings::load(dir.path()).0;
    assert_eq!(s.cache_max_gb, 4.5, "a save keeps the file's cap");
    assert!(!s.global_shortcuts);
}

#[test]
fn the_media_widget_shows_the_song_and_the_bar() {
    let mut h = demo();
    assert_eq!(
        fake_app().0.ctrl.player_status(),
        PlayerStatus::default(),
        "no song"
    );
    let st = h.state().ctrl.player_status();
    assert_eq!(st.title.as_deref(), Some(super::demo::DEMO_TITLE));
    assert!(!st.playing);
    // Into the grid (the demo starts before bar 1).
    for _ in 0..3 {
        h.key_press(egui::Key::ArrowRight);
        h.run_steps(2);
    }
    let bar = h.state().ctrl.player_status().bar.expect("in the grid");
    assert!(bar.starts_with("maat "), "{bar}");
    h.key_press(egui::Key::ArrowRight);
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    let st = h.state().ctrl.player_status();
    assert!(st.playing);
    assert!(
        st.bar.as_ref().is_some_and(|b| *b != bar),
        "a bar further: {st:?}"
    );
}
