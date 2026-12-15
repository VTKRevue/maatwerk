//! The app's part of the diagnostics report (DESIGN §11; ☰ → "Probleem melden…", `ui::support`, writes it): screen,
//! audio device, session, settings. The measurements themselves come from [`crate::diag`].

use mw_audio::facade::{LoadState, Transport};
use mw_core::mixer::{Eq, Track};
use mw_core::project::AudioSource;
use mw_core::time::format_time;

use super::app::MaatwerkApp;
use crate::analysis::setup::EnvStatus;
use crate::diag::{self, report::AppInfo};

/// Window and screen as egui saw them in the last frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenInfo {
    /// Window content size in points.
    pub window_pt: [f32; 2],
    /// Pixels per point (the scale).
    pub ppp: f32,
    /// Monitor size in points, if the platform reports it.
    pub monitor_pt: Option<[f32; 2]>,
}

impl ScreenInfo {
    pub fn from_ctx(ctx: &egui::Context) -> Self {
        let r = ctx.content_rect();
        Self {
            window_pt: [r.width(), r.height()],
            ppp: ctx.pixels_per_point(),
            monitor_pt: ctx.input(|i| i.viewport().monitor_size).map(|m| [m.x, m.y]),
        }
    }
}

/// The report as it would be written now.
pub fn report_text(app: &MaatwerkApp) -> String {
    diag::report::render(diag::global(), &app_info(app), diag::unix_now())
}

fn eq_text(eq: &Eq) -> String {
    let bands: Vec<String> = eq
        .bands
        .iter()
        .map(|b| format!("{} {:.0} Hz", b.type_label(), b.freq()))
        .collect();
    match (bands.is_empty(), eq.bypass) {
        (true, _) => "EQ uit".to_owned(),
        (false, bypass) => format!(
            "EQ {} band(en){}: {}",
            bands.len(),
            if bypass { " (omzeild)" } else { "" },
            bands.join(", ")
        ),
    }
}

/// One track: name, role, gain, channel mode, whether it is heard now (`mixer::audibility`: mute, the fader at its
/// bottom, solo, the original/stems switch) and why, and its EQ.
fn track_text(t: &Track, audible: bool) -> String {
    let mut flags = vec![if audible { "hoorbaar" } else { "stil" }];
    if t.mute {
        flags.push("gedempt");
    } else if t.muted() {
        flags.push("fader op −∞");
    }
    if t.solo {
        flags.push("solo");
    }
    format!(
        "{} ({:?}): {:+.1} dB, {:?}, {}; {}",
        if t.name.is_empty() { t.id.as_str() } else { &t.name },
        t.role,
        t.gain_db,
        t.channel,
        flags.join(", "),
        eq_text(&t.eq)
    )
}

/// The analysis on this computer (S1): the environment, its data folder, the running and queued jobs.
fn analysis_lines(app: &MaatwerkApp) -> Vec<String> {
    let ctrl = &app.ctrl;
    let Some(data) = &ctrl.analysis.data else {
        return vec!["analyse-omgeving: niet ingeschakeld (geen datamap)".to_owned()];
    };
    let env = match ctrl.analysis.env {
        Some(EnvStatus::Ready) => "klaar",
        Some(EnvStatus::Outdated) => "verouderd (opnieuw installeren)",
        Some(EnvStatus::Missing) | None => "niet geïnstalleerd",
    };
    let job = ctrl.analysis_status().map_or("geen".to_owned(), |s| s.text);
    vec![
        format!("analyse-omgeving: {env}; datamap: {}", data.root.display()),
        format!("analysetaak: {job}; in de wachtrij: {}", ctrl.analysis_queued()),
    ]
}

