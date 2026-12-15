//! Server/client over a real socket in a temp dir ([`crate::ui::test_support::temp_dir`]: short enough for
//! `sun_path`).
//!
//! Timing: only ordering and eventual delivery are asserted, with generous bounds (the tests run in parallel
//! on a busy machine).

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use web_time::{Duration, Instant};

use mw_core::command::TransportCmd;
use mw_core::time::SourceTime;
use mw_core::{Action, Command};

use super::protocol::{ClientMsg, MiniStatus, Role, ServerMsg};
use super::{Bind, Client, NOT_RESPONDING, Request, Server, forward};

struct Dir(tempfile::TempDir);

impl Dir {
    fn new() -> Dir {
        Dir(crate::ui::test_support::temp_dir("ipc"))
    }

    fn sock(&self) -> PathBuf {
        self.0.path().join("mw.sock")
    }
}

fn server(path: &std::path::Path) -> Server {
    match Server::bind(path).unwrap() {
        Bind::Server(s) => s,
        Bind::Running(_) => panic!("no server expected at {}", path.display()),
    }
}

fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let t0 = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A client whose `recv` gives up after 10 s instead of hanging the test.
fn client(path: &std::path::Path, role: Role) -> Client {
    let c = Client::connect(path, role).unwrap();
    c.reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    c
}

fn recv_status(c: &mut Client) -> MiniStatus {
    match c.recv().unwrap() {
        Some(ServerMsg::Status(s)) => *s,
        other => panic!("expected a status, got {other:?}"),
    }
}

fn raw(path: &std::path::Path) -> (UnixStream, std::io::BufReader<UnixStream>) {
    let s = UnixStream::connect(path).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let r = std::io::BufReader::new(s.try_clone().unwrap());
    (s, r)
}

fn read_line(r: &mut std::io::BufReader<UnixStream>) -> Option<ServerMsg> {
    use std::io::BufRead;
    let mut l = String::new();
    match r.read_line(&mut l).unwrap() {
        0 => None,
        _ => Some(super::protocol::parse(&l).unwrap()),
    }
}

#[test]
fn requests_reach_the_ui_and_status_reaches_the_mini() {
    let d = Dir::new();
    let srv = server(&d.sock());
    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    srv.set_waker(Arc::new(move || {
        w.fetch_add(1, Ordering::Relaxed);
    }));
    assert!(!srv.wants_status());

    let mut mini = client(&d.sock(), Role::Mini);
    mini.send(&ClientMsg::Action(Action::LoopShiftNext)).unwrap();
    let seek = Command::Transport(TransportCmd::Seek { to: SourceTime(3.0) });
    mini.send(&ClientMsg::Cmd(Box::new(seek.clone()))).unwrap();
    mini.send(&ClientMsg::Open("/x/y.mp3".into())).unwrap();

    assert_eq!(
        wait_for("action", || srv.try_recv()),
        Request::Action(Action::LoopShiftNext)
    );
    assert_eq!(wait_for("cmd", || srv.try_recv()), Request::Cmd(Box::new(seek)));
    assert_eq!(
        wait_for("open", || srv.try_recv()),
        Request::Open("/x/y.mp3".into())
    );
    assert!(srv.wants_status(), "a mini window gets the status without asking");
    assert!(wakes.load(Ordering::Relaxed) >= 3);

    let st = MiniStatus {
        song: Some("Rosanna".into()),
        speed: 0.7,
        ..MiniStatus::default()
    };
    srv.publish(st.clone());
    assert_eq!(recv_status(&mut mini), st);
    // A change arrives; an unchanged status is repeated (about once a second), never sooner than a while.
    let st2 = MiniStatus {
        playing: true,
        ..st.clone()
    };
    srv.publish(st2.clone());
    assert_eq!(recv_status(&mut mini), st2);
    let t0 = Instant::now();
    assert_eq!(recv_status(&mut mini), st2);
    let gap = t0.elapsed();
    assert!(gap > Duration::from_millis(300), "{gap:?}");

    let before = wakes.load(Ordering::Relaxed);
    drop(mini);
    wait_for("mini gone", || (!srv.wants_status()).then_some(()));
    // Woken when it left, and once more a little later (its process exits just after).
    wait_for("woken twice", || {
        (wakes.load(Ordering::Relaxed) >= before + 2).then_some(())
    });
}

