//! "Uit de gekoppelde partituur": the linked `.mscz` exported to MIDI with the MuseScore CLI (DESIGN §9).
//!
//! The command is `musescore` in `settings.toml` or the settings window: one program (`"~/bin/mscore"`, the
//! workstation's headless wrapper; a path with spaces stays one path) or a list (`["flatpak", "run",
//! "org.musescore.MuseScore"]`); without it, on Windows MuseScore 4's default install
//! (`%ProgramFiles%\MuseScore 4\bin\MuseScore4.exe`) if it is there, then `mscore` on the PATH, then on Linux the
//! Flatpak (Flathub's id `org.musescore.MuseScore`, then `org.musescore.MuseScore4`). Each is run as `<command> -o <out>.mid <score>.mscz`
//! until one writes the file ([`version`] runs `<command> --version` the same way, for the settings' test button). The export lands in the analysis cache as `midi/<sha256 of the .mscz>.mid`, so an
//! unchanged score is not exported again; the Flatpak's default `filesystems=home` reaches both the score and the
//! cache.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::analysis::cache::sha256_file;

/// Flatpak ids of MuseScore 4 (Flathub's first).
pub const FLATPAK_IDS: [&str; 2] = ["org.musescore.MuseScore", "org.musescore.MuseScore4"];
/// How long one export may take.
pub const TIMEOUT: Duration = Duration::from_secs(120);

/// How long `--version` may take (a Flatpak's first start is slow).
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

/// The commands to try, in order: the configured one (program and arguments), else the defaults.
pub fn commands(configured: Option<&[String]>) -> Vec<Vec<String>> {
    if let Some(c) = configured.filter(|c| c.first().is_some_and(|p| !p.trim().is_empty())) {
        return vec![c.to_vec()];
    }
    let mut out = Vec::new();
    if cfg!(windows) {
        let exe = std::env::var_os("ProgramFiles")
            .map(|p| {
                PathBuf::from(p)
                    .join("MuseScore 4")
                    .join("bin")
                    .join("MuseScore4.exe")
            })
            .filter(|p| p.is_file());
        out.extend(exe.map(|p| vec![p.display().to_string()]));
    }
    out.push(vec!["mscore".to_owned()]);
    if cfg!(target_os = "linux") {
        for id in FLATPAK_IDS {
            out.push(vec!["flatpak".into(), "run".into(), id.into()]);
        }
    }
    out
}

/// Where the export of `mscz` is cached: `{cache_root}/midi/<sha256 of its bytes>.mid`.
pub fn cached_path(cache_root: &Path, mscz: &Path) -> Result<PathBuf, String> {
    let hash = sha256_file(mscz).map_err(|e| format!("{e:#}"))?;
    Ok(cache_root.join("midi").join(format!("{hash}.mid")))
}

/// Runs `cmd args` (stdin closed) for at most `timeout`: its exit status (`None` = too slow, killed) and its
/// standard output, or why it did not start (Dutch, naming the command).
fn run(cmd: &[String], args: &[&OsStr], timeout: Duration) -> Result<(Option<ExitStatus>, String), String> {
    let name = cmd.join(" ");
    let child = crate::analysis::worker::no_console(&mut Command::new(&cmd[0]))
        .args(&cmd[1..])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(format!("{name} (niet gevonden)")),
        Err(e) => return Err(format!("{name} ({e})")),
    };
    // Read the output on the side: a full pipe must not stall the program.
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = stdout.as_mut() {
            let _ = o.take(64 * 1024).read_to_string(&mut s);
        }
        s
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    Ok((status, reader.join().unwrap_or_default()))
}

/// Exports `mscz` to `out` (a `.mid`) with the first command that works. Dutch error naming what was tried.
pub fn export(
    mscz: &Path,
    out: &Path,
    configured: Option<&[String]>,
    timeout: Duration,
) -> Result<(), String> {
    convert(mscz, out, configured, timeout).map_err(|tried| {
        format!(
            "MuseScore kon de MIDI niet maken; geprobeerd: {}. Zet het juiste commando bij Instellingen \
             (MuseScore-commando) of exporteer de MIDI zelf in MuseScore.",
            tried.join(", ")
        )
    })
}

/// Converts `src` to `out` with the first command that works: `<command> -o <out> <src>`; MuseScore picks the
/// format from `out`'s extension (`.mid`, `.mscz`, `.pdf`, …). Written under a temporary name and renamed, so
/// `out` is never half written. On failure: what was tried, one Dutch entry per command (MS1's MIDI export, MS2's
/// empty score).
pub fn convert(
    src: &Path,
    out: &Path,
    configured: Option<&[String]>,
    timeout: Duration,
) -> Result<(), Vec<String>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = out.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)
        .map_err(|e| vec![format!("{} kon niet gemaakt worden: {e}", dir.display())])?;
    let stem = out
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = out
        .extension()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // MuseScore picks the format from the extension: the temporary name ends in the same one. Unique per call
    // (two exports of the same score at once must not share it).
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{stem}.tmp-{}-{n}.{ext}", std::process::id()));
    let mut tried = Vec::new();
    for cmd in commands(configured) {
        let name = cmd.join(" ");
        let _ = std::fs::remove_file(&tmp);
        let status = match run(
            &cmd,
            &[OsStr::new("-o"), tmp.as_os_str(), src.as_os_str()],
            timeout,
        ) {
            Ok((status, _)) => status,
            Err(e) => {
                tried.push(e);
                continue;
            }
        };
        let written = std::fs::metadata(&tmp).is_ok_and(|m| m.len() > 0);
        match status {
            Some(s) if s.success() && written => {
                return std::fs::rename(&tmp, out)
                    .map_err(|e| vec![format!("{} kon niet bewaard worden: {e}", out.display())]);
            }
            Some(s) if s.success() => tried.push(format!("{name} (schreef niets)")),
            Some(s) => tried.push(format!("{name} (fout {})", s.code().unwrap_or(-1))),
            None => tried.push(format!("{name} (duurde te lang)")),
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(tried)
}

/// `<command> --version` with the first command that answers: `(its first output line, the command)`, or a Dutch
/// error naming what was tried (the settings window's test button).
pub fn version(configured: Option<&[String]>, timeout: Duration) -> Result<(String, String), String> {
    let mut tried = Vec::new();
    for cmd in commands(configured) {
        let name = cmd.join(" ");
        match run(&cmd, &[OsStr::new("--version")], timeout) {
            Ok((Some(s), out)) if s.success() => {
                let line = out.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                return Ok((line.to_owned(), name));
            }
            Ok((Some(s), _)) => tried.push(format!("{name} (fout {})", s.code().unwrap_or(-1))),
            Ok((None, _)) => tried.push(format!("{name} (duurde te lang)")),
            Err(e) => tried.push(e),
        }
    }
    Err(format!(
        "Geen MuseScore gevonden; geprobeerd: {}.",
        tried.join(", ")
    ))
}