/// Screen, audio, session and settings lines for [`diag::report::render`].
pub fn app_info(app: &MaatwerkApp) -> AppInfo {
    let mut info = AppInfo::default();
    let renderer = std::env::var("MAATWERK_RENDERER").unwrap_or_else(|_| "glow".to_owned());
    match app.screen {
        Some(s) => info.screen.push(format!(
            "venster: {:.0}×{:.0} pt, schaal {:.2} ({:.0}×{:.0} px), monitor: {}; renderer: {renderer}",
            s.window_pt[0],
            s.window_pt[1],
            s.ppp,
            s.window_pt[0] * s.ppp,
            s.window_pt[1] * s.ppp,
            s.monitor_pt
                .map_or("onbekend".to_owned(), |m| format!("{:.0}×{:.0} pt", m[0], m[1])),
        )),
        None => info
            .screen
            .push(format!("venster: onbekend; renderer: {renderer}")),
    }

    let ctrl = &app.ctrl;
    let st = ctrl.status();
    info.audio.push(format!("engine: {}", ctrl.engine_kind.label()));
    match &st.device {
        Some(d) => info.audio.push(format!(
            "apparaat: {}, {} Hz, buffer {}, latentie {:.1} ms (incl. instelling {:+.0} ms)",
            d.name,
            d.sample_rate,
            d.buffer_frames.map_or("onbekend".to_owned(), |b| format!(
                "{b} frames ({:.1} ms)",
                b as f64 * 1000.0 / d.sample_rate.max(1) as f64
            )),
            d.latency_ms,
            ctrl.settings.output_latency_ms
        )),
        None => info.audio.push("apparaat: geen".to_owned()),
    }
    info.audio
        .push(format!("xruns sinds start: {}; epoch {}", st.xruns, st.epoch));
    if let Some(e) = &st.last_error {
        info.audio.push(format!("laatste melding: {e}"));
    }

    let s = &mut info.session;
    match &ctrl.session {
        None => s.push("Geen nummer open.".to_owned()),
        Some(sess) => {
            let p = &ctrl.state.project;
            s.push(format!("nummer: {}", sess.title));
            s.push(format!("projectbestand: {}", sess.project_path.display()));
            match &p.audio {
                AudioSource::Single { path, .. } => s.push(format!("audio: {path}")),
                AudioSource::StemsFolder { tracks, .. } => {
                    s.push(format!("audio: map met {} sporen", tracks.len()))
                }
            }
            s.push(format!("duur: {}", format_time(ctrl.song_end().secs())));
            if let Some(a) = &p.analysis {
                s.push(format!(
                    "analyse: cache {}, scheiding {}",
                    a.cache_key.as_deref().unwrap_or("-"),
                    a.stems_model.as_deref().unwrap_or("-")
                ));
            }
            s.push(match &p.grid {
                Some(g) => format!("rooster: {} maten ({:?})", g.bar_count(), g.source),
                None => "rooster: geen".to_owned(),
            });
            if let Some(fit) = ctrl.tempo_fit() {
                s.push(crate::analysis::tempo_line(&fit, p.grid.as_ref()));
            }
            if let Some(off) = ctrl.grid_offset_s() {
                s.push(format!(
                    "analyserooster: tellen {:+.0} ms naar de drumslagen geschoven",
                    off * 1000.0
                ));
            }
            if let Some(score) = &p.score {
                s.push(format!("partituur: {}", score.path));
            }
            s.push(format!("sporen ({}):", p.tracks.len()));
            let heard = ctrl.tracks_heard();
            for (t, audible) in p.tracks.iter().zip(heard) {
                s.push(format!("  {}", track_text(t, audible)));
            }
            s.push(format!(
                "master: {:+.1} dB; {}",
                p.master.gain_db,
                eq_text(&p.master.eq)
            ));
            let pitch = &p.playback.pitch;
            s.push(format!(
                "snelheid: {:.0} %; toonhoogte: {:+} halve tonen {:+} cent (engine: {:.0} %, {:+.2} halve tonen)",
                p.playback.speed * 100.0,
                pitch.semitones,
                pitch.cents,
                st.speed * 100.0,
                st.pitch_semitones
            ));
            s.push(match &ctrl.state.active_loop {
                Some(l) => format!(
                    "loop: {} – {} ({}), doorgang {}",
                    format_time(l.start.secs()),
                    format_time(l.end.secs()),
                    if ctrl.state.loop_enabled { "aan" } else { "uit" },
                    st.loop_pass
                ),
                None => "loop: geen".to_owned(),
            });
            s.push(format!(
                "transport: {}, positie {}, laden: {}",
                if st.transport == Transport::Playing {
                    "speelt"
                } else {
                    "gestopt"
                },
                format_time(st.position.secs()),
                match st.load {
                    LoadState::Empty => "leeg".to_owned(),
                    LoadState::Loading { progress } => format!("bezig ({:.0} %)", progress * 100.0),
                    LoadState::Ready => "klaar".to_owned(),
                }
            ));
        }
    }
    let v = &ctrl.state.view;
    let views = format!(
        "EQ-paneel: {}, klavier: {}, mini-venster: {}",
        open(v.eq_open),
        open(v.piano_open),
        open(v.mini_open)
    );
    #[cfg(unix)]
    let views = match app.remote.as_ref().and_then(|r| r.mini_pid()) {
        Some(pid) => format!("{views} (pid {pid})"),
        None => views,
    };
    s.push(views);
    // B3: media keys and global shortcuts, as the threads see them.
    #[cfg(unix)]
    if let Some(d) = &app.desktop {
        s.push(format!(
            "mediatoetsen: {:?}; globale sneltoetsen: {:?}",
            d.mpris.state(),
            d.shortcuts.status(),
        ));
    }
    s.extend(analysis_lines(app));

    info.settings.push(format!(
        "map: {}",
        app.config_dir
            .as_ref()
            .map_or("geen (niet bewaard)".to_owned(), |d| d.display().to_string())
    ));
    info.settings
        .extend(format!("{:#?}", ctrl.settings).lines().map(str::to_owned));
    info
}