#[test]
fn only_mini_windows_get_the_status() {
    let d = Dir::new();
    let srv = server(&d.sock());
    let (mut ctl, mut r) = raw(&d.sock());
    ctl.write_all(b"{\"hello\":{\"version\":1,\"role\":\"ctl\"}}\n")
        .unwrap();
    // An unknown or retired message (`subscribe` of an older version) is an error, not fatal.
    ctl.write_all(b"{\"subscribe\":\"status\"}\n").unwrap();
    assert!(matches!(read_line(&mut r), Some(ServerMsg::Error(_))));
    srv.publish(MiniStatus {
        song: Some("x".into()),
        ..MiniStatus::default()
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(!srv.wants_status());
    let line = super::protocol::line(&ClientMsg::Action(Action::BarPrev));
    ctl.write_all(line.as_bytes()).unwrap();
    assert_eq!(
        wait_for("ctl alive", || srv.try_recv()),
        Request::Action(Action::BarPrev)
    );
    // No status line came: the connection just ends when the server goes.
    drop(srv);
    assert_eq!(read_line(&mut r), None);
}

#[test]
fn old_requests_are_dropped_and_the_mini_hears_why() {
    let d = Dir::new();
    let srv = server(&d.sock());
    let mut mini = client(&d.sock(), Role::Mini);
    // The UI thread takes nothing (a minimised main window): the mini is told so, once.
    mini.send(&ClientMsg::Action(Action::PlayPause)).unwrap();
    mini.send(&ClientMsg::Action(Action::BarNext)).unwrap();
    mini.send(&ClientMsg::Open("/a.mp3".into())).unwrap();
    assert_eq!(
        mini.recv().unwrap(),
        Some(ServerMsg::Error(NOT_RESPONDING.into()))
    );
    std::thread::sleep(Duration::from_millis(1100));
    // When frames come back, the old presses are gone; an `open` is kept.
    assert_eq!(srv.try_recv(), Some(Request::Open("/a.mp3".into())));
    assert_eq!(srv.try_recv(), None);
    // A request taken in time gets no answer.
    mini.send(&ClientMsg::Action(Action::BarPrev)).unwrap();
    assert_eq!(
        wait_for("taken", || srv.try_recv()),
        Request::Action(Action::BarPrev)
    );
    std::thread::sleep(Duration::from_millis(700));
    srv.publish(MiniStatus::default());
    assert_eq!(recv_status(&mut mini), MiniStatus::default());
}

#[test]
fn bad_input_is_answered_and_survived() {
    let d = Dir::new();
    let srv = server(&d.sock());
    let (mut s, mut r) = raw(&d.sock());
    s.write_all(b"{\"hello\":{\"version\":1,\"role\":\"ctl\"}}\n")
        .unwrap();
    for bad in [
        "kapot\n",
        "{\"action\":\"nee\"}\n",
        "\u{0}\u{ff}\n",
        "{\"cmd\":{}}\n",
    ] {
        s.write_all(bad.as_bytes()).unwrap();
        match read_line(&mut r) {
            Some(ServerMsg::Error(e)) => assert!(e.starts_with("Ongeldig bericht"), "{e}"),
            other => panic!("{bad:?}: {other:?}"),
        }
    }
    // Invalid UTF-8 is not fatal either.
    s.write_all(&[0xff, 0xfe, b'\n']).unwrap();
    assert!(matches!(read_line(&mut r), Some(ServerMsg::Error(_))));
    // Still alive: an action goes through, also when split over two writes.
    s.write_all(b"{\"action\":\"transport.").unwrap();
    std::thread::sleep(Duration::from_millis(80));
    s.write_all(b"play_pause\"}\n").unwrap();
    assert_eq!(
        wait_for("action", || srv.try_recv()),
        Request::Action(Action::PlayPause)
    );

    // A line that never ends is cut off.
    let junk = vec![b'x'; super::protocol::MAX_LINE + 10];
    let _ = s.write_all(&junk);
    assert_eq!(
        read_line(&mut r),
        Some(ServerMsg::Error("Bericht te lang.".into()))
    );
    assert_eq!(read_line(&mut r), None);
}

#[test]
fn the_handshake_comes_first_and_checks_the_version() {
    let d = Dir::new();
    let srv = server(&d.sock());
    let (mut s, mut r) = raw(&d.sock());
    s.write_all(b"{\"action\":\"transport.play_pause\"}\n").unwrap();
    assert_eq!(
        read_line(&mut r),
        Some(ServerMsg::Error("Eerst hello sturen.".into()))
    );
    assert_eq!(read_line(&mut r), None);

    let (mut s, mut r) = raw(&d.sock());
    s.write_all(b"{\"hello\":{\"version\":2,\"role\":\"mini\"}}\n")
        .unwrap();
    match read_line(&mut r) {
        Some(ServerMsg::Error(e)) => assert!(e.contains("Protocolversie 2"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(read_line(&mut r), None);
    assert!(srv.try_recv().is_none());
}

#[test]
fn socket_is_private_and_a_stale_one_is_replaced() {
    let d = Dir::new();
    // A socket file left behind by a crashed instance: nobody listens.
    drop(UnixListener::bind(d.sock()).unwrap());
    assert!(d.sock().exists());
    let srv = server(&d.sock());
    let mode = std::fs::metadata(d.sock()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let mut c = client(&d.sock(), Role::Ctl);
    c.send(&ClientMsg::Action(Action::BarNext)).unwrap();
    assert_eq!(
        wait_for("action", || srv.try_recv()),
        Request::Action(Action::BarNext)
    );
    drop(srv);
    assert!(!d.sock().exists(), "the socket is removed on exit");
    assert_eq!(c.recv().unwrap(), None, "quitting hangs up");
}

#[test]
fn exit_leaves_a_socket_that_is_not_ours() {
    let d = Dir::new();
    let old = server(&d.sock());
    // Someone removed our socket and another instance bound the path.
    std::fs::remove_file(d.sock()).unwrap();
    let new = server(&d.sock());
    drop(old);
    assert!(d.sock().exists(), "the other instance's socket stays");
    let mut c = client(&d.sock(), Role::Ctl);
    c.send(&ClientMsg::Action(Action::BarNext)).unwrap();
    assert_eq!(
        wait_for("new answers", || new.try_recv()),
        Request::Action(Action::BarNext)
    );
}

#[test]
fn the_socket_folder_must_be_private() {
    let d = Dir::new();
    // Missing: created 0700.
    let sub = d.0.path().join("sub");
    let srv = server(&sub.join("mw.sock"));
    let mode = std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    drop(srv);
    // Readable by others: refused (no IPC rather than a socket others can reach).
    let open = d.0.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Server::bind(&open.join("mw.sock")).is_err());
    // A symlink to a private folder: refused too.
    let link = d.0.path().join("link");
    std::os::unix::fs::symlink(&sub, &link).unwrap();
    assert!(Server::bind(&link.join("mw.sock")).is_err());
    let mode = std::fs::metadata(&open).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755, "permissions of an existing folder are not touched");
}

#[test]
fn a_second_launch_forwards_its_file() {
    let d = Dir::new();
    let srv = server(&d.sock());
    let Bind::Running(stream) = Server::bind(&d.sock()).unwrap() else {
        panic!("the first server answers");
    };
    assert_eq!(
        forward(stream, Some(std::path::Path::new("liedje.mp3"))).unwrap(),
        None
    );
    let want = std::env::current_dir().unwrap().join("liedje.mp3");
    assert_eq!(wait_for("open", || srv.try_recv()), Request::Open(want));
    // Without a file: only the handshake, nothing to do.
    let Bind::Running(stream) = Server::bind(&d.sock()).unwrap() else {
        panic!()
    };
    assert_eq!(forward(stream, None).unwrap(), None);
    std::thread::sleep(Duration::from_millis(100));
    assert!(srv.try_recv().is_none());
}

#[test]
fn a_refusal_of_the_running_instance_is_reported() {
    let d = Dir::new();
    // A running instance (of another version) that refuses.
    let l = UnixListener::bind(d.sock()).unwrap();
    let t = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        s.write_all(b"{\"error\":\"Protocolversie 1 wordt niet ondersteund.\"}\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
    });
    let stream = UnixStream::connect(d.sock()).unwrap();
    assert_eq!(
        forward(stream, Some(std::path::Path::new("a.mp3"))).unwrap(),
        Some("Protocolversie 1 wordt niet ondersteund.".into())
    );
    t.join().unwrap();
}

#[test]
fn a_client_that_never_reads_is_dropped_without_blocking_anyone() {
    let d = Dir::new();
    let srv = server(&d.sock());
    // A mini window that never reads: its socket buffer fills up.
    let (mut lazy, _r) = raw(&d.sock());
    lazy.write_all(b"{\"hello\":{\"version\":1,\"role\":\"mini\"}}\n")
        .unwrap();
    wait_for("connected", || srv.wants_status().then_some(()));
    let mut good = client(&d.sock(), Role::Mini);
    let big = "x".repeat(50_000);
    let t0 = Instant::now();
    let mut k = 0u32;
    // Publish fresh statuses until the lazy client has been dropped.
    let dropped = loop {
        if t0.elapsed() > Duration::from_secs(20) {
            break false;
        }
        let t = Instant::now();
        srv.publish(MiniStatus {
            song: Some(format!("{k}{big}")),
            ..MiniStatus::default()
        });
        assert!(
            t.elapsed() < Duration::from_millis(500) * crate::ui::test_support::timing_slack(),
            "publish never blocks"
        );
        k += 1;
        // Keep the good client drained.
        let _ = recv_status(&mut good);
        // Once the server hung up, writing fails (EPIPE); empty lines are ignored until then.
        if lazy.write_all(b"\n").is_err() {
            break true;
        }
    };
    assert!(dropped, "the lazy client was never dropped");
    good.send(&ClientMsg::Action(Action::ClickToggle)).unwrap();
    assert_eq!(
        wait_for("good alive", || srv.try_recv()),
        Request::Action(Action::ClickToggle)
    );
}
