//! Worker protocol v1, client side (DESIGN §6.3): one process per job, JSON lines over the worker's private
//! protocol fd (its original stdout), stderr into the job log.
//!
//! [`run`] spawns the worker (argv from `providers.toml`, no shell), at low priority (`nice 19`, idle I/O class)
//! with `OMP_NUM_THREADS` etc. set by the caller, sends one request and returns the `result` object. Progress
//! messages go to a callback. Lines that are not protocol messages (or belong to another id) are logged and
//! ignored. Cancelling: send `cancel`, close stdin, wait [`Timing::cancel_grace`]; then SIGTERM, wait
//! [`Timing::term_grace`]; then SIGKILL. A worker that exits without a result is an error with the tail of its
//! log; one killed by a SIGKILL we did not send (the kernel's OOM killer) is [`WorkerError::Killed`]. Protocol
//! lines are read as bytes (invalid UTF-8 is replaced, lines over [`MAX_LINE`] are dropped).
//!
//! Windows: no console window ([`no_console`]), the idle priority class instead of `nice 19`, and instead of
//! SIGTERM the whole process tree is ended (`kill_tree`: the venv's `python.exe` is a launcher that runs the real
//! interpreter as its child).
//!
//! [`check_file_name`] is the rule for names a worker returns (`result.files`): one plain path component.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use web_time::{Duration, Instant};

use serde_json::{Value, json};

/// Protocol version.
pub const PROTOCOL_VERSION: u64 = 1;
/// Longest protocol line kept (bytes); a longer one is dropped (and logged as unreadable).
pub const MAX_LINE: usize = 16 << 20;
/// How much of the end of a job log [`read_tail`] reads.
const TAIL_BYTES: u64 = 64 << 10;

/// How a worker is started.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerCommand {
    /// Program and arguments (placeholders already resolved).
    pub argv: Vec<String>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// `nice 19` and the idle I/O class (DESIGN §6.1).
    pub low_priority: bool,
    /// Grace periods when cancelling.
    pub timing: Timing,
}

/// Grace periods of the cancel sequence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    /// After `cancel` + closing stdin, before SIGTERM.
    pub cancel_grace: Duration,
    /// After SIGTERM, before SIGKILL.
    pub term_grace: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            cancel_grace: Duration::from_secs(2),
            term_grace: Duration::from_secs(2),
        }
    }
}

/// Why a job did not return a result.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum WorkerError {
    /// Cancelled by the app.
    #[error("geannuleerd")]
    Cancelled,
    /// The worker answered with an error.
    #[error("{message} ({code})")]
    Reported { code: String, message: String },
    /// The worker could not be started.
    #[error("kon niet starten: {0}")]
    Spawn(String),
    /// The worker exited (or closed its protocol fd) without a result.
    #[error("stopte zonder resultaat ({status}){tail}")]
    Crashed { status: String, tail: String },
    /// Killed by a SIGKILL the app did not send: on Linux the OOM killer.
    #[error("gestopt door SIGKILL van buitenaf (te weinig geheugen?){tail}")]
    Killed { tail: String },
}

/// `true` for a name a worker may return: one plain path component (no `/`, `\`, `..`, NUL; not empty, not
/// hidden). Everything else is refused before a file is moved into the cache.
pub fn check_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
        && name.len() <= 255
}

