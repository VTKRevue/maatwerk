//! User interface (DESIGN §7): main window, app controller, input. WP4.
//!
//! - [`controller`]: egui-free app controller (state, undo, engine sync, autosave, loading).
//! - [`engine`]: engine selection ([`engine::start`]) and the [`engine::FakeEngine`].
//! - [`app`]: the main window per layout 1 "Mengtafel onderaan": [`topbar`], [`timeline`] (overview + lanes),
//!   [`console`] (mixer), [`menu`] (☰ and its windows), [`eq`] (EQ panel and thumbnails), [`overlay`] (`?`) with
//!   [`keys`] (own shortcuts), [`piano`] (drawer), [`settings`] (window, config folder), [`input`] (keyboard),
//!   [`theme`]; [`start`] (the start screen in the empty window); [`tour`] (the "Rondleiding").
//! - [`demo`]: `MAATWERK_DEMO=1`, a synthetic song without audio.
//! - [`remote`]: IPC glue (single instance, requests, mini-window process); [`mini`]: the mini window
//!   (`maatwerk --mini`, its own process). Unix only.
//!
//! Environment: `MAATWERK_RENDERER=wgpu` (default glow; wgpu is also tried if glow fails to start),
//! `MAATWERK_ENGINE=fake`, `MAATWERK_DEMO=1` (+ `MAATWERK_DEMO_SCENE=…`), `MAATWERK_NOVSYNC=1` (headless Xvnc:
//! its fake vblank paces at ~1 Hz), `MAATWERK_TIMING=1` (print the time to the first frame).

pub mod app;
pub mod calibrate;
pub mod console;
pub mod controller;
pub mod demo;
pub mod diagnose;
pub mod drum_hits;
pub mod empty_score;
pub mod engine;
pub mod eq;
pub mod grid_edit;
pub mod input;
pub mod keys;
pub mod link_dialog;
pub mod loop_strip;
pub mod melding;
pub mod menu;
pub mod midi;
#[cfg(unix)]
pub mod mini;
pub mod notes;
pub mod overlay;
pub mod package;
pub mod piano;
#[cfg(unix)]
pub mod remote;
pub mod score;
pub mod selection_spectrum;
pub mod settings;
pub mod show;
pub mod start;
pub mod support;
pub mod theme;
pub mod timeline;
pub mod topbar;
pub mod tour;
pub mod web_bar;

#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
#[cfg(all(test, unix))]
mod tests_analysis;
#[cfg(test)]
mod tests_eq;
#[cfg(test)]
mod tests_integration;
#[cfg(test)]
mod tests_loops;
#[cfg(all(test, unix))]
mod tests_midi;
#[cfg(all(test, unix))]
mod tests_moves;
#[cfg(test)]
mod tests_notes;
#[cfg(test)]
mod tests_package;
#[cfg(test)]
mod tests_parts;
#[cfg(test)]
mod tests_piano_keys;
#[cfg(test)]
mod tests_playback_p3;
#[cfg(all(test, unix))]
mod tests_remote;
#[cfg(test)]
mod tests_show;
#[cfg(test)]
mod tests_stems;
#[cfg(test)]
mod tests_support;
#[cfg(test)]
mod tests_tour;

use std::path::PathBuf;
#[cfg(not(target_arch = "wasm32"))]
use web_time::Instant;

#[cfg(unix)]
use crate::control;
use app::MaatwerkApp;
#[cfg(not(target_arch = "wasm32"))]
use controller::Controller;

/// Wayland app id / X11 WM_CLASS (DESIGN 0.2.1: the portal needs ≥ 2 segments).
pub const APP_ID: &str = "be.revue.Maatwerk";

/// Minimum window width: GNOME tiles a window to half of a 1920 px screen (960 px less its borders).
pub const MIN_WIDTH: f32 = 900.0;

/// The desktop's window around the app (the browser version's is `crate::web::WebApp`).
#[cfg(not(target_arch = "wasm32"))]
struct EframeApp(MaatwerkApp);

