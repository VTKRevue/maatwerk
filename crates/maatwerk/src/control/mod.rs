//! Control surfaces (DESIGN §8): the IPC socket of the main window, used by the mini window and for the single
//! instance. Unix only (std unix sockets); elsewhere this module is compiled out.
//!
//! - [`Server`]: binds `$XDG_RUNTIME_DIR/maatwerk.sock` (0600, in a private directory; a stale socket is
//!   replaced), accepts clients on a background thread, one thread per client. Requests reach the UI thread
//!   through [`Server::try_recv`] (plus a waker for a repaint); old ones are dropped there, and a client whose
//!   request is not taken in time gets [`NOT_RESPONDING`]. The UI thread publishes the [`MiniStatus`] with
//!   [`Server::publish`]; mini clients receive it. Nothing here ever blocks the UI thread: client threads use
//!   read/write timeouts and drop slow or dead clients.
//! - [`Client`]: the other side (mini window, `maatwerk <file>` forwarding to a running instance).
//! - [`Desktop`] (B3): media keys ([`mpris`]) and global shortcuts ([`portal`]) on their own threads; their
//!   requests go into the server's queue ([`Server::requests`]) as the same [`Request`]s as the socket's.

pub mod mpris;
pub mod portal;
pub mod protocol;

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mw_core::{Action, Command};
use protocol::{ClientMsg, MAX_LINE, MiniStatus, Role, ServerMsg, VERSION};

/// Status lines go out at most this often (30 Hz) ...
const STATUS_MIN_GAP: Duration = Duration::from_millis(33);
/// ... and at least this often, changed or not.
const STATUS_MAX_GAP: Duration = Duration::from_secs(1);
/// A client that does not take a line within this time is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// An action or command the UI thread takes later than this is dropped: a main window without frames
/// (minimised) must not replay a burst of old button presses when it comes back.
const MAX_AGE: Duration = Duration::from_secs(1);
/// A request the UI thread has not taken within this time is answered with [`NOT_RESPONDING`].
const TAKE_WITHIN: Duration = Duration::from_millis(500);
/// The answer to a request the main window did not take in time.
pub const NOT_RESPONDING: &str = "Hoofdvenster reageert niet (geminimaliseerd?)";
/// How long a second launch waits for a refusal of its `open` (silence = taken).
const FORWARD_REPLY: Duration = Duration::from_millis(300);
/// A mini window closed by hand exits just after its connection ends: the UI is woken again this much later
/// to see the process gone.
const LEAVE_REWAKE: Duration = Duration::from_millis(200);

/// The socket: `$XDG_RUNTIME_DIR/maatwerk.sock`, else `<temp>/maatwerk-<uid>/maatwerk.sock`.
pub fn socket_path() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("maatwerk.sock"),
        None => std::env::temp_dir()
            .join(format!("maatwerk-{}", uid()))
            .join("maatwerk.sock"),
    }
}

/// Our effective user id: the owner of the files we create. (Not the owner of `/proc/self`: that is root when
/// the process is not dumpable, as under GitHub's runner.)
fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Makes sure `dir` is a private directory of ours: created `0700` if missing; it must be a real directory (no
/// symlink) owned by us without group or other access, else there is no IPC (someone else could listen).
fn private_dir(dir: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let m = std::fs::symlink_metadata(dir)?;
    if !m.is_dir() || m.uid() != uid() || m.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} is geen privémap van deze gebruiker",
            dir.display()
        )));
    }
    Ok(())
}

/// A request for the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Run an action like its key.
    Action(Action),
    /// Run a command (boxed: a command can be large, a whole grid).
    Cmd(Box<Command>),
    /// Open a song.
    Open(PathBuf),
}

/// Which D-Bus the desktop surfaces use.
#[derive(Debug, Clone)]
pub enum Bus {
    /// The session bus (`DBUS_SESSION_BUS_ADDRESS`).
    Session,
    /// A bus at this address (tests: a private `dbus-daemon`, or none at all).
    #[cfg(test)]
    Address(String),
}