/// Runs one request (`method`, `params`) in a fresh worker process and returns its `result`. The cancel
/// sequence uses `cmd.timing`.
///
/// `log` receives the worker's stderr (appended, with a header line) and the protocol lines that were ignored.
/// `progress(fraction, message)` is called for every progress message. `cancel` is polled every 50 ms.
pub fn run(
    cmd: &WorkerCommand,
    id: &str,
    method: &str,
    params: Value,
    log: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> Result<Value, WorkerError> {
    let timing = cmd.timing;
    let Some((program, args)) = cmd.argv.split_first() else {
        return Err(WorkerError::Spawn("lege opdracht in providers.toml".into()));
    };
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| WorkerError::Spawn(format!("log {}: {e}", log.display())))?;
    let log_start = log_file.seek(SeekFrom::End(0)).unwrap_or(0);
    let _ = writeln!(log_file, "== {} {method}: {}", unix_time(), cmd.argv.join(" "));
    let stderr = log_file
        .try_clone()
        .map_err(|e| WorkerError::Spawn(format!("log: {e}")))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(cmd.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(stderr));
    // Before `lower_priority`: on Windows both are creation flags, and the latter sets them together.
    no_console(&mut command);
    if cmd.low_priority {
        lower_priority(&mut command);
    }
    let mut child = command
        .spawn()
        .map_err(|e| WorkerError::Spawn(format!("{program}: {e}")))?;
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel::<String>();
    let reader = std::thread::Builder::new()
        .name("maatwerk-worker-uit".into())
        .spawn(move || read_lines(stdout, &tx))
        .map_err(|e| WorkerError::Spawn(format!("thread: {e}")))?;

    let request = json!({"v": PROTOCOL_VERSION, "id": id, "method": method, "params": params});
    if let Some(s) = stdin.as_mut() {
        // A worker that dies at once shows up below as a crash (with its log).
        let _ = writeln!(s, "{request}").and_then(|()| s.flush());
    }

    let mut result: Option<Result<Value, WorkerError>> = None;
    let mut exited: Option<std::process::ExitStatus> = None;
    while result.is_none() {
        if cancel.load(Ordering::Relaxed) {
            stop(&mut child, stdin.take(), id, timing);
            let _ = reader.join();
            let _ = writeln!(log_file, "== geannuleerd");
            return Err(WorkerError::Cancelled);
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => {
                if let Some(r) = handle_line(&line, id, progress, &mut log_file) {
                    result = Some(r);
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if exited.is_none() {
                    exited = child.try_wait().ok().flatten();
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                // Protocol fd closed: the worker has exited (or is exiting) without a result.
                let (status, signalled) = wait_or_stop(&mut child, stdin.take(), id, timing);
                let _ = reader.join();
                let status = status.or(exited);
                let tail = log_tail(log, log_start);
                if !signalled && status.is_some_and(killed_by_sigkill) {
                    let _ = writeln!(
                        log_file,
                        "== gestopt door SIGKILL van buitenaf (te weinig geheugen?)"
                    );
                    return Err(WorkerError::Killed { tail });
                }
                return Err(WorkerError::Crashed {
                    status: status_text(status),
                    tail,
                });
            }
        }
    }
    // Answered: let it exit by itself (stdin EOF), else stop it.
    let _ = wait_or_stop(&mut child, stdin.take(), id, timing);
    let _ = reader.join();
    result.expect("set above")
}

/// One protocol line: progress → callback, result/error → `Some`. Anything else is logged and ignored.
fn handle_line(
    line: &str,
    id: &str,
    progress: &mut dyn FnMut(f32, &str),
    log: &mut File,
) -> Option<Result<Value, WorkerError>> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v @ Value::Object(_)) => v,
        _ => {
            let _ = writeln!(log, "== onleesbare protocolregel genegeerd: {}", clip(line, 200));
            return None;
        }
    };
    if msg.get("v").and_then(Value::as_u64) != Some(PROTOCOL_VERSION)
        || msg.get("id").and_then(Value::as_str) != Some(id)
    {
        let _ = writeln!(
            log,
            "== protocolregel van een ander verzoek genegeerd: {}",
            clip(line, 200)
        );
        return None;
    }
    if let Some(r) = msg.get("result") {
        return Some(Ok(r.clone()));
    }
    if let Some(e) = msg.get("error") {
        let field = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let code = field("code");
        if code == "cancelled" {
            return Some(Err(WorkerError::Cancelled));
        }
        return Some(Err(WorkerError::Reported {
            code: if code.is_empty() { "internal".into() } else { code },
            message: field("message"),
        }));
    }
    if let Some(p) = msg.get("progress").and_then(Value::as_f64) {
        let text = msg.get("message").and_then(Value::as_str).unwrap_or_default();
        progress((p as f32).clamp(0.0, 1.0), text);
    }
    None
}

