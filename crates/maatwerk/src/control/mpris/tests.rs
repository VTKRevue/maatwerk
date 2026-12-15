//! MPRIS on a private session bus (a `dbus-daemon` of the test's own, like `dbus-run-session`): the properties
//! GNOME needs, method calls → the same requests as the keys, live status, and no bus = no-op.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command as Process, Stdio};
use web_time::{Duration, Instant};

use mw_core::command::TransportCmd;
use mw_core::{Action, Command};
use zbus::OwnedVariant;

use super::*;
use crate::control::{Bus, Server, test_server};

/// A private bus; killed on drop.
struct PrivateBus {
    child: Child,
    address: String,
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `dbus-daemon --session` of our own (`None`, with a note, where there is none).
fn private_bus() -> Option<PrivateBus> {
    let mut child = match Process::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("geen dbus-daemon ({e}): test overgeslagen");
            return None;
        }
    };
    let mut line = String::new();
    BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
    Some(PrivateBus {
        child,
        address: line.trim().to_owned(),
    })
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !ok() {
        assert!(t0.elapsed() < Duration::from_secs(10), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The next request in the inbox (waits up to 10 s).
fn next(rx: &Server) -> Request {
    let t0 = Instant::now();
    loop {
        if let Some(r) = rx.try_recv() {
            return r;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "no request");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A started player and a client connection on `bus`.
struct Setup {
    mpris: Mpris,
    rx: Server,
    _dir: tempfile::TempDir,
    client: zbus::Connection,
    name: String,
}

fn setup(bus: &PrivateBus, name: &str) -> Setup {
    let dir = crate::ui::test_support::temp_dir("mpris");
    let rx = test_server(dir.path());
    let tx = rx.requests();
    let mpris = Mpris::start(Bus::Address(bus.address.clone()), name, tx);
    wait_for("MPRIS active", || matches!(mpris.state(), MprisState::Active(_)));
    let client =
        zbus::block_on(zbus::connection::Builder::address(bus.address.as_str()).build()).expect("client");
    let MprisState::Active(name) = mpris.state() else {
        unreachable!()
    };
    Setup {
        mpris,
        rx,
        _dir: dir,
        client,
        name,
    }
}

impl Setup {
    fn proxy(&self, iface: &'static str) -> zbus::Proxy<'static> {
        zbus::block_on(zbus::Proxy::new(&self.client, self.name.clone(), PATH, iface)).expect("proxy")
    }

    fn call(&self, method: &str) {
        let p = self.proxy("org.mpris.MediaPlayer2.Player");
        let r: zbus::Result<()> = zbus::block_on(p.call(method, &()));
        r.unwrap_or_else(|e| panic!("{method}: {e}"));
    }
}

/// A property, read from the player each time (`org.freedesktop.DBus.Properties.Get`, no cache).
fn prop<T>(s: &Setup, iface: &str, name: &str) -> T
where
    T: TryFrom<OwnedVariant>,
    T::Error: std::fmt::Debug,
{
    let p = zbus::block_on(
        zbus::fdo::PropertiesProxy::builder(&s.client)
            .destination(s.name.clone())
            .path(PATH)
            .build(),
    )
    .expect("properties proxy");
    let iface = zbus::names::InterfaceName::try_from(iface.to_owned()).unwrap();
    let v = zbus::block_on(p.get(iface, name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    T::try_from(v).unwrap_or_else(|e| panic!("{name}: {e:?}"))
}

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

#[test]
fn it_advertises_what_gnome_needs_for_the_media_keys() {
    let Some(bus) = private_bus() else { return };
    let s = setup(&bus, "org.mpris.MediaPlayer2.maatwerk.t1");
    for p in ["CanPlay", "CanPause", "CanGoNext", "CanGoPrevious", "CanControl"] {
        assert!(prop::<bool>(&s, PLAYER, p), "{p}");
    }
    assert!(!prop::<bool>(&s, PLAYER, "CanSeek"));
    assert_eq!(prop::<String>(&s, PLAYER, "PlaybackStatus"), "Stopped");
    let root = "org.mpris.MediaPlayer2";
    assert_eq!(prop::<String>(&s, root, "Identity"), "Maatwerk");
    assert_eq!(prop::<String>(&s, root, "DesktopEntry"), "be.revue.Maatwerk");
}

#[test]
fn method_calls_are_the_actions_of_the_keys() {
    let Some(bus) = private_bus() else { return };
    let s = setup(&bus, "org.mpris.MediaPlayer2.maatwerk.t2");
    let pause = Request::Cmd(Box::new(Command::Transport(TransportCmd::Pause)));
    for (method, want) in [
        ("PlayPause", Request::Action(Action::PlayPause)),
        ("Next", Request::Action(Action::LoopShiftNext)),
        ("Previous", Request::Action(Action::Restart)),
        ("Pause", pause.clone()),
        ("Stop", pause),
        // Paused: Play is Space.
        ("Play", Request::Action(Action::PlayPause)),
    ] {
        s.call(method);
        assert_eq!(next(&s.rx), want, "{method}");
    }
    // Playing: Play does nothing.
    s.mpris.publish(PlayerStatus {
        playing: true,
        title: Some("x".into()),
        bar: None,
    });
    wait_for("Playing", || {
        prop::<String>(&s, PLAYER, "PlaybackStatus") == "Playing"
    });
    s.call("Play");
    s.call("Next");
    assert_eq!(next(&s.rx), Request::Action(Action::LoopShiftNext));
    assert_eq!(s.rx.try_recv(), None);
}

#[test]
fn the_status_is_live_and_signalled() {
    let Some(bus) = private_bus() else { return };
    let s = setup(&bus, "org.mpris.MediaPlayer2.maatwerk.t3");
    // A listener for PropertiesChanged, on its own thread.
    let (seen_tx, seen) = std::sync::mpsc::channel();
    let (addr, name) = (bus.address.clone(), s.name.clone());
    let (ready_tx, ready) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        zbus::block_on(async move {
            use futures_util::StreamExt;
            let c = zbus::connection::Builder::address(addr.as_str())
                .build()
                .await
                .unwrap();
            let p = zbus::fdo::PropertiesProxy::builder(&c)
                .destination(name)
                .path(PATH)
                .build()
                .await
                .unwrap();
            let mut changes = p.receive_properties_changed().await.unwrap();
            let _ = ready_tx.send(());
            while let Some(sig) = changes.next().await {
                let args = sig.args().unwrap();
                let mut keys: Vec<String> = args.changed_properties().keys().map(|k| k.to_string()).collect();
                keys.sort();
                if seen_tx.send(keys).is_err() {
                    break;
                }
            }
        });
    });
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    s.mpris.publish(PlayerStatus {
        playing: true,
        title: Some("Rosanna".into()),
        bar: Some("maat 63".into()),
    });
    let mut changed: Vec<String> = Vec::new();
    while !(changed.contains(&"PlaybackStatus".to_owned()) && changed.contains(&"Metadata".to_owned())) {
        changed.extend(
            seen.recv_timeout(Duration::from_secs(10))
                .expect("PropertiesChanged"),
        );
    }
    assert_eq!(prop::<String>(&s, PLAYER, "PlaybackStatus"), "Playing");
    let meta: std::collections::HashMap<String, OwnedVariant> = prop(&s, PLAYER, "Metadata");
    let text = |k: &str| String::try_from(meta[k].try_clone().unwrap()).unwrap();
    let list = |k: &str| Vec::<String>::try_from(meta[k].try_clone().unwrap()).unwrap();
    assert_eq!(text("xesam:title"), "Rosanna");
    assert_eq!(list("xesam:comment"), ["maat 63"]);
    assert_eq!(list("xesam:artist"), ["maat 63"]);
    // The same status again: no signal. A new bar: Metadata only.
    s.mpris.publish(PlayerStatus {
        playing: true,
        title: Some("Rosanna".into()),
        bar: Some("maat 63".into()),
    });
    s.mpris.publish(PlayerStatus {
        playing: true,
        title: Some("Rosanna".into()),
        bar: Some("maat 64".into()),
    });
    assert_eq!(seen.recv_timeout(Duration::from_secs(10)).unwrap(), ["Metadata"]);
    s.mpris.publish(PlayerStatus {
        playing: false,
        title: Some("Rosanna".into()),
        bar: Some("maat 64".into()),
    });
    assert_eq!(
        seen.recv_timeout(Duration::from_secs(10)).unwrap(),
        ["PlaybackStatus"]
    );
    assert_eq!(prop::<String>(&s, PLAYER, "PlaybackStatus"), "Paused");
}

#[test]
fn a_second_player_gets_an_instance_name() {
    let Some(bus) = private_bus() else { return };
    let name = "org.mpris.MediaPlayer2.maatwerk.t4";
    let a = setup(&bus, name);
    let b = setup(&bus, name);
    assert_eq!(a.name, name);
    assert_eq!(b.name, format!("{name}.instance{}", std::process::id()));
}

#[test]
fn without_a_bus_it_is_a_quiet_no_op_that_never_blocks() {
    let dir = crate::ui::test_support::temp_dir("mpris");
    // A socket that accepts but never answers: the handshake hangs on the player's thread, not here.
    let sock = dir.path().join("stil.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let srv = test_server(dir.path());
    let tx = srv.requests();
    let t0 = Instant::now();
    let hung = Mpris::start(
        Bus::Address(format!("unix:path={}", sock.display())),
        BUS_NAME,
        tx.clone(),
    );
    for k in 0..10_000 {
        hung.publish(PlayerStatus {
            playing: k % 2 == 0,
            title: None,
            bar: None,
        });
    }
    assert!(
        t0.elapsed() < Duration::from_millis(200) * crate::ui::test_support::timing_slack(),
        "{:?}",
        t0.elapsed()
    );
    assert_eq!(hung.state(), MprisState::Starting);
    // No bus at all: Unavailable, with the reason.
    let none = Mpris::start(
        Bus::Address(format!("unix:path={}", dir.path().join("geen.sock").display())),
        BUS_NAME,
        tx,
    );
    wait_for("Unavailable", || {
        matches!(none.state(), MprisState::Unavailable(_))
    });
}