impl Bus {
    /// A connection builder for this bus.
    fn builder(&self) -> zbus::connection::Builder<'static> {
        match self {
            Bus::Session => zbus::connection::Builder::session(),
            #[cfg(test)]
            Bus::Address(a) => zbus::connection::Builder::address(a.as_str()),
        }
    }
}

/// The desktop's control surfaces of the main window (DESIGN §8, SPEC B3): media keys over MPRIS and global
/// shortcuts over the portal, both on their own threads, both feeding the IPC server's queue ([`Requests`]).
/// Each one is a no-op when its service is missing (no session bus, no portal, X11).
#[derive(Debug)]
pub struct Desktop {
    /// The MPRIS player.
    pub mpris: mpris::Mpris,
    /// The global shortcuts.
    pub shortcuts: portal::GlobalKeys,
    /// The shortcuts' status the UI has seen ([`Desktop::changed`]).
    seen: portal::KeysStatus,
    /// A failed portal request was reported already (once per session is enough).
    failure_said: bool,
}

impl Desktop {
    /// Starts both on the session bus; `bind` = ask the portal for the shortcuts right away (the setting).
    pub fn start(requests: Requests, bind: bool) -> Desktop {
        Desktop::new(
            mpris::Mpris::start(Bus::Session, mpris::BUS_NAME, requests.clone()),
            portal::GlobalKeys::start(Bus::Session, requests, bind),
        )
    }

    /// Both surfaces, as started.
    pub fn new(mpris: mpris::Mpris, shortcuts: portal::GlobalKeys) -> Desktop {
        Desktop {
            mpris,
            shortcuts,
            seen: portal::KeysStatus::Ready,
            failure_said: false,
        }
    }

    /// The shortcuts' new status, once per change.
    pub fn changed(&mut self) -> Option<portal::KeysStatus> {
        let now = self.shortcuts.status();
        (now != self.seen).then(|| {
            self.seen = now.clone();
            now
        })
    }

    /// A failed portal request (Dutch reason): the first one of the session; later ones are only logged.
    pub fn failure(&mut self) -> Option<String> {
        let e = self.shortcuts.take_failure()?;
        if std::mem::replace(&mut self.failure_said, true) {
            tracing::info!("globale sneltoetsen: {e}");
            return None;
        }
        Some(e)
    }
}

/// A request on its way to the UI thread.
struct Queued {
    req: Request,
    at: Instant,
    /// From the media keys or a global shortcut (not from a socket client).
    desktop: bool,
    /// Set when the UI thread took it (also when it dropped it as too old).
    taken: Arc<AtomicBool>,
}

pub use crate::ui::controller::Waker;

/// The way into the UI thread's queue for the desktop surfaces (MPRIS, global shortcuts): their requests go
/// where the socket's go, with the same age rule ([`MAX_AGE`]) and the same waker. Sending never blocks.
#[derive(Clone)]
pub struct Requests {
    tx: Sender<Queued>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Requests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Requests").finish_non_exhaustive()
    }
}

impl Requests {
    /// Queues `req` for the UI thread and wakes it; `false` when the UI is gone.
    pub fn send(&self, req: Request) -> bool {
        let q = Queued {
            req,
            at: Instant::now(),
            desktop: true,
            taken: Arc::new(AtomicBool::new(false)),
        };
        if self.tx.send(q).is_err() {
            return false;
        }
        self.wake();
        true
    }

    /// Wakes the UI (a surface's state changed).
    pub fn wake(&self) {
        self.shared.wake();
    }
}

#[derive(Default)]
struct Shared {
    status: Mutex<Option<Arc<MiniStatus>>>,
    waker: Mutex<Option<Waker>>,
    shutdown: AtomicBool,
    /// Connected mini windows (they receive the status).
    minis: AtomicUsize,
}

impl Shared {
    fn wake(&self) {
        let w = self.waker.lock().ok().and_then(|w| w.clone());
        if let Some(w) = w {
            w();
        }
    }
}

/// Result of [`Server::bind`].
#[derive(Debug)]
pub enum Bind {
    /// This process owns the socket now.
    Server(Server),
    /// Another Maatwerk answers on the socket.
    Running(UnixStream),
}