/// Reads the protocol fd line by line as bytes: invalid UTF-8 is replaced (such a line is then logged and ignored
/// like any other unreadable line), a line longer than [`MAX_LINE`] is dropped up to its newline.
fn read_lines(stdout: impl Read, tx: &mpsc::Sender<String>) {
    let mut r = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut r).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let line = if buf.len() > MAX_LINE && buf.last() != Some(&b'\n') {
            if !skip_line(&mut r) {
                return;
            }
            format!("<regel langer dan {} MiB>", MAX_LINE >> 20)
        } else {
            let end = buf.len() - usize::from(buf.last() == Some(&b'\n'));
            String::from_utf8_lossy(&buf[..end]).into_owned()
        };
        if tx.send(line).is_err() {
            return;
        }
    }
}

/// Consumes the rest of a line; `false` at the end of the stream.
fn skip_line(r: &mut impl BufRead) -> bool {
    loop {
        let (done, n) = match r.fill_buf() {
            Ok([]) | Err(_) => return false,
            Ok(b) => match b.iter().position(|&c| c == b'\n') {
                Some(i) => (true, i + 1),
                None => (false, b.len()),
            },
        };
        r.consume(n);
        if done {
            return true;
        }
    }
}

/// Waits for the child to exit by itself (after closing stdin) for the cancel grace, else stops it. Returns the
/// exit status and whether the app had to signal it.
// wasm32 (the browser version, which never runs workers): `ChildStdin` there has no `Drop`.
#[cfg_attr(target_arch = "wasm32", allow(clippy::drop_non_drop))]
fn wait_or_stop(
    child: &mut Child,
    stdin: Option<ChildStdin>,
    id: &str,
    timing: Timing,
) -> (Option<std::process::ExitStatus>, bool) {
    drop(stdin);
    if let Some(s) = wait_for(child, timing.cancel_grace) {
        return (Some(s), false);
    }
    (stop(child, None, id, timing), true)
}

#[cfg(unix)]
fn killed_by_sigkill(s: std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    s.signal() == Some(libc::SIGKILL)
}

#[cfg(not(unix))]
fn killed_by_sigkill(_s: std::process::ExitStatus) -> bool {
    false
}

/// The cancel sequence: `cancel`, close stdin, grace; SIGTERM, grace; SIGKILL. Returns the exit status.
#[cfg_attr(target_arch = "wasm32", allow(clippy::drop_non_drop))]
fn stop(
    child: &mut Child,
    stdin: Option<ChildStdin>,
    id: &str,
    timing: Timing,
) -> Option<std::process::ExitStatus> {
    if let Some(mut s) = stdin {
        let msg = json!({"v": PROTOCOL_VERSION, "id": id, "method": "cancel"});
        let _ = writeln!(s, "{msg}").and_then(|()| s.flush());
        drop(s);
        if let Some(st) = wait_for(child, timing.cancel_grace) {
            return Some(st);
        }
    }
    if let Ok(Some(st)) = child.try_wait() {
        return Some(st);
    }
    terminate(child);
    if let Some(st) = wait_for(child, timing.term_grace) {
        return Some(st);
    }
    let _ = child.kill();
    child.wait().ok()
}

/// Polls `try_wait` for up to `d`.
fn wait_for(child: &mut Child, d: Duration) -> Option<std::process::ExitStatus> {
    let end = Instant::now() + d;
    loop {
        if let Ok(Some(s)) = child.try_wait() {
            return Some(s);
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn terminate(child: &Child) {
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: plain kill(2) on our own child, which has not been reaped yet (no `wait` succeeded), so the
        // pid cannot have been reused.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
}

/// Windows has no SIGTERM: the process and its children are ended at once.
#[cfg(not(unix))]
fn terminate(child: &Child) {
    kill_tree(child.id());
}

/// Windows: ends process `pid` and every process it started (`taskkill /T /F`; the venv's `python.exe` launcher
/// runs the real interpreter as a child, uv runs Python and build tools). `pid` must be a child of ours that is not
/// dropped yet (its open handle keeps the pid from being reused).
#[cfg(not(unix))]
pub fn kill_tree(pid: u32) {
    let taskkill = std::env::var_os("SystemRoot").map_or_else(
        || std::path::PathBuf::from("taskkill.exe"),
        |r| std::path::PathBuf::from(r).join("System32").join("taskkill.exe"),
    );
    let mut c = Command::new(taskkill);
    c.args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_console(&mut c);
    if let Err(e) = c.status() {
        tracing::warn!("taskkill {pid}: {e}");
    }
}

/// `nice 19` and the idle I/O scheduling class in the child, before exec (DESIGN §6.1).
#[cfg(unix)]
fn lower_priority(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child before exec and only makes two async-signal-safe system
    // calls; failures are ignored (a worker at normal priority still works).
    unsafe {
        command.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, 19);
            #[cfg(target_os = "linux")]
            {
                const IOPRIO_WHO_PROCESS: libc::c_long = 1;
                const IOPRIO_CLASS_IDLE: libc::c_long = 3;
                const IOPRIO_CLASS_SHIFT: libc::c_long = 13;
                const SELF: libc::c_long = 0;
                libc::syscall(
                    libc::SYS_ioprio_set,
                    IOPRIO_WHO_PROCESS,
                    SELF,
                    IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
                );
            }
            Ok(())
        });
    }
}