#[cfg(not(target_arch = "wasm32"))]
impl eframe::App for EframeApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // Diagnostics: CPU time of the previous frame (eframe measures it without the vsync wait).
        if let Some(s) = frame.info().cpu_usage {
            let playing = self.0.ctrl.playing();
            let input = ui.input(|i| !i.events.is_empty() || i.pointer.is_moving() || i.pointer.any_down());
            crate::diag::global().ui_frame(s * 1000.0, playing, !playing && !input);
        }
        self.0.ui(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.0.ctrl.piano_hold(None);
        // A calibration running: the song's click goes back before it is saved.
        self.0.ctrl.finish_calibration(false);
        self.0.ctrl.flush_save_on_exit();
        self.0.ctrl.remember_song();
        if let Some(e) = self.0.ctrl.save_error() {
            tracing::error!("wijzigingen niet bewaard bij afsluiten: {e}");
            eprintln!("maatwerk: wijzigingen niet bewaard: {e}");
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }
}

/// Builds the main window state: engine, controller, and the song to open ([`open_at_start`]). Desktop only (the
/// browser version: [`crate::web::new_app`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn build_app(file: Option<PathBuf>, t0: Instant) -> MaatwerkApp {
    let (engine, kind) = engine::start();
    crate::diag::global().set_engine(engine.stats_source());
    let ctrl = Controller::new(engine, kind);
    let mut app = MaatwerkApp::new(ctrl).with_start_time(t0);
    if let Some(dir) = crate::settings::config_dir_for(demo::requested()) {
        app.load_config(dir);
    }
    // Analysis on this computer (S1): never for the demo, and only where its parts were shipped (an installer, or
    // `analysis/` next to the program in a release archive), so no banner offers an installation that cannot work.
    if !demo::requested() {
        match (
            crate::analysis::setup::DataDir::from_env_with_bundle(),
            crate::analysis::cache_root(),
        ) {
            (Ok(data), Ok(root)) if !data.shipped() => {
                tracing::info!(
                    "geen analyse op deze computer: {} ontbreekt",
                    data.workers.display()
                );
                app.ctrl.cache_root = Some(root);
            }
            (Ok(data), Ok(root)) => {
                let (providers, issues) =
                    crate::analysis::providers::Providers::load(app.config_dir.as_deref());
                if !issues.is_empty() {
                    app.ctrl
                        .error(format!("{} (standaard gebruikt)", issues.join("; ")));
                }
                app.ctrl.enable_local_analysis(data, root, providers);
            }
            (Err(e), _) | (_, Err(e)) => tracing::warn!("geen analyse op deze computer: {e:#}"),
        }
    }
    app.ctrl.state_dir = crate::sessie::state_dir_for(demo::requested());
    // The tour is offered once, the first time a song is open (never in the demo: its scenes are screenshots).
    app.tour.auto_offer = !demo::requested();
    open_at_start(app, file, demo::requested())
}

/// What the window opens at the start: the demo; the file argument; else the last project of `sessie.json` (with
/// its last song) or the last song, if it still exists (DESIGN 0.4.0 step 1b, step 2), or nothing (the start
/// screen).
pub fn open_at_start(mut app: MaatwerkApp, file: Option<PathBuf>, demo: bool) -> MaatwerkApp {
    if demo {
        app.open_demo();
        return app.with_scene(demo::Scene::from_env());
    }
    let last = || {
        let dir = app.ctrl.state_dir.as_deref()?;
        crate::sessie::Sessie::load(dir).startup()
    };
    if let Some(f) = file.or_else(last) {
        app.ctrl.open_path(f);
        if std::env::var_os("MAATWERK_DEMO_SCENE").is_some() {
            app = app.with_scene(demo::Scene::from_env());
        }
    }
    app
}