/// The IPC server of the main window.
pub struct Server {
    path: PathBuf,
    /// `(dev, ino)` of the socket file we bound: dropping removes it only if it is still that file.
    file_id: (u64, u64),
    shared: Arc<Shared>,
    tx: Sender<Queued>,
    rx: Receiver<Queued>,
    /// A desktop request was dropped as too old since the last [`Server::take_dropped_desktop`].
    dropped_desktop: std::cell::Cell<bool>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    std::fs::symlink_metadata(path).map(|m| (m.dev(), m.ino()))
}

impl Server {
    /// Binds `path`, or finds the instance that owns it. A socket file nobody listens on is replaced.
    pub fn bind(path: &Path) -> io::Result<Bind> {
        if let Some(dir) = path.parent() {
            private_dir(dir)?;
        }
        // Two instances starting at once may both find a stale socket: the one that loses the race finds
        // the winner's socket (and connects) or none (and binds again).
        let mut tries = 0;
        let listener = loop {
            tries += 1;
            let e = match UnixListener::bind(path) {
                Ok(l) => break l,
                Err(e) => e,
            };
            if e.kind() != ErrorKind::AddrInUse || tries >= 3 {
                return Err(e);
            }
            match UnixStream::connect(path) {
                Ok(s) => return Ok(Bind::Running(s)),
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
                    tracing::info!("oude socket {} vervangen", path.display());
                    match std::fs::remove_file(path) {
                        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                        _ => {}
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let file_id = file_id(path)?;
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let (sh, client_tx) = (shared.clone(), tx.clone());
        std::thread::Builder::new()
            .name("maatwerk-ipc".into())
            .spawn(move || accept_loop(listener, sh, client_tx))?;
        Ok(Bind::Server(Server {
            path: path.to_owned(),
            file_id,
            shared,
            tx,
            rx,
            dropped_desktop: std::cell::Cell::new(false),
        }))
    }

    /// Sets the waker (called from server threads).
    pub fn set_waker(&self, w: Waker) {
        if let Ok(mut g) = self.shared.waker.lock() {
            *g = Some(w);
        }
    }

    /// The way in for the desktop surfaces (MPRIS, global shortcuts).
    pub fn requests(&self) -> Requests {
        Requests {
            tx: self.tx.clone(),
            shared: self.shared.clone(),
        }
    }

    /// Next request, if any (never blocks): the socket's clients' and the desktop surfaces'. Actions and
    /// commands older than [`MAX_AGE`] are dropped; an `open` is kept.
    pub fn try_recv(&self) -> Option<Request> {
        loop {
            let q = self.rx.try_recv().ok()?;
            q.taken.store(true, Ordering::Relaxed);
            if q.at.elapsed() <= MAX_AGE || matches!(q.req, Request::Open(_)) {
                return Some(q.req);
            }
            if q.desktop {
                self.dropped_desktop.set(true);
            }
            tracing::debug!("IPC: verouderd verzoek genegeerd: {:?}", q.req);
        }
    }

    /// `true` once after a media key or global shortcut was dropped as too old: it came in while the main window
    /// drew no frames (minimised or fully covered).
    pub fn take_dropped_desktop(&self) -> bool {
        self.dropped_desktop.take()
    }

    /// `true` while a mini window is connected (it wants the status).
    pub fn wants_status(&self) -> bool {
        self.shared.minis.load(Ordering::Relaxed) > 0
    }

    /// Publishes the latest status (kept only when it changed).
    pub fn publish(&self, status: MiniStatus) {
        if let Ok(mut g) = self.shared.status.lock()
            && g.as_deref() != Some(&status)
        {
            *g = Some(Arc::new(status));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Relaxed);
        // Wake the accept loop so it sees the flag, then remove the socket unless another instance has
        // replaced it meanwhile.
        let _ = UnixStream::connect(&self.path);
        if file_id(&self.path).ok() == Some(self.file_id) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn accept_loop(listener: UnixListener, shared: Arc<Shared>, tx: Sender<Queued>) {
    for conn in listener.incoming() {
        if shared.shutdown.load(Ordering::Relaxed) {
            break;
        }
        let Ok(conn) = conn else { continue };
        let (sh, tx) = (shared.clone(), tx.clone());
        let spawned = std::thread::Builder::new()
            .name("maatwerk-ipc-client".into())
            .spawn(move || {
                let mut c = ClientConn::new(sh.clone());
                if let Err(e) = c.serve(conn, &tx) {
                    tracing::debug!("IPC-client weg: {e}");
                }
                if c.leave() {
                    sh.wake();
                    std::thread::sleep(LEAVE_REWAKE);
                    sh.wake();
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("IPC-client niet gestart: {e}");
        }
    }
}

/// Server side of one connection.
struct ClientConn {
    shared: Arc<Shared>,
    role: Option<Role>,
    last_status: Option<(Arc<MiniStatus>, Instant)>,
    /// The oldest request of this client the UI thread has not taken yet.
    pending: Option<(Instant, Arc<AtomicBool>)>,
}

impl ClientConn {
    fn new(shared: Arc<Shared>) -> Self {
        ClientConn {
            shared,
            role: None,
            last_status: None,
            pending: None,
        }
    }

    fn serve(&mut self, stream: UnixStream, tx: &Sender<Queued>) -> io::Result<()> {
        stream.set_read_timeout(Some(STATUS_MIN_GAP))?;
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let mut out = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            // Shutdown just hangs up.
            if self.shared.shutdown.load(Ordering::Relaxed) {
                return Ok(());
            }
            // A timeout keeps the partial line in `buf`; `take` bounds what one burst can pile up.
            let room = (MAX_LINE + 1).saturating_sub(buf.len()) as u64;
            match (&mut reader).take(room).read_until(b'\n', &mut buf) {
                Ok(0) => {
                    // End of stream; a last line without newline still counts.
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    self.handle(&text, &mut out, tx)?;
                    return Ok(());
                }
                Ok(_) if buf.ends_with(b"\n") => {
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    buf.clear();
                    if !self.handle(&text, &mut out, tx)? {
                        return Ok(());
                    }
                }
                Ok(_) => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e),
            }
            if buf.len() > MAX_LINE {
                send(&mut out, &ServerMsg::Error("Bericht te lang.".into()))?;
                return Ok(());
            }
            if let Some((at, taken)) = &self.pending {
                if taken.load(Ordering::Relaxed) {
                    self.pending = None;
                } else if at.elapsed() > TAKE_WITHIN {
                    self.pending = None;
                    send(&mut out, &ServerMsg::Error(NOT_RESPONDING.into()))?;
                }
            }
            if self.role == Some(Role::Mini) {
                self.push_status(&mut out)?;
            }
        }
    }

    /// Handles one line; `Ok(false)` closes the connection.
    fn handle(&mut self, line: &str, out: &mut UnixStream, tx: &Sender<Queued>) -> io::Result<bool> {
        if line.trim().is_empty() {
            return Ok(true);
        }
        let msg = match protocol::parse::<ClientMsg>(line) {
            Ok(m) => m,
            Err(e) => {
                send(out, &ServerMsg::Error(e))?;
                return Ok(true);
            }
        };
        if self.role.is_none() {
            let refusal = match msg {
                ClientMsg::Hello { version, role } if version == VERSION => {
                    self.role = Some(role);
                    if role == Role::Mini {
                        self.shared.minis.fetch_add(1, Ordering::Relaxed);
                        self.shared.wake(); // the UI starts publishing
                    }
                    return Ok(true);
                }
                ClientMsg::Hello { version, .. } => {
                    format!(
                        "Protocolversie {version} wordt niet ondersteund (deze Maatwerk spreekt versie {VERSION})."
                    )
                }
                _ => "Eerst hello sturen.".to_owned(),
            };
            send(out, &ServerMsg::Error(refusal))?;
            return Ok(false);
        }
        let req = match msg {
            ClientMsg::Hello { .. } => return Ok(true),
            ClientMsg::Action(a) => Request::Action(a),
            ClientMsg::Cmd(c) => Request::Cmd(c),
            ClientMsg::Open(p) => Request::Open(p),
        };
        let (at, taken) = (Instant::now(), Arc::new(AtomicBool::new(false)));
        let queued = Queued {
            req,
            at,
            desktop: false,
            taken: taken.clone(),
        };
        if tx.send(queued).is_err() {
            return Ok(false); // the UI is gone
        }
        self.pending.get_or_insert((at, taken));
        self.shared.wake();
        Ok(true)
    }

    fn push_status(&mut self, out: &mut UnixStream) -> io::Result<()> {
        let Some(st) = self.shared.status.lock().ok().and_then(|g| g.clone()) else {
            return Ok(());
        };
        let due = match &self.last_status {
            None => true,
            Some((last, at)) => {
                let gap = at.elapsed();
                gap >= STATUS_MAX_GAP || (!Arc::ptr_eq(last, &st) && gap >= STATUS_MIN_GAP)
            }
        };
        if due {
            send(out, &ServerMsg::Status(Box::new((*st).clone())))?;
            self.last_status = Some((st, Instant::now()));
        }
        Ok(())
    }

    /// `true` if a mini window left.
    fn leave(&mut self) -> bool {
        let mini = self.role == Some(Role::Mini);
        if mini {
            self.shared.minis.fetch_sub(1, Ordering::Relaxed);
        }
        mini
    }
}

fn send<T: serde::Serialize>(out: &mut UnixStream, msg: &T) -> io::Result<()> {
    out.write_all(protocol::line(msg).as_bytes())
}

/// Client side of a connection.
#[derive(Debug)]
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    /// Connects to `path` and says hello.
    pub fn connect(path: &Path, role: Role) -> io::Result<Client> {
        Client::hello(UnixStream::connect(path)?, role)
    }

    /// Says hello on a connected stream.
    pub fn hello(stream: UnixStream, role: Role) -> io::Result<Client> {
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let mut c = Client {
            writer: stream.try_clone()?,
            reader: BufReader::new(stream),
        };
        c.send(&ClientMsg::Hello {
            version: VERSION,
            role,
        })?;
        Ok(c)
    }

    /// Sends one message.
    pub fn send(&mut self, msg: &ClientMsg) -> io::Result<()> {
        send(&mut self.writer, msg)
    }

    /// A second handle for writing (the mini window reads on another thread).
    pub fn writer(&self) -> io::Result<UnixStream> {
        self.writer.try_clone()
    }

    /// Blocks for the next message; `Ok(None)` when the server closed the connection. Bad lines are skipped.
    pub fn recv(&mut self) -> io::Result<Option<ServerMsg>> {
        let mut line = String::new();
        loop {
            line.clear();
            if self.reader.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            match protocol::parse(&line) {
                Ok(m) => return Ok(Some(m)),
                Err(e) => tracing::warn!("IPC: {e}"),
            }
        }
    }
}

/// Single instance: hands `file` (if any) to the running instance on `stream`. `Ok(Some(refusal))` when that
/// instance answers with an error (Dutch); silence means it took the request.
pub fn forward(stream: UnixStream, file: Option<&Path>) -> io::Result<Option<String>> {
    let mut c = Client::hello(stream, Role::Ctl)?;
    if let Some(f) = file {
        c.send(&ClientMsg::Open(std::path::absolute(f)?))?;
    }
    c.reader.get_ref().set_read_timeout(Some(FORWARD_REPLY))?;
    match c.recv() {
        Ok(Some(ServerMsg::Error(e))) => Ok(Some(e)),
        Ok(_) => Ok(None),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes one message on a raw stream (the mini window's writer half).
pub fn send_on(out: &mut UnixStream, msg: &ClientMsg) -> io::Result<()> {
    send(out, msg)
}

/// A server on a socket in `dir` (tests).
#[cfg(test)]
pub fn test_server(dir: &Path) -> Server {
    match Server::bind(&dir.join("mw.sock")).expect("bind") {
        Bind::Server(s) => s,
        Bind::Running(_) => panic!("another server in {}", dir.display()),
    }
}

#[cfg(test)]
mod tests;