/// Windows: the idle priority class (the launcher's child inherits it), with [`no_console`]'s flag.
#[cfg(windows)]
fn lower_priority(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
    command.creation_flags(CREATE_NO_WINDOW | IDLE_PRIORITY_CLASS);
}

#[cfg(not(any(unix, windows)))]
fn lower_priority(_command: &mut Command) {}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows: the child gets no console window of its own (workers, uv, Python, MuseScore). Elsewhere nothing.
pub fn no_console(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn status_text(s: Option<std::process::ExitStatus>) -> String {
    match s {
        Some(s) => match s.code() {
            Some(c) => format!("exitcode {c}"),
            None => format!("{s}"),
        },
        None => "status onbekend".into(),
    }
}

/// The end of the log from byte `from` on: at most the last [`TAIL_BYTES`] (a cut first line is dropped), as text
/// (invalid UTF-8 replaced).
pub fn read_tail(log: &Path, from: u64) -> String {
    let mut bytes = Vec::new();
    let mut cut = false;
    if let Ok(mut f) = File::open(log) {
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let start = from.max(len.saturating_sub(TAIL_BYTES));
        cut = start > from;
        let _ = f.seek(SeekFrom::Start(start));
        let _ = f.take(TAIL_BYTES).read_to_end(&mut bytes);
    }
    let text = String::from_utf8_lossy(&bytes);
    match text.split_once('\n') {
        Some((_, rest)) if cut => rest.to_owned(),
        _ => text.into_owned(),
    }
}

/// The last lines this run wrote to the log (for the technical error in the logs).
fn log_tail(log: &Path, from: u64) -> String {
    let text = read_tail(log, from);
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with("== ") && !l.trim().is_empty())
        .collect();
    let tail = &lines[lines.len().saturating_sub(3)..];
    if tail.is_empty() {
        String::new()
    } else {
        format!(": {}", clip(&tail.join(" | "), 400))
    }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn unix_time() -> u64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::ui::test_support::temp_dir;
    use std::os::unix::fs::PermissionsExt;

    /// A fake worker: a shell script reading the request line from stdin.
    fn script(dir: &Path, name: &str, body: &str) -> WorkerCommand {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        WorkerCommand {
            argv: vec!["/bin/sh".into(), p.display().to_string()],
            env: vec![("OMP_NUM_THREADS".into(), "2".into())],
            // Normal priority: at nice 19 a fake worker gets no CPU within the short test graces when the machine
            // is loaded (other builds), which made the cancel tests flaky. The priority itself has its own test.
            low_priority: false,
            timing: fast(),
        }
    }

    fn fast() -> Timing {
        Timing {
            cancel_grace: Duration::from_millis(300),
            term_grace: Duration::from_millis(300),
        }
    }

    fn go(
        cmd: &WorkerCommand,
        log: &Path,
        cancel: &AtomicBool,
    ) -> (Result<Value, WorkerError>, Vec<(f32, String)>) {
        let mut seen = Vec::new();
        let r = run(
            cmd,
            "j1",
            "beats",
            json!({"input": "x"}),
            log,
            cancel,
            &mut |f, m| seen.push((f, m.to_owned())),
        );
        (r, seen)
    }

    #[test]
    fn progress_then_result_with_garbage_and_foreign_lines_ignored() {
        let d = temp_dir("worker");
        let cmd = script(
            d.path(),
            "ok.sh",
            r#"read req
echo "Loading model..." >&2
echo 'not json'
echo '{"v":1,"id":"other","progress":0.9}'
echo '{"v":1,"id":"j1","progress":0.5,"message":"tellen"}'
echo '{"v":1,"id":"j1","result":{"beats":[0.5,1.0],"downbeats":[0.5]}}'"#,
        );
        let log = d.path().join("logs/beats.log");
        let (r, seen) = go(&cmd, &log, &AtomicBool::new(false));
        assert_eq!(r.unwrap(), json!({"beats":[0.5,1.0],"downbeats":[0.5]}));
        assert_eq!(seen, vec![(0.5, "tellen".to_owned())]);
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("Loading model..."), "stderr in the log: {text}");
        assert!(
            text.contains("onleesbare protocolregel genegeerd: not json"),
            "{text}"
        );
    }

    #[test]
    fn the_request_arrives_as_one_json_line() {
        let d = temp_dir("worker");
        let cmd = script(
            d.path(),
            "echo.sh",
            r#"read req
printf '{"v":1,"id":"j1","result":%s}\n' "$req""#,
        );
        let (r, _) = go(&cmd, &d.path().join("l.log"), &AtomicBool::new(false));
        assert_eq!(
            r.unwrap(),
            json!({"v":1,"id":"j1","method":"beats","params":{"input":"x"}})
        );
    }

    #[test]
    fn reported_errors_and_crashes() {
        let d = temp_dir("worker");
        let err = script(
            d.path(),
            "err.sh",
            r#"read req
echo '{"v":1,"id":"j1","error":{"code":"oom","message":"geen geheugen"}}'"#,
        );
        let (r, _) = go(&err, &d.path().join("a.log"), &AtomicBool::new(false));
        assert_eq!(
            r.unwrap_err(),
            WorkerError::Reported {
                code: "oom".into(),
                message: "geen geheugen".into()
            }
        );
        let crash = script(
            d.path(),
            "crash.sh",
            r#"read req
echo '{"v":1,"id":"j1","progress":0.1}'
echo "Traceback: ModuleNotFoundError: torch" >&2
exit 3"#,
        );
        let (r, seen) = go(&crash, &d.path().join("b.log"), &AtomicBool::new(false));
        assert_eq!(seen.len(), 1);
        match r.unwrap_err() {
            WorkerError::Crashed { status, tail } => {
                assert_eq!(status, "exitcode 3");
                assert!(tail.contains("ModuleNotFoundError: torch"), "{tail}");
            }
            e => panic!("{e:?}"),
        }
        let missing = WorkerCommand {
            argv: vec![d.path().join("bestaat-niet").display().to_string()],
            env: vec![],
            low_priority: false,
            timing: fast(),
        };
        let (r, _) = go(&missing, &d.path().join("c.log"), &AtomicBool::new(false));
        assert!(matches!(r, Err(WorkerError::Spawn(_))), "{r:?}");
    }

    #[test]
    fn runs_at_low_priority_with_the_given_environment() {
        let d = temp_dir("worker");
        // Field 19 of /proc/<pid>/stat is the nice value.
        let mut cmd = script(
            d.path(),
            "env.sh",
            r#"read req
n=$(cut -d' ' -f19 /proc/$$/stat)
echo "{\"v\":1,\"id\":\"j1\",\"result\":{\"nice\":$n,\"omp\":\"$OMP_NUM_THREADS\"}}""#,
        );
        cmd.low_priority = true;
        let (r, _) = go(&cmd, &d.path().join("l.log"), &AtomicBool::new(false));
        assert_eq!(r.unwrap(), json!({"nice": 19, "omp": "2"}));
    }

    #[test]
    fn cancel_closes_stdin_and_a_polite_worker_stops_at_once() {
        let d = temp_dir("worker");
        // Reads stdin until EOF or a cancel line, then exits (like proto.py).
        let cmd = script(
            d.path(),
            "polite.sh",
            r#"read req
echo '{"v":1,"id":"j1","progress":0.1}'
while read line; do case "$line" in *cancel*) echo "cancel ontvangen" >&2; exit 0;; esac; done
exit 0"#,
        );
        // A long cancel grace: on a loaded machine the shell may need a while to react, and a SIGTERM would hide
        // whether it got the cancel line.
        let cmd = WorkerCommand {
            timing: Timing {
                cancel_grace: Duration::from_secs(10),
                term_grace: Duration::from_millis(300),
            },
            ..cmd
        };
        let cancel = AtomicBool::new(false);
        let log = d.path().join("l.log");
        let t0 = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                cancel.store(true, Ordering::Relaxed);
            });
            let (r, _) = go(&cmd, &log, &cancel);
            assert_eq!(r.unwrap_err(), WorkerError::Cancelled);
        });
        // It stopped by itself, before the cancel grace (10 s) ran out.
        assert!(
            t0.elapsed() < Duration::from_secs(8) * crate::ui::test_support::timing_slack(),
            "{:?}",
            t0.elapsed()
        );
        assert!(t0.elapsed() >= Duration::from_millis(200));
        assert!(
            std::fs::read_to_string(&log)
                .unwrap()
                .contains("cancel ontvangen")
        );
    }

    #[test]
    fn cancel_escalates_to_sigterm_then_sigkill() {
        let d = temp_dir("worker");
        // Both say they are ready (a progress line) before the cancel comes: the clock starts there.
        let ready = r#"echo '{"v":1,"id":"j1","progress":0.1}'"#;
        // Ignores the cancel line; exits on SIGTERM (and says so).
        let term = script(
            d.path(),
            "term.sh",
            &format!(
                "trap 'echo TERM-ontvangen >&2; exit 0' TERM\nread req\n{ready}\nwhile :; do sleep 0.05; done"
            ),
        );
        // Ignores the cancel line and SIGTERM: only SIGKILL stops it.
        let stubborn = script(
            d.path(),
            "stubborn.sh",
            &format!("trap '' TERM\nread req\n{ready}\nwhile :; do sleep 0.05; done"),
        );
        // The escalation steps can never come before their graces (300 ms each); the upper bound only catches a
        // hang, so a loaded machine cannot make this fail. Which step stopped it: the log.
        for (cmd, min, log) in [(&term, 300, "term.log"), (&stubborn, 600, "stubborn.log")] {
            let cancel = AtomicBool::new(false);
            let mut asked: Option<Instant> = None;
            let log = d.path().join(log);
            let r = run(cmd, "j1", "beats", json!({}), &log, &cancel, &mut |_, _| {
                cancel.store(true, Ordering::Relaxed);
                asked.get_or_insert_with(Instant::now);
            });
            let ms = asked.expect("ready").elapsed().as_millis();
            assert_eq!(r.unwrap_err(), WorkerError::Cancelled);
            assert!((min..15_000).contains(&ms), "{:?}: {ms} ms", cmd.argv);
            let text = std::fs::read_to_string(&log).unwrap();
            assert_eq!(text.contains("TERM-ontvangen"), cmd == &term, "{text}");
        }
    }

    #[test]
    fn a_sigkill_from_outside_is_reported_as_killed() {
        let d = temp_dir("worker");
        // Like the OOM killer: the worker dies of SIGKILL in the middle of the job.
        let cmd = script(
            d.path(),
            "oom.sh",
            r#"read req
echo '{"v":1,"id":"j1","progress":0.3,"message":"segment 9/58"}'
echo "Warning: You are sending unauthenticated requests to the HF Hub." >&2
kill -9 $$"#,
        );
        let log = d.path().join("l.log");
        let (r, _) = go(&cmd, &log, &AtomicBool::new(false));
        match r.unwrap_err() {
            WorkerError::Killed { tail } => assert!(tail.contains("HF Hub"), "{tail}"),
            e => panic!("{e:?}"),
        }
        assert!(
            std::fs::read_to_string(&log)
                .unwrap()
                .contains("SIGKILL van buitenaf")
        );
    }

    #[test]
    fn the_error_tail_comes_from_the_end_of_a_flooded_log() {
        let d = temp_dir("worker");
        // 40 000 lines (3.2 MB) of stderr noise, then the real error (the reviewer's flood probe).
        let cmd = script(
            d.path(),
            "flood.sh",
            r#"read req
awk 'BEGIN { for (i = 0; i < 40000; i++) printf "ruis regel %06d xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n", i }' >&2
printf '\377\376 niet-UTF-8\n' >&2
echo "LAATSTE echte fout: Killed" >&2
exit 3"#,
        );
        let log = d.path().join("l.log");
        std::fs::write(&log, "== een vorige run\nOUDE fout\n").unwrap();
        let (r, _) = go(&cmd, &log, &AtomicBool::new(false));
        match r.unwrap_err() {
            WorkerError::Crashed { status, tail } => {
                assert_eq!(status, "exitcode 3");
                assert!(tail.contains("LAATSTE echte fout: Killed"), "{tail}");
                assert!(
                    tail.contains("niet-UTF-8") && tail.contains("ruis regel 039999"),
                    "{tail}"
                );
            }
            e => panic!("{e:?}"),
        }
        assert!(std::fs::metadata(&log).unwrap().len() > 3_000_000);
        // A short log: only what this run wrote.
        let short = d.path().join("kort.log");
        std::fs::write(&short, "OUDE fout\n").unwrap();
        assert_eq!(read_tail(&short, 5), "fout\n");
        assert_eq!(log_tail(&short, 0), ": OUDE fout");
    }

    #[test]
    fn protocol_lines_are_bytes_with_a_size_cap() {
        let d = temp_dir("worker");
        // Invalid UTF-8 and a 17 MiB line on the protocol fd: both ignored, the job goes on (the reviewer's
        // non-UTF-8 probe stopped reading at the bad line, and the worker died of EPIPE).
        let cmd = script(
            d.path(),
            "bytes.sh",
            r#"read req
echo '{"v":1,"id":"j1","progress":0.1,"message":"x"}'
printf '\377\376 binair\n'
head -c 17825792 /dev/zero | tr '\0' 'x'
echo
echo '{"v":1,"id":"j1","progress":0.5,"message":"verder"}'
echo '{"v":1,"id":"j1","result":{"ok":true}}'"#,
        );
        let log = d.path().join("l.log");
        let (r, seen) = go(&cmd, &log, &AtomicBool::new(false));
        assert_eq!(r.unwrap(), json!({"ok": true}));
        assert_eq!(seen.len(), 2);
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("genegeerd: \u{fffd}\u{fffd} binair"), "{text}");
        assert!(text.contains("genegeerd: <regel langer dan 16 MiB>"), "{text}");
    }

    /// The real `proto.py` (system Python ≥ 3.9) whose handler fails while the app still holds stdin open: it
    /// must exit with code 1 and never abort in the interpreter shutdown ("Fatal Python error:
    /// _enter_buffered_busy", a core dump: the reviewer's held-stdin probe).
    #[test]
    fn a_failing_python_worker_exits_cleanly_while_stdin_is_open() {
        if Command::new("python3").arg("-V").output().is_err() {
            eprintln!("python3 ontbreekt: test overgeslagen");
            return;
        }
        let workers = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../workers");
        let code = format!(
            "import sys; sys.path.insert(0, {w:?})\nfrom maatwerk_workers import proto\n\
             def beats(params, job):\n    raise RuntimeError('x')\nproto.serve({{'beats': beats}})\n",
            w = workers.display().to_string()
        );
        for _ in 0..5 {
            let mut child = Command::new("python3")
                .args(["-I", "-c", &code])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            writeln!(stdin, r#"{{"v":1,"id":"j1","method":"beats","params":{{}}}}"#).unwrap();
            stdin.flush().unwrap();
            let out = child.wait_with_output().unwrap();
            drop(stdin);
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{err}");
            assert!(!err.contains("Fatal Python error"), "{err}");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(stdout.contains(r#""code": "internal""#), "{stdout}");
        }
    }

    #[test]
    fn file_names_must_be_one_plain_component() {
        for ok in ["vocals.flac", "drums.wav", "a b.flac"] {
            assert!(check_file_name(ok), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../x.flac",
            "a/b.flac",
            "a\\b.flac",
            "/etc/passwd",
            ".hidden",
            "x\0y",
        ] {
            assert!(!check_file_name(bad), "{bad:?}");
        }
    }
}