#[cfg(not(target_arch = "wasm32"))]
fn native_options(renderer: eframe::Renderer) -> eframe::NativeOptions {
    let mut o = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Maatwerk")
            .with_app_id(APP_ID)
            .with_inner_size([1600.0, 1000.0])
            // Fits a 1366×768 or 720p screen with GNOME's bars, and a half-screen tile on a 1920 px screen.
            .with_min_inner_size([MIN_WIDTH, 600.0]),
        renderer,
        ..Default::default()
    };
    if std::env::var_os("MAATWERK_NOVSYNC").is_some() {
        o.glow_options.vsync = false;
        o.wgpu_options.surface.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
    }
    if let Some(size) = std::env::var("MAATWERK_WINDOW_SIZE").ok().and_then(|s| {
        let (w, h) = s.split_once('x')?;
        Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
    }) {
        o.viewport = o.viewport.with_inner_size(size).with_position([0.0, 0.0]);
    }
    o
}

#[cfg(unix)]
type Ipc = Option<control::Server>;
#[cfg(all(not(unix), not(target_arch = "wasm32")))]
type Ipc = ();

#[cfg(not(target_arch = "wasm32"))]
fn run_with(
    renderer: eframe::Renderer,
    file: Option<PathBuf>,
    t0: Instant,
    ipc: Ipc,
) -> Result<(), eframe::Error> {
    eframe::run_native(
        "Maatwerk",
        native_options(renderer),
        Box::new(move |_cc| {
            let app = build_app(file, t0);
            #[cfg(unix)]
            let app = {
                let mut app = app;
                app.remote = ipc.map(remote::Remote::new);
                // B3: media keys and global shortcuts, into the IPC server's queue (the demo never asks GNOME
                // for keys).
                let bind = app.ctrl.settings.global_shortcuts && !demo::requested();
                app.desktop = (app.remote.as_ref()).map(|r| control::Desktop::start(r.requests(), bind));
                app
            };
            #[cfg(not(unix))]
            let () = ipc;
            Ok(Box::new(EframeApp(app)))
        }),
    )
}

/// Start the main window, optionally opening `file`. If Maatwerk already runs, `file` goes there instead.
#[cfg(not(target_arch = "wasm32"))]
pub fn run(file: Option<PathBuf>) -> anyhow::Result<()> {
    let t0 = Instant::now(); // tracing is initialised by main.rs
    #[cfg(unix)]
    let ipc = match remote::claim(file.as_deref()) {
        remote::Claim::Forwarded => return Ok(()),
        remote::Claim::Refused(e) => anyhow::bail!(e),
        remote::Claim::Serve(s) => s,
    };
    #[cfg(not(unix))]
    let ipc = ();
    // Self-measurement for the diagnostics report (DESIGN §11); only in the process with the main window.
    crate::diag::start_sampler();
    let wgpu_asked = std::env::var("MAATWERK_RENDERER").is_ok_and(|v| v.eq_ignore_ascii_case("wgpu"));
    if wgpu_asked {
        return run_with(eframe::Renderer::Wgpu, file, t0, ipc)
            .map_err(|e| anyhow::anyhow!("Het venster kon niet starten (wgpu): {e}"));
    }
    // The server is dropped with the failed attempt, so the wgpu child below can claim the socket.
    match run_with(eframe::Renderer::Glow, file, t0, ipc) {
        Ok(()) => Ok(()),
        Err(e) => {
            // winit cannot create a second event loop in one process: retry wgpu in a child process.
            tracing::warn!("glow startte niet ({e}); ik probeer wgpu");
            let exe = std::env::current_exe()?;
            let status = std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .env("MAATWERK_RENDERER", "wgpu")
                .status()
                .map_err(|e2| anyhow::anyhow!("Het venster kon niet starten: glow: {e}; wgpu: {e2}"))?;
            if status.success() {
                Ok(())
            } else {
                anyhow::bail!("Het venster kon niet starten: glow: {e}; wgpu: {status}")
            }
        }
    }
}