fn open(b: bool) -> &'static str {
    if b { "open" } else { "dicht" }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::super::menu::{MENU, REPORT_PROBLEM};
    use super::super::test_support::{demo, setup, temp_dir};

    /// "Probleem melden…" writes the report into its folder (no dialog), with the song in it.
    #[test]
    fn menu_item_saves_the_report() {
        let mut t = setup();
        let dir = temp_dir("diag-report");
        t.app_mut().support.report_dir = Some(dir.path().join("Maatwerk"));
        t.press(MENU);
        t.press(REPORT_PROBLEM);
        let out = t.app().support.problem.clone().unwrap().saved.unwrap();
        assert_eq!(out.parent(), Some(dir.path().join("Maatwerk").as_path()));
        let text = std::fs::read_to_string(&out).expect("report written");
        let title = t.app().ctrl.session.as_ref().unwrap().title.clone();
        assert!(text.starts_with("Maatwerk — diagnoserapport"), "{text}");
        assert!(text.contains(&format!("nummer: {title}")), "{text}");
        assert!(text.contains("engine: geen geluid (testengine)"), "{text}");
        assert!(text.contains("venster: 1600×1000 pt"), "{text}");
        assert!(text.contains("sporen ("), "{text}");
        assert!(text.contains(", hoorbaar"), "audibility per track: {text}");
        assert!(text.contains("analyse-omgeving: niet ingeschakeld"), "{text}");
        assert!(text.contains("output_latency_ms"), "{text}");
        assert!(text.contains(crate::diag::report::PATHS_NOTE), "{text}");
    }

    /// The report names the analysis environment, its data folder, the running job and the queue; a muted
    /// track reads "stil".
    #[test]
    fn report_shows_the_analysis_environment_and_what_is_heard() {
        let mut t = setup();
        let dir = temp_dir("diag-analyse");
        let data = crate::analysis::setup::DataDir::at(dir.path().join("data"));
        t.app_mut()
            .ctrl
            .enable_local_analysis(data, dir.path().join("cache"), Default::default());
        let id = t.app().ctrl.state.project.tracks[0].id.clone();
        t.app_mut()
            .ctrl
            .mixer(mw_core::command::MixerCmd::ToggleMute { track: id });
        let text = super::report_text(t.app());
        let want = format!(
            "analyse-omgeving: niet geïnstalleerd; datamap: {}",
            dir.path().join("data").display()
        );
        assert!(text.contains(&want), "{text}");
        assert!(text.contains("analysetaak: geen; in de wachtrij: 0"), "{text}");
        assert!(text.contains(", stil, gedempt"), "{text}");
    }

    /// The extra row makes the menu taller than a 600 px window has room for: it scrolls, and its lower rows
    /// still take clicks.
    #[test]
    fn the_menu_scrolls_in_a_short_window() {
        let mut t = demo(900.0, 600.0);
        t.press(MENU);
        // The last rows are below the visible part: scroll the rows, then they take clicks.
        let at = t.h.get_by_label("Rooster…").rect().center();
        t.wheel_at(at, egui::MouseWheelUnit::Point, -400.0);
        t.frames(10);
        t.press("Instellingen…");
        assert!(t.app().settings_open);
        t.press(MENU);
        let r = t.h.get_by_label(REPORT_PROBLEM).rect();
        assert!(r.bottom() <= 600.0, "{r:?}");
        // The status line stays below the scrolling rows, inside the window (the rows scroll under it).
        let status = t.h.get_by_label_contains("geluid:").rect();
        assert!(status.bottom() <= 600.0, "{status:?}");
    }
}
