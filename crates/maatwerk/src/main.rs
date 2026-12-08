//! Maatwerk binary (DESIGN.md §2.1).
//!
//! Module ownership during phase 1 (one owner per module; cross-module contracts change only via the
//! orchestrator): `ui` (WP4: windows, app controller, input), `session` (contract; implemented by WP5),
//! `analysis` (WP5: import, cache, alignment), `project_io` (WP5: atomic save/load).
// Windows release builds open no console window next to the app; `attach_console` gives the command-line uses one.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod analysis;
#[cfg(unix)]
mod control;
mod diag;
mod midi;
mod package;
mod project_io;
mod score;
mod sessie;
mod session;
mod settings;
mod show;
mod support;
mod ui;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "maatwerk",
    version,
    about = "Maatwerk: nummers uitschrijven op het gehoor"
)]
struct Cli {
    /// Audio file, `<nummer>.maatwerk.json`, a folder of stems (S3: one track per audio file), a
    /// `.maatwerkproject` (a show: its last song opens) or a `.maatwerkpakket` (unpacked once, or it updates its
    /// show) to open.
    file: Option<PathBuf>,
    /// Print versions and build information, then exit.
    #[arg(long)]
    diagnose: bool,
    /// The mini window (DESIGN §7.2); the main window starts it (Ctrl+M).
    #[cfg(unix)]
    #[arg(long, conflicts_with = "file")]
    mini: bool,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Import an analysis folder (from the workstation or a `pipeline/` work folder) into the cache of a song.
    ImportAnalysis {
        /// Analysis folder: a Maatwerk cache folder with `manifest.json`, or a legacy folder with
        /// `vocals/drums/bass/other.wav` and optionally `beats.json`/`bars.json`.
        dir: PathBuf,
        /// The song's audio file (or its `.maatwerk.json`); required for legacy folders.
        #[arg(long)]
        audio: Option<PathBuf>,
    },
    /// Install the Python environment for the analysis on this computer (uv, PyTorch CPU, Demucs, beat_this)
    /// into the data folder (`$MAATWERK_DATA_DIR`, default `~/.local/share/maatwerk`). Idempotent.
    SetupAnalysis,
    /// Analyse a song headless with the same jobs as the app (beats, then stems) into the analysis cache.
    #[command(alias = "analyse")]
    Analyze {
        /// The song's audio file.
        audio: PathBuf,
        /// Demucs model: `htdemucs_ft` (good, default from the settings) or `htdemucs` (fast).
        #[arg(long, value_parser = ["htdemucs_ft", "htdemucs"])]
        model: Option<String>,
        /// Run every job again, also when the cache already has its result.
        #[arg(long)]
        force: bool,
    },
}

// Debug builds: the RT audio callback runs under `assert_no_alloc`, which only bites with this allocator.
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    attach_console();
    {
        use tracing_subscriber::prelude::*;
        let filter = tracing_subscriber::EnvFilter::try_from_env("MAATWERK_LOG")
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,maatwerk=info"));
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_filter(filter),
            )
            // The last warnings and errors for the diagnostics report (DESIGN §11).
            .with(diag::LogLayer.with_filter(tracing_subscriber::filter::LevelFilter::WARN))
            .init();
    }
    install_panic_hook();
    let cli = Cli::parse();
    if cli.diagnose {
        for line in diag::report::version_lines() {
            println!("{line}");
        }
        return Ok(());
    }
    #[cfg(unix)]
    if cli.mini {
        return ui::mini::run();
    }
    match cli.command {
        Some(Cmd::ImportAnalysis { dir, audio }) => analysis::import_cli(&dir, audio.as_deref()),
        Some(Cmd::SetupAnalysis) => analysis::setup::setup_cli(),
        Some(Cmd::Analyze { audio, model, force }) => {
            analysis::orchestrator::analyze_cli(&audio, model.as_deref(), force)
        }
        None => ui::run(cli.file),
    }
}

/// Windows: print into the terminal Maatwerk was started from, if any (`maatwerk --version`, `--diagnose`, the
/// subcommands and their errors); started from Explorer there is none and nothing happens.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: a plain Win32 call without pointers; failure (no parent console, or one already) is harmless.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// DESIGN §11: every panic writes a crash report (message, thread, backtrace) to
/// `{state}/log/crash-<unix time>.txt` (`~/.local/state/maatwerk/log/…`) and names it on stderr, then runs the default hook.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("?").to_owned();
        let backtrace = std::backtrace::Backtrace::force_capture();
        let text = format!(
            "Maatwerk {} — crash in thread '{thread}'\n{info}\n\n{backtrace}\n",
            env!("CARGO_PKG_VERSION")
        );
        if let Some(dir) = log_dir() {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let path = dir.join(format!("crash-{secs}.txt"));
            if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&path, &text).is_ok() {
                eprintln!("Maatwerk: crashrapport geschreven naar {}", path.display());
            }
        }
        default(info);
    }));
}

/// `{state}/log`: `~/.local/state/maatwerk/log` on Linux (DESIGN §5 directories; `$MAATWERK_STATE_DIR` moves it).
fn log_dir() -> Option<PathBuf> {
    Some(sessie::state_dir()?.join("log"))
}
