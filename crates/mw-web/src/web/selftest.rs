//! `?auto=1`: the headless self-test (`web/run-headless.py`, `web/run-chromium.py`). It drives the real app the
//! way the user does, through the controller (`WebApp` via `WebRunner::app_mut`): the app opens the show's first
//! song itself; then loop + play, seek, speed 50 %, pitch, click, mute/solo, EQ, a song switch while playing and
//! the second song. Each phase samples the shown playhead (smoothness), the timeline's view (does it follow the
//! playhead?), the page's frame pacing (`requestAnimationFrame`, from `main.js`) and the UI's CPU time per frame
//! (`maatwerk::diag`), and takes the worker's statistics (underruns, busy %, latencies). Screenshots go to
//! `POST /shot?name=…` (needs `main.js`'s `preserveDrawingBuffer` in auto mode); one JSON report to `/report`.
//!
//! The test profile's `localStorage` is cleared first (`maatwerk/…` keys), so every run starts from the base.

use maatwerk::web::WebApp;
use mw_audio::facade::{EngineHandle, LoadState, Transport};
use mw_core::Action;
use mw_core::command::{EqCmd, LoopCmd, MarkerCmd, MixerCmd, TransportCmd};
use mw_core::mixer::{EqBand, EqTarget, StripSource, Variant};
use mw_core::time::SourceTime;
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use super::engine::{WebEngine, reported_status};
use super::loader::{request_song, requests};
use super::{audio, log, now_ms, repaint, rt, sync};

pub(crate) async fn sleep(ms: i32) {
    let p = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = JsFuture::from(p).await;
}

/// Waits until `f` holds, checking every 20 ms; `false` after `timeout_ms`.
async fn wait(timeout_ms: f64, f: impl Fn() -> bool) -> bool {
    let t0 = now_ms();
    while !f() {
        if now_ms() - t0 > timeout_ms {
            return false;
        }
        sleep(20).await;
    }
    true
}

async fn post(url: &str, body: &str) {
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_body(&JsValue::from_str(body));
    if let Some(w) = web_sys::window() {
        let _ = JsFuture::from(w.fetch_with_str_and_init(url, &init)).await;
    }
}

/// A test-only POST to serve.py's API, with the CSRF token.
async fn post_api(url: &str, body: &str) {
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_body(&JsValue::from_str(body));
    let headers = web_sys::Headers::new().ok();
    if let Some(h) = &headers {
        let _ = h.set("X-CSRFToken", &sync::csrf().unwrap_or_default());
        init.set_headers(h);
    }
    if let Some(w) = web_sys::window() {
        let _ = JsFuture::from(w.fetch_with_str_and_init(url, &init)).await;
    }
}

/// Posts the canvas as PNG (`/shot?name=<name>`; the server writes it next to the report).
async fn screenshot(name: &str) {
    let canvas = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("mw-canvas"))
        .and_then(|c| c.dyn_into::<web_sys::HtmlCanvasElement>().ok());
    if let Some(Ok(url)) = canvas.map(|c| c.to_data_url()) {
        post(&format!("shot?name={name}"), &url).await;
    }
}

/// Runs `f` on the app (as a user's input would, between two frames) and asks for a frame. `None` while the
/// app is not running yet or is busy.
fn try_app<R>(f: impl FnOnce(&mut WebApp) -> R) -> Option<R> {
    let rt = rt();
    let runner = rt.runner.borrow().clone()?;
    let mut app = runner.app_mut::<WebApp>()?;
    let r = f(&mut app);
    drop(app);
    repaint(&rt);
    Some(r)
}

/// [`try_app`], retried for up to a second.
async fn app<R>(mut f: impl FnMut(&mut WebApp) -> R) -> Result<R, String> {
    for _ in 0..100 {
        if let Some(r) = try_app(&mut f) {
            return Ok(r);
        }
        sleep(10).await;
    }
    Err("the app did not become available".into())
}

/// A controller command through the app (as the UI sends it); an error is the test's.
async fn exec(cmd: impl Into<mw_core::command::Command> + Clone) -> Result<(), String> {
    app(|a| a.app.ctrl.execute(cmd.clone().into())).await?
}

/// The page's frame times (`requestAnimationFrame` timestamps collected by `main.js` in auto mode), cleared.
fn take_raf() -> Vec<f64> {
    let Some(w) = web_sys::window() else {
        return Vec::new();
    };
    let Ok(a) = js_sys::Reflect::get(&w, &"__mwFrames".into()) else {
        return Vec::new();
    };
    let Ok(a) = a.dyn_into::<js_sys::Array>() else {
        return Vec::new();
    };
    let v: Vec<f64> = a.iter().filter_map(|x| x.as_f64()).collect();
    a.set_length(0);
    v
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}

/// The worker's statistics messages since index `from` of the log.
fn stats_since(from: usize) -> Value {
    let rt = rt();
    let m = rt.engine.borrow();
    stats_summary(&m.stats_log[from.min(m.stats_log.len())..])
}

/// A summary of the worker's `stats` messages (one per second): underruns, busy %, worst pump, lowest fill,
/// latencies, and the ring's target over time (`[second, frames]` at each change).
pub(crate) fn stats_summary(log: &[Value]) -> Value {
    let f = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64);
    let max = |k: &str| {
        log.iter()
            .filter_map(|v| f(v, k))
            .fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))))
    };
    let min = |k: &str| {
        log.iter()
            .filter_map(|v| f(v, k))
            .fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.min(x))))
    };
    let busy: Vec<f64> = log.iter().filter_map(|v| f(v, "busyPct")).collect();
    let lat = |kind: &str| -> Vec<f64> {
        log.iter()
            .filter_map(|v| {
                v.get("latencies")
                    .and_then(|l| l.get(kind))
                    .and_then(Value::as_array)
            })
            .flatten()
            .filter_map(|x| x.get("ms").and_then(Value::as_f64))
            .collect()
    };
    let first_under = log.first().and_then(|v| f(v, "underruns"));
    let mut ring: Vec<Value> = Vec::new();
    let mut last = None;
    for (i, v) in log.iter().enumerate() {
        let frames = f(v, "ringFrames");
        if frames != last {
            ring.push(json!([i, frames]));
            last = frames;
        }
    }
    json!({
        "seconds": log.len(),
        "underruns_total": log.last().and_then(|v| f(v, "underruns")),
        "underruns_new": match (first_under, log.last().and_then(|v| f(v, "underruns"))) {
            (Some(a), Some(b)) => Some(b - a),
            _ => None,
        },
        "busy_avg_pct": if busy.is_empty() { 0.0 } else { busy.iter().sum::<f64>() / busy.len() as f64 },
        "busy_max_pct": max("busyPct"),
        "worst_pump_ms": max("worstMs"),
        "worst_slice_ms": max("worstSliceMs"),
        "max_gap_ms": max("maxGapMs"),
        "min_fill_ms": min("minFillMs"),
        "mute_ms": lat("mute"),
        "seek_ms": lat("seek"),
        "held_mb": max("heldMB"),
        "worker_wasm_mb": max("wasmMB"),
        "ring": ring,
    })
}

fn stats_len() -> usize {
    rt().engine.borrow().stats_log.len()
}

/// Plays on for `ms` and samples every ~16 ms: the shown playhead (steps back within one stretch of playback,
/// the largest step, its rate), whether the timeline's view shows it, the page's frame pacing and the UI's CPU
/// time per frame, and the worker's statistics over the span.
async fn sample(ms: f64) -> Result<Value, String> {
    let e = WebEngine;
    let s0 = stats_len();
    take_raf();
    let _ = maatwerk::diag::global().take_frames();
    let t0 = now_ms();
    let first = e.status();
    let (mut prev, mut back, mut max_step, mut n, mut in_view, mut out_of_view) =
        (first.clone(), 0, 0.0f64, 0, 0, Vec::new());
    let (mut ui_p95, mut ui_max, mut ui_frames, mut ui_sum) = (0.0f32, 0.0f32, 0u32, 0.0f64);
    let mut next_ui = t0 + 1000.0;
    while now_ms() - t0 < ms {
        sleep(16).await;
        let s = e.status();
        let same = s.epoch == prev.epoch && s.loop_pass == prev.loop_pass;
        let step = s.position.0 - prev.position.0;
        if same && step < 0.0 {
            back += 1;
        }
        max_step = max_step.max(step.abs());
        // The timeline's view: [start, start + width / px_per_s] (the width ≈ the egui screen's).
        if let Some((scroll, pps, width, playhead)) = try_app(|a| {
            let v = &a.app.view;
            let w = rt()
                .egui
                .borrow()
                .as_ref()
                .map_or(1500.0, |c| c.content_rect().width() as f64);
            (v.start_s, v.px_per_s, w, a.app.ctrl.playhead().0)
        }) {
            let end = scroll + width / pps.max(1.0);
            if playhead >= scroll - 0.05 && playhead <= end + 0.05 {
                in_view += 1;
            } else if out_of_view.len() < 5 {
                out_of_view.push(json!([playhead, scroll, end]));
            }
        }
        if now_ms() >= next_ui {
            next_ui += 1000.0;
            if let (Some(u), _) = maatwerk::diag::global().take_frames() {
                ui_p95 = ui_p95.max(u.p95_ms);
                ui_max = ui_max.max(u.max_ms);
                ui_frames += u.frames;
                ui_sum += f64::from(u.avg_ms) * f64::from(u.frames);
            }
        }
        prev = s;
        n += 1;
    }
    let dt = (now_ms() - t0) / 1000.0;
    let raf = take_raf();
    let mut gaps: Vec<f64> = raf.windows(2).map(|w| w[1] - w[0]).collect();
    let fps = raf.len() as f64 / dt;
    Ok(json!({
        "samples": n,
        "from": first.position.0,
        "to": prev.position.0,
        "rate": (prev.position.0 - first.position.0) / dt,
        "speed": prev.speed,
        "pitch": prev.pitch_semitones,
        "steps_back": back,
        "max_step_s": max_step,
        "transport": format!("{:?}", prev.transport),
        "epoch": prev.epoch,
        "loop_pass": prev.loop_pass,
        "playhead_in_view": format!("{in_view}/{n}"),
        "out_of_view": out_of_view,
        "frames": {
            "fps": fps,
            "gap_p50_ms": percentile(&mut gaps, 0.5),
            "gap_p95_ms": percentile(&mut gaps, 0.95),
            "gap_max_ms": percentile(&mut gaps, 1.0),
            "ui_cpu_avg_ms": if ui_frames > 0 { ui_sum / f64::from(ui_frames) } else { 0.0 },
            "ui_cpu_p95_ms": ui_p95,
            "ui_cpu_max_ms": ui_max,
        },
        "worker": stats_since(s0),
    }))
}

pub(crate) async fn run() {
    let mut report = json!({ "query": web_sys::window().and_then(|w| w.location().search().ok()) });
    let t0 = now_ms();
    if rt().params.synccheck {
        let r = sync_check().await.unwrap_or_else(|e| json!({ "error": e }));
        report["synccheck"] = r;
        report["store_keys"] = json!(store_keys());
        log(&format!("mw-web self-test (sync check): {report}"));
        post("report", &report.to_string()).await;
        return;
    }
    if rt().params.offline {
        if let Err(e) = offline_step(&mut report).await {
            report["error"] = Value::String(e);
            // Offline, `/report` is out of reach: the test reads it here.
            leave_for_test(&report);
        }
        report["worker_all"] = stats_since(0);
        report["loads"] = serde_json::to_value(&rt().loader.borrow().loads).unwrap_or_default();
        report["toasts"] = json!(try_app(|a| a
            .app
            .ctrl
            .toasts
            .iter()
            .map(|t| t.text.clone())
            .collect::<Vec<_>>()));
        log(&format!("mw-web self-test (offline): {report}"));
        post("report", &report.to_string()).await;
        return;
    }
    if let Err(e) = steps(&mut report).await {
        log(&format!("mw-web self-test failed: {e}"));
        report["error"] = Value::String(e);
    }
    let rt = rt();
    report["total_s"] = json!((now_ms() - t0) / 1000.0);
    report["loads"] = serde_json::to_value(&rt.loader.borrow().loads).unwrap_or_default();
    report["ready_ms"] = json!(rt.engine.borrow().ready);
    report["engine_ready"] = rt.engine.borrow().ready_msg.clone().unwrap_or_default();
    report["worker_all"] = stats_since(0);
    report["stats"] = rt.engine.borrow().stats.clone().unwrap_or_default();
    report["status"] = serde_json::to_value(reported_status()).unwrap_or_default();
    report["ua"] = json!(web_sys::window().and_then(|w| w.navigator().user_agent().ok()));
    report["rate"] = json!(rt.audio.rate);
    report["output_latency_s"] = json!(rt.audio.latency());
    report["ctx_state"] = json!(format!("{:?}", rt.audio.ctx.state()));
    report["memory"] = memory();
    report["store_keys"] = json!(store_keys());
    report["toasts"] = json!(try_app(|a| a
        .app
        .ctrl
        .toasts
        .iter()
        .map(|t| t.text.clone())
        .collect::<Vec<_>>()));
    log(&format!("mw-web self-test: {report}"));
    post("report", &report.to_string()).await;
}

/// The page's memory: the UI's wasm memory and (Chromium only) the JS heap.
pub(crate) fn memory() -> Value {
    let wasm = wasm_bindgen::memory()
        .dyn_into::<js_sys::WebAssembly::Memory>()
        .ok()
        .and_then(|m| m.buffer().dyn_into::<js_sys::ArrayBuffer>().ok())
        .map(|b| f64::from(b.byte_length()) / 1_048_576.0);
    let heap = web_sys::window()
        .and_then(|w| w.performance())
        .and_then(|p| js_sys::Reflect::get(&p, &"memory".into()).ok())
        .filter(|m| !m.is_undefined())
        .and_then(|m| js_sys::Reflect::get(&m, &"usedJSHeapSize".into()).ok())
        .and_then(|v| v.as_f64())
        .map(|b| b / 1_048_576.0);
    json!({ "ui_wasm_mb": wasm, "js_heap_mb": heap })
}

fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window().and_then(|w| w.local_storage().ok().flatten())
}

fn store_keys() -> Vec<String> {
    let Some(s) = local_storage() else {
        return Vec::new();
    };
    let n = s.length().unwrap_or(0);
    (0..n).filter_map(|i| s.key(i).ok().flatten()).collect()
}

/// `?auto=1&ram=1` (or `ram=0`): the self-test's "RAM-gebruik beperken" (after 0.7.0 R2; absent: the device's
/// default), written after [`clear_store`], before the app reads its settings.
pub(crate) fn set_ram(pairs: &[(String, String)]) {
    let Some((_, v)) = pairs.iter().find(|(k, _)| k == "ram") else {
        return;
    };
    if let Some(s) = local_storage() {
        let text = format!("ram_beperken = {}\n", v != "0");
        let _ = s.set_item(maatwerk::store::key::SETTINGS, &text);
    }
}

/// The test profile starts without the user's songs and settings, and without sync state (`maatwerk-sync/`):
/// before the app and the sync start read them.
pub(crate) fn clear_store() {
    if let Some(s) = local_storage() {
        for k in store_keys()
            .into_iter()
            .filter(|k| k.starts_with("maatwerk/") || k.starts_with("maatwerk-sync/"))
        {
            let _ = s.remove_item(&k);
        }
    }
}

/// The open song's key, when one is open and nothing is loading.
fn open_song() -> Option<String> {
    try_app(|a| {
        let c = &a.app.ctrl;
        (!c.loading() && c.has_session())
            .then(|| c.show.as_ref().and_then(|o| o.open_song.clone()))
            .flatten()
    })
    .flatten()
}

async fn steps(report: &mut Value) -> Result<(), String> {
    let rt = rt();
    let t0 = now_ms();
    if !wait(30_000.0, || {
        rt.loader.borrow().index.is_some() || rt.loader.borrow().index_error.is_some()
    })
    .await
    {
        return Err("no index after 30 s".into());
    }
    let index = rt.loader.borrow().index.clone().ok_or("index unreadable")?;
    report["index_ms"] = json!(now_ms() - t0);
    let show = index.shows.first().ok_or("no show")?;
    // Web extras phase D: the start screen (or a link's song) first; "Verder" opens the song.
    let linked = rt.params.pairs.iter().any(|(k, _)| k == "nummer");
    report["start"] = start_step(linked).await?;
    if rt.params.short && !linked {
        return phase_d_step(report).await;
    }
    if !linked && !wait(3000.0, || requests() > 0).await {
        let limit = try_app(|a| a.app.ctrl.web_limit_ram()).unwrap_or(false);
        request_song(&show.id, &show.songs.first().ok_or("no song")?.key, limit);
        report["asked_first_song_itself"] = json!(true);
    }
    let ready = |n: usize| rt.engine.borrow().ready.len() >= n;
    if !wait(180_000.0, || ready(1) && open_song().is_some()).await {
        return Err("first song not loaded after 180 s".into());
    }
    let first = open_song().unwrap_or_default();
    report["first_song"] = json!(first);
    report["first_song_ms"] = json!(now_ms() - t0);
    sleep(500).await;
    // Web extras phase E: the question "Korte rondleiding?" shows by itself (the test profile is a first visit);
    // the tour runs while the song plays. A link's run says no (its screenshots are the link's).
    if linked {
        let asked = wait(3000.0, || try_app(|a| a.app.tour.asking).unwrap_or(false)).await;
        report["rondleiding_asked"] = json!(asked);
        app(|a| maatwerk::ui::tour::answer(&mut a.app, false)).await?;
        sleep(200).await;
    } else {
        report["rondleiding"] = tour_step().await?;
        if rt.params.tour_only {
            return Ok(());
        }
    }
    screenshot("1-geladen").await;
    if linked {
        report["link"] = link_step().await?;
        if rt.params.short {
            return phase_d_step(report).await;
        }
    }

    audio::resume();
    if !wait(5_000.0, || reported_status().load == LoadState::Ready).await {
        return Err(format!("load state not Ready: {:?}", reported_status().load));
    }
    let playing = || reported_status().transport == Transport::Playing;

    // A loop of 8 s around 20–28 s, play from 18 s: ~2 passes.
    exec(LoopCmd::Set {
        start: SourceTime(20.0),
        end: SourceTime(28.0),
    })
    .await?;
    app(|a| a.app.ctrl.seek(SourceTime(18.0))).await?;
    app(|a| a.app.ctrl.play_pause()).await?;
    if !wait(3_000.0, playing).await {
        return Err("not playing 3 s after Play".into());
    }
    let mut phases = serde_json::Map::new();
    phases.insert("loop_a".into(), sample(8000.0).await?);
    screenshot("2-loop").await;
    phases.insert("loop_b".into(), sample(8000.0).await?);
    exec(LoopCmd::Toggle).await?;
    phases.insert("no_loop".into(), sample(6000.0).await?);

    app(|a| a.app.ctrl.seek(SourceTime(150.0))).await?;
    phases.insert("seek_150".into(), sample(3000.0).await?);
    screenshot("3-seek-150").await;

    exec(TransportCmd::SetSpeed { speed: 0.5 }).await?;
    phases.insert("speed_50".into(), sample(4000.0).await?);
    screenshot("4-speed-50").await;
    exec(TransportCmd::SetPitch {
        semitones: 2,
        cents: 0,
    })
    .await?;
    phases.insert("speed_50_pitch_2".into(), sample(3000.0).await?);
    exec(TransportCmd::SetSpeed { speed: 1.0 }).await?;
    exec(TransportCmd::SetPitch {
        semitones: 0,
        cents: 0,
    })
    .await?;

    app(|a| a.app.ctrl.run_action(Action::ClickToggle)).await?;
    phases.insert("click".into(), sample(3000.0).await?);
    screenshot("5-click").await;
    app(|a| a.app.ctrl.run_action(Action::ClickToggle)).await?;

    let tracks: Vec<mw_core::TrackId> =
        app(|a| a.app.ctrl.mixer_tracks().iter().map(|t| t.id.clone()).collect()).await?;
    report["tracks"] = json!(tracks.iter().map(|t| t.as_str().to_owned()).collect::<Vec<_>>());
    if let Some(t) = tracks.get(1) {
        app(|a| {
            a.app.ctrl.mixer(MixerCmd::Mute {
                track: t.clone(),
                on: true,
            })
        })
        .await?;
        phases.insert("mute".into(), sample(2000.0).await?);
    }
    if let Some(t) = tracks.get(2) {
        app(|a| {
            a.app.ctrl.mixer(MixerCmd::Solo {
                track: t.clone(),
                on: true,
            })
        })
        .await?;
        phases.insert("solo".into(), sample(2000.0).await?);
        screenshot("6-mute-solo").await;
    }
    app(|a| a.app.ctrl.mixer(MixerCmd::ClearSoloMute)).await?;

    app(|a| a.app.ctrl.open_eq(EqTarget::Master)).await?;
    exec(EqCmd::AddBand {
        target: EqTarget::Master,
        band: EqBand::Bell {
            freq: 1000.0,
            gain: 6.0,
            q: 1.0,
        },
    })
    .await?;
    phases.insert("eq".into(), sample(3000.0).await?);
    screenshot("7-eq").await;
    app(|a| a.app.ctrl.close_eq()).await?;

    // The spectrum above the piano (W3b): the drawer open while playing, live frames from the analysis worker.
    app(|a| {
        // A track with sound all through (the first stem, the vocals, may rest just here).
        a.app.piano.spectrum_track = Some(mw_core::mixer::TrackId::new("other"));
        a.app.ctrl.run_action(Action::PanelPiano)
    })
    .await?;
    let t_piano = now_ms();
    let k2_ready = wait(15_000.0, || {
        try_app(|a| a.app.ctrl.selection_spectrum.latest().is_some()).unwrap_or(false)
    })
    .await;
    let k2_first_ms = now_ms() - t_piano;
    let mut k2 = sample(3000.0).await?;
    let done = try_app(|a| a.app.ctrl.selection_spectrum.latest()).flatten();
    k2["k2"] = json!({
        "first_result_ms": k2_ready.then_some(k2_first_ms),
        "live": done.as_ref().map(|d| d.key.live.is_some()),
        "silent": done.as_ref().map(|d| d.spectrum.silent),
        "peaks": done.as_ref().map(|d| d.clean.peaks.clone()),
        "top_dbfs": done.as_ref().map(|d| d.spectrum.top_dbfs),
        "compute_ms": done.as_ref().map(|d| d.ms),
        "track": done.as_ref().map(|d| d.key.track.as_str().to_owned()),
    });
    phases.insert("piano_k2".into(), k2);
    screenshot("7b-klavier").await;
    app(|a| a.app.ctrl.run_action(Action::PanelPiano)).await?;

    // The original (web extras phase B): the song opened without it (hidden); shown while the song plays it is
    // fetched once and added without stopping; the A/B then plays it; hidden and shown again it is not fetched
    // again.
    phases.insert("original".into(), original_step().await?);
    // "Reverb uit" (0.7.0): the dry vocals, loaded with the song, heard at once (when the song has them).
    phases.insert("variants".into(), variants_step().await?);

    // Another song while this one plays (stretched: the worker's hardest case): the request releases this one
    // first, so it stops (after 0.7.0 R1); the next one loads into the freed memory.
    exec(TransportCmd::SetSpeed { speed: 0.7 }).await?;
    exec(TransportCmd::SetPitch {
        semitones: -1,
        cents: 0,
    })
    .await?;
    let second = show.songs.iter().find(|s| s.key != first).map(|s| s.key.clone());
    if let Some(second) = second {
        let s0 = stats_len();
        let t1 = now_ms();
        app(|a| a.app.ctrl.open_show_song(&second)).await?;
        let mut playing_while_loading = 0;
        let mut polls = 0;
        let loaded = loop {
            if ready(2) && open_song().as_deref() == Some(second.as_str()) {
                break true;
            }
            if now_ms() - t1 > 180_000.0 {
                break false;
            }
            polls += 1;
            playing_while_loading += usize::from(playing());
            sleep(50).await;
        };
        if !loaded {
            return Err(format!("{second} not loaded after 180 s"));
        }
        report["switch"] = json!({
            "to": second,
            "ms": now_ms() - t1,
            "playing_while_loading": format!("{playing_while_loading}/{polls}"),
            "playing_after": playing(),
            "worker": stats_since(s0),
        });
        sleep(500).await;
        screenshot("8-tweede-geladen").await;
        if !playing() {
            app(|a| a.app.ctrl.play_pause()).await?;
            wait(3000.0, playing).await;
        }
        phases.insert("second_song".into(), sample(10_000.0).await?);
        screenshot("9-tweede-speelt").await;
        app(|a| a.app.ctrl.play_pause()).await?;
        phases.insert("paused".into(), sample(1000.0).await?);
    }
    report["phases"] = Value::Object(phases);
    // The first song's playhead or copy (W3a: positions are kept per song, also without edits).
    app(|a| a.flush_save()).await?;
    report["sessie"] = local_storage()
        .and_then(|s| s.get_item("maatwerk/sessie.json").ok().flatten())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // Web extras phase D: the practice counts of this run (playing time, loop passes).
    report["oefenen"] = local_storage()
        .and_then(|s| s.get_item(maatwerk::oefenen::KEY).ok().flatten())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // The user's own layer on the server (web extras phase A), when the page has one.
    report["sync_mode"] = json!(format!("{:?}", sync::mode()));
    if sync::mode() == sync::Mode::On {
        let s0 = stats_len();
        let mut r = sync_step().await.unwrap_or_else(|e| json!({ "error": e }));
        r["worker"] = stats_since(s0);
        report["sync"] = r;
        // Web extras phase C: a problem and an idea sent while the song plays, and the session summary.
        let s0 = stats_len();
        let mut r = melding_step().await.unwrap_or_else(|e| json!({ "error": e }));
        r["worker"] = stats_since(s0);
        report["meldingen"] = r;
    }
    sleep(1200).await; // one more stats message
    Ok(())
}

// ---------------------------------------------------------------------------------------------------- phase E

/// The rondleiding: the question (screenshot), "Ja, graag", then every step while the song plays: a screenshot
/// each (`0-rondleiding-<n>-<id>`) and a sample of the frames, the UI's time and the worker (underruns) per step.
/// Ends with the last step's "Klaar"; playback is paused again; `oefenen.json` remembers it.
async fn tour_step() -> Result<Value, String> {
    use maatwerk::ui::tour;
    if !wait(5000.0, || try_app(|a| a.app.tour.asking).unwrap_or(false)).await {
        return Err("no rondleiding question 5 s after the song opened".into());
    }
    sleep(300).await;
    screenshot("0-rondleiding-vraag").await;
    audio::resume();
    if !wait(5_000.0, || reported_status().load == LoadState::Ready).await {
        return Err(format!("load state not Ready: {:?}", reported_status().load));
    }
    let playing = || reported_status().transport == Transport::Playing;
    app(|a| a.app.ctrl.seek(SourceTime(30.0))).await?;
    // A frame first: the idle page drew none while the question waited, and Play from a stale controller clock
    // would be taken back by the next frame (the engine's status not yet "playing" after the grace time).
    sleep(100).await;
    app(|a| a.app.ctrl.play_pause()).await?;
    if !wait(3_000.0, || {
        playing() && try_app(|a| a.app.ctrl.playing()).unwrap_or(false)
    })
    .await
    {
        return Err("not playing 3 s after Play".into());
    }
    // The question over the playing song (the whole window dimmed).
    let question = sample(2000.0).await?;
    app(|a| tour::answer(&mut a.app, true)).await?;
    let s0 = stats_len();
    let mut steps = Vec::new();
    let mut n = 0;
    for _ in 0..40 {
        sleep(150).await;
        let Some((id, spot, area)) = try_app(|a| {
            let i = a.app.tour.step?;
            let (spot, r) = a.app.tour.area(i)?;
            Some((
                tour::STEPS[i].id,
                format!("{spot:?}"),
                [r.left(), r.top(), r.width(), r.height()],
            ))
        })
        .flatten() else {
            if try_app(|a| a.app.tour.active()).unwrap_or(true) {
                // The piano step is still opening its drawer.
                sleep(100).await;
                continue;
            }
            break;
        };
        n += 1;
        screenshot(&format!("0-rondleiding-{n}-{id}")).await;
        let mut s = sample(1500.0).await?;
        s["id"] = json!(id);
        s["spot"] = json!(spot);
        s["area"] = json!(area);
        steps.push(s);
        app(|a| tour::next(&mut a.app)).await?;
    }
    let tour_worker = stats_since(s0);
    let still_playing = try_app(|a| a.app.ctrl.playing()).unwrap_or(false) && playing();
    let after = sample(2000.0).await?;
    let (shown, active) = app(|a| (a.app.tour.shown.clone(), a.app.tour.active())).await?;
    app(|a| a.app.ctrl.play_pause()).await?;
    wait(2000.0, || !playing()).await;
    let remembered = local_storage()
        .and_then(|s| s.get_item(maatwerk::oefenen::KEY).ok().flatten())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("rondleiding").cloned());
    Ok(json!({
        "question": question,
        "steps": steps,
        "shown": shown,
        "ended": !active,
        "played_throughout": still_playing,
        "worker_during_tour": tour_worker,
        "after": after,
        "remembered": remembered,
    }))
}

// ---------------------------------------------------------------------------------------------------- phase D

/// The start screen: decided once `api/ik` answered (or there is no server), no song asked for by itself; a
/// screenshot, then "Verder". With a link: no start screen, the link's song is asked for.
async fn start_step(linked: bool) -> Result<Value, String> {
    let now = maatwerk::diag::unix_now();
    let decided = |a: &mut WebApp| a.app.ctrl.web_start(now).cloned();
    if linked {
        let shown = try_app(decided).flatten();
        return Ok(json!({ "start_screen": shown.is_some(), "asked": requests() }));
    }
    if !wait(8000.0, || try_app(decided).flatten().is_some()).await {
        return Err("no start screen after 8 s".into());
    }
    sleep(400).await;
    let info = app(decided).await?.ok_or("no start screen")?;
    let asked = requests();
    screenshot("0-startscherm").await;
    if !rt().params.short {
        app(|a| a.app.ctrl.web_continue()).await?;
    }
    Ok(json!({
        "greeting": info.greeting,
        "go": info.go.map(|g| g.label),
        "changes": info.changes.map(|c| json!({ "header": c.header, "lines": c.lines })),
        "meldingen": info.meldingen.map(|m| m.nieuw),
        "asked_before_verder": asked,
    }))
}

/// A link's song is open: its loop, speed and mix, the notice; "Terugzetten" puts the user's own back.
async fn link_step() -> Result<Value, String> {
    sleep(300).await;
    let state = || {
        try_app(|a| {
            let c = &a.app.ctrl;
            let lp = (c.state.active_loop.as_ref())
                .filter(|_| c.state.loop_enabled)
                .map(|l| maatwerk::ui::topbar::loop_label(&c.state, l.start, l.end));
            let muted: Vec<String> = (c.state.project.tracks.iter())
                .filter(|t| t.mute)
                .map(|t| t.id.as_str().to_owned())
                .collect();
            let solo: Vec<String> = (c.state.project.tracks.iter())
                .filter(|t| t.solo)
                .map(|t| t.id.as_str().to_owned())
                .collect();
            json!({
                "loop": lp,
                "speed": c.state.project.playback.speed,
                "muted": muted,
                "solo": solo,
                "notice": c.web_link_notice(),
                "toasts": c.toasts.iter().map(|t| t.text.clone()).collect::<Vec<_>>(),
            })
        })
        .unwrap_or_default()
    };
    let applied = state();
    screenshot("0-link").await;
    app(|a| a.app.ctrl.web_link_restore()).await?;
    sleep(300).await;
    let restored = state();
    screenshot("0-link-teruggezet").await;
    Ok(json!({ "applied": applied, "restored": restored }))
}

/// The "Link kopiëren" window, the ☰ menu and the new-version bar (screenshots for the short run).
async fn phase_d_step(report: &mut Value) -> Result<(), String> {
    let mut r = serde_json::Map::new();
    if open_song().is_some() {
        // A link with everything: the loop, 80 % and the vocals muted (the test profile's copy).
        exec(TransportCmd::SetSpeed { speed: 0.8 }).await?;
        let vocals = app(|a| {
            (a.app.ctrl.state.project.tracks.iter())
                .find(|t| t.role == mw_core::mixer::TrackRole::Vocals)
                .map(|t| t.id.clone())
        })
        .await?;
        if let Some(track) = vocals {
            exec(MixerCmd::ToggleMute { track }).await?;
        }
        app(|a| {
            let c = &a.app.ctrl;
            let at = match c.state.active_loop.as_ref().filter(|_| c.state.loop_enabled) {
                Some(l) => maatwerk::ui::link_dialog::At::Loop(l.start, l.end),
                None => maatwerk::ui::link_dialog::At::Bar(c.playhead()),
            };
            maatwerk::ui::link_dialog::open(&mut a.app, at);
            if let Some(d) = a.app.link_dialog.as_mut() {
                d.with_speed = true;
                d.with_mix = true;
            }
        })
        .await?;
        sleep(400).await;
        r.insert(
            "link_dialog".into(),
            json!(try_app(|a| a.app.link_dialog.as_ref().map(|d| d.url())).flatten()),
        );
        screenshot("0-kopieer-link").await;
        app(|a| a.app.link_dialog = None).await?;
    }
    app(|a| a.app.tools.open_menu = true).await?;
    sleep(400).await;
    screenshot("0-menu").await;
    if let Some(ctx) = rt().egui.borrow().as_ref() {
        eframe::egui::Popup::close_all(ctx);
    }
    if sync::mode() == sync::Mode::On {
        // The test server says it has a newer version (`POST api/_ik`); the next `api/ik` shows the bar.
        post_api("api/_ik", r#"{"versie":"99.0.0"}"#).await;
        sync::poll_ik().await;
        let shown = wait(3000.0, || {
            try_app(|a| a.app.ctrl.web_newer_version().is_some()).unwrap_or(false)
        })
        .await;
        sleep(300).await;
        r.insert("version_bar".into(), json!(shown));
        screenshot("0-nieuwe-versie").await;
        post_api("api/_ik", r#"{"versie":null}"#).await;
    }
    report["phase_d"] = Value::Object(r);
    Ok(())
}

/// How often the page fetched a URL containing `part` (the browser's resource timing).
fn fetched(part: &str) -> usize {
    web_sys::window()
        .and_then(|w| w.performance())
        .map(|p| p.get_entries_by_type("resource"))
        .map_or(0, |entries| {
            entries
                .iter()
                .filter_map(|e| js_sys::Reflect::get(&e, &"name".into()).ok()?.as_string())
                .filter(|n| n.contains(part))
                .count()
        })
}

/// The open song's original: its id, its file name as it appears in a URL, its index in the engine's tracks.
fn original_of_open_song() -> Option<(mw_core::TrackId, String, Option<usize>)> {
    try_app(|a| {
        let c = &a.app.ctrl;
        let t = c.state.project.tracks.iter().find(|t| t.is_original())?;
        let mw_core::project::AudioSource::Single { path, .. } = &c.state.project.audio else {
            return None;
        };
        let file = path.rsplit('/').next().unwrap_or(path).replace(' ', "%20");
        let k = c.loaded_tracks.iter().position(|x| *x == t.id);
        Some((t.id.clone(), file, k))
    })
    .flatten()
}

/// The original shown while the song plays (see `steps`).
async fn original_step() -> Result<Value, String> {
    let (id, file, k) = original_of_open_song().ok_or("no original")?;
    let mut out = json!({
        "file": file,
        "in_engine_at_open": k.is_some(),
        "fetched_at_open": fetched(&file),
    });
    let playing = || reported_status().transport == Transport::Playing;
    let epoch = reported_status().epoch;
    let s0 = stats_len();
    let t1 = now_ms();
    let set_visible = |on: bool| {
        let id = id.clone();
        app(move |a| {
            a.app.ctrl.mixer(MixerCmd::SetVisible {
                track: id.clone(),
                on,
            })
        })
    };
    set_visible(true).await?;
    let mut playing_polls = (0, 0);
    let added = loop {
        if original_of_open_song().is_some_and(|(_, _, k)| k.is_some()) {
            break true;
        }
        if now_ms() - t1 > 60_000.0 {
            break false;
        }
        playing_polls.1 += 1;
        playing_polls.0 += usize::from(playing());
        sleep(50).await;
    };
    out["added"] = json!(added);
    out["ms"] = json!(now_ms() - t1);
    out["playing_while_loading"] = json!(format!("{}/{}", playing_polls.0, playing_polls.1));
    out["epoch_kept"] = json!(reported_status().epoch == epoch);
    out["worker_while_loading"] = stats_since(s0);
    out["load"] = serde_json::to_value(rt().loader.borrow().loads.last()).unwrap_or_default();
    out["after"] = sample(2000.0).await?;
    // The A/B: only the original is heard.
    app(|a| a.app.ctrl.run_action(Action::OriginalAb)).await?;
    sleep(1500).await;
    let k = original_of_open_song().and_then(|(_, _, k)| k);
    let st = reported_status();
    out["ab"] = json!({
        "listen": try_app(|a| format!("{:?}", a.app.ctrl.state.listen)),
        "original_rms": k.map(|k| st.track_meters[k].rms),
        "track_count": st.track_count,
    });
    out["ab_sample"] = sample(1500.0).await?;
    app(|a| a.app.ctrl.run_action(Action::OriginalAb)).await?;
    // Hidden and shown again: not fetched again.
    set_visible(false).await?;
    sleep(300).await;
    set_visible(true).await?;
    sleep(1000).await;
    out["fetched_total"] = json!(fetched(&file));
    set_visible(false).await?;
    Ok(out)
}

/// The open song's first track with a dry variant (0.7.0): its id, the variant's, and whether it came with the song
/// (with "RAM-gebruik beperken" it is fetched once it is turned on, after 0.7.0 R2).
fn dry_variant_of_open_song() -> Option<(mw_core::TrackId, mw_core::TrackId, bool)> {
    try_app(|a| {
        let c = &a.app.ctrl;
        (c.state.project.tracks.iter()).find_map(|t| {
            let v = mw_core::mixer::variant_track_id(&t.id, Variant::Dry);
            let loaded = c.loaded_tracks.contains(&v);
            (loaded || c.web_variant_deferred(t, Variant::Dry)).then(|| (t.id.clone(), v, loaded))
        })
    })
    .flatten()
}

/// The engine tracks of strip `track` that `source` plays (the base, `~dry`, or the two parts) and those of `other`
/// it does not play.
fn source_tracks(
    track: &mw_core::TrackId,
    source: StripSource,
    other: StripSource,
) -> (Vec<mw_core::TrackId>, Vec<mw_core::TrackId>) {
    let all = std::iter::once(None).chain(Variant::ALL.into_iter().map(Some));
    let id =
        |v: Option<Variant>| v.map_or_else(|| track.clone(), |v| mw_core::mixer::variant_track_id(track, v));
    let heard = all.clone().filter(|v| source.plays(*v)).map(id).collect();
    let silent = all
        .filter(|v| other.plays(*v) && !source.plays(*v))
        .map(id)
        .collect();
    (heard, silent)
}

/// "Reverb uit" turned on while the song plays (0.7.0): the dry vocals came with the song (amendment), so they are
/// heard at once, without a new epoch; with "RAM-gebruik beperken" (after 0.7.0 R2) they are fetched first, the
/// button shows it, the song plays on meanwhile. Skipped when the song has none. Measured through the strip's
/// sources (review of 0.7.0, web #4): what "reverb uit" plays (the dry vocals, or the dry parts while the parts
/// show) is heard, what it replaced is not; the epoch is the one after this step's own seek.
async fn variants_step() -> Result<Value, String> {
    let Some((track, dry, with_song)) = dry_variant_of_open_song() else {
        return Ok(json!({ "skipped": "geen variant-sporen" }));
    };
    let source = || {
        try_app(|a| {
            let c = &a.app.ctrl;
            let t = c.state.project.tracks.iter().find(|t| t.id == track)?;
            Some(c.strip_source(t))
        })
        .flatten()
        .unwrap_or(StripSource::Base)
    };
    let set_dry = |on: bool| {
        let track = track.clone();
        // As the console's "reverb uit" button.
        app(move |a| {
            a.app.ctrl.mixer(MixerCmd::SetDry {
                track: track.clone(),
                on,
            })
        })
    };
    // Where the track has sound (Rosanna's first verse): the dry one is heard, the normal one is not. The epoch
    // once the engine reports the seek: turning "reverb uit" on must not start a new one.
    let epoch0 = reported_status().epoch;
    exec(TransportCmd::Seek { to: SourceTime(40.0) }).await?;
    wait(3000.0, || reported_status().epoch != epoch0).await;
    let epoch = reported_status().epoch;
    let before = source();
    set_dry(true).await?;
    let mut later = Value::Null;
    if !with_song {
        let t1 = now_ms();
        let loading_shown = std::cell::Cell::new(false);
        // Done once the strip plays "reverb uit" (the dry vocals, or the dry parts while the parts show).
        let added = wait(60_000.0, || {
            let (switched, loading) = try_app(|a| {
                let c = &a.app.ctrl;
                let t = c.state.project.tracks.iter().find(|t| t.id == track);
                (
                    t.is_some_and(|t| {
                        matches!(
                            c.strip_source(t),
                            StripSource::Dry | StripSource::Parts { dry: true }
                        )
                    }),
                    t.is_some_and(|t| c.web_variant_loading(t)),
                )
            })
            .unwrap_or_default();
            loading_shown.set(loading_shown.get() || loading);
            switched
        })
        .await;
        later = json!({
            "added": added,
            "ms": now_ms() - t1,
            "loading_shown": loading_shown.get(),
            // The song played on while the variant loaded (a stop would have left it stopped).
            "still_playing": reported_status().transport == Transport::Playing,
            "load": serde_json::to_value(rt().loader.borrow().loads.last()).unwrap_or_default(),
        });
        if !added {
            return Ok(json!({ "variant": dry.as_str(), "later": later }));
        }
    }
    let after = source();
    let (heard, replaced) = source_tracks(&track, after, before);
    let index =
        |id: &mw_core::TrackId| try_app(|a| a.app.ctrl.loaded_tracks.iter().position(|x| x == id)).flatten();
    let (k_heard, k_replaced): (Vec<_>, Vec<_>) = (
        heard.iter().map(index).collect(),
        replaced.iter().map(index).collect(),
    );
    let (mut heard_rms, mut replaced_rms) = (0f32, 0f32);
    for _ in 0..30 {
        sleep(100).await;
        let st = reported_status();
        let rms = |k: &[Option<usize>]| {
            (k.iter().flatten())
                .filter_map(|&k| st.track_meters.get(k))
                .fold(0f32, |m, t| m.max(t.rms))
        };
        heard_rms = heard_rms.max(rms(&k_heard));
        // What it replaced: its meters fall (τ = 300 ms on the mean square), so the last value counts.
        replaced_rms = rms(&k_replaced);
    }
    screenshot("7d-reverb-uit").await;
    let names = |v: &[mw_core::TrackId]| v.iter().map(|t| t.as_str().to_owned()).collect::<Vec<_>>();
    let out = json!({
        "variant": dry.as_str(),
        "with_song": with_song,
        "later": later,
        "source_before": format!("{before:?}"),
        "source_after": format!("{after:?}"),
        "heard": names(&heard),
        "heard_in_engine": k_heard.iter().all(Option::is_some),
        "replaced": names(&replaced),
        "epoch_kept": reported_status().epoch == epoch,
        "playing": reported_status().transport == Transport::Playing,
        "heard_rms_max": heard_rms,
        "replaced_rms_end": replaced_rms,
        // The variant plays: what "reverb uit" switched to sounds, what it replaced fell 20 dB below it within 3 s.
        "variant_plays": !heard.is_empty() && k_heard.iter().all(Option::is_some) && heard_rms > 1e-4
            && replaced_rms < 0.1 * heard_rms,
        "track_count": reported_status().track_count,
    });
    set_dry(false).await?;
    Ok(out)
}

/// The open song's markers contain one with text `text`.
fn has_marker(text: &str) -> bool {
    try_app(|a| a.app.ctrl.state.project.markers.iter().any(|m| m.text == text)).unwrap_or(false)
}

/// The number of toasts whose text contains `part`.
fn toasts_with(part: &str) -> usize {
    try_app(|a| a.app.ctrl.toasts.iter().filter(|t| t.text.contains(part)).count()).unwrap_or(0)
}

/// A project JSON with one marker more (what another device would save).
fn with_marker(text: &str, marker: &str) -> Result<String, String> {
    let mut p = mw_core::project::Project::from_json_str(text).map_err(|e| e.to_string())?;
    p.markers
        .push(mw_core::anchors::Marker::new(SourceTime(30.0), marker));
    Ok(p.to_json_string())
}

/// The sync step (the song is paused): a change reaches the server; another device's change comes in with a poll
/// (the open song is loaded again, with the notice); another device saves first and this page's change gets a 409
/// (the server's version wins, with the notice). The self-test plays "another device" with direct API requests.
/// Its markers carry this run's time: a real server keeps the user's copy, so a marker of an earlier run would be
/// there before the reload (the poll's `notice` was then checked before the reload came in). Those of earlier runs
/// are removed first.
async fn sync_step() -> Result<Value, String> {
    const NOTICE: &str = "werd op een ander toestel of tabblad gewijzigd; die versie is geladen";
    let run = now_ms() as u64;
    let marker = |name: &str| format!("sync-{name}-{run}");
    let mut out = json!({});
    let song = open_song().ok_or("no song open")?;
    let show = try_app(|a| a.app.ctrl.show.as_ref().map(|o| o.show.id.clone()))
        .flatten()
        .ok_or("no show")?;
    let key = maatwerk::store::key::song(&show, &song);
    out["key"] = json!(key);
    // 0. The markers of earlier runs removed (a real server keeps them; the second browser's `?synccheck=1` then
    // sees this run's); they reach the server with step 1.
    let ours = |t: &str| t.starts_with("sync-hier-") || t.starts_with("sync-daar-");
    let mut earlier = 0;
    while let Some(index) =
        app(|a| (a.app.ctrl.state.project.markers.iter()).rposition(|m| ours(&m.text))).await?
    {
        exec(MarkerCmd::Remove { index }).await?;
        earlier += 1;
    }
    out["earlier_markers_removed"] = json!(earlier);
    // 1. A change reaches the server.
    exec(MarkerCmd::Add {
        at: SourceTime(12.0),
        text: marker("hier-1"),
    })
    .await?;
    app(|a| a.flush_save()).await?;
    let t = now_ms();
    out["uploaded"] = json!(sync::flush_now(10_000.0).await);
    out["upload_ms"] = json!(now_ms() - t);
    let (status, text, versie) = sync::raw("GET", &key, None, &[]).await?;
    out["on_server"] = json!(status == 200 && text.contains(&marker("hier-1")));
    out["versie"] = json!(versie);
    let (csrf, generatie) = sync::credentials().ok_or("no sync credentials")?;
    let headers = |v: u64| {
        vec![
            ("X-CSRFToken", csrf.clone()),
            ("X-Maatwerk-Generatie", generatie.clone()),
            ("If-Match", format!("\"{v}\"")),
        ]
    };
    // 2. Another device changes it; the next poll brings it in. (Toasts cleared: the app shows the same text
    // once.)
    app(|a| a.app.ctrl.toasts.clear()).await?;
    let other = with_marker(&text, &marker("daar-1"))?;
    let (status, _, _) = sync::raw("PUT", &key, Some(&other), &headers(versie.ok_or("no ETag")?)).await?;
    let t = now_ms();
    sync::poll_now().await;
    let reloaded = wait(3000.0, || has_marker(&marker("daar-1"))).await;
    out["poll"] = json!({
        "other_put": status,
        "reloaded": reloaded,
        "ms": now_ms() - t,
        "kept_own": has_marker(&marker("hier-1")),
        "notice": toasts_with(NOTICE) > 0,
        "toasts": try_app(|a| a.app.ctrl.toasts.iter().map(|t| t.text.clone()).collect::<Vec<_>>()),
    });
    // 3. Another device saves first; this page's change meets a 409 and takes the server's version.
    let (_, text, versie) = sync::raw("GET", &key, None, &[]).await?;
    let other = with_marker(&text, &marker("daar-2"))?;
    let (status, _, _) = sync::raw("PUT", &key, Some(&other), &headers(versie.unwrap_or(0))).await?;
    app(|a| a.app.ctrl.toasts.clear()).await?;
    exec(MarkerCmd::Add {
        at: SourceTime(14.0),
        text: marker("hier-2"),
    })
    .await?;
    app(|a| a.flush_save()).await?;
    let t = now_ms();
    sync::flush_now(10_000.0).await;
    let reloaded = wait(3000.0, || has_marker(&marker("daar-2"))).await;
    let (_, server, _) = sync::raw("GET", &key, None, &[]).await?;
    out["conflict"] = json!({
        "other_put": status,
        "reloaded": reloaded,
        "ms": now_ms() - t,
        "own_change_gone": !has_marker(&marker("hier-2")),
        "server_kept_other": server.contains(&marker("daar-2")) && !server.contains(&marker("hier-2")),
        "notice": toasts_with(NOTICE) > 0,
    });
    // 4. Another device changes the song while it plays: loaded at once, in place (no pause, no jump, no
    // dropout: the playhead's steps and the worker's underruns over the reload).
    app(|a| a.app.ctrl.seek(SourceTime(40.0))).await?;
    app(|a| a.app.ctrl.play_pause()).await?;
    let playing = || reported_status().transport == Transport::Playing;
    if !wait(3000.0, playing).await {
        return Err("not playing for the sync step".into());
    }
    sleep(500).await;
    let (_, text, versie) = sync::raw("GET", &key, None, &[]).await?;
    let other = with_marker(&text, &marker("daar-3"))?;
    let (status, _, _) = sync::raw("PUT", &key, Some(&other), &headers(versie.unwrap_or(0))).await?;
    app(|a| a.app.ctrl.toasts.clear()).await?;
    let poll = async {
        let t = now_ms();
        sync::poll_now().await;
        let reloaded = wait(3000.0, || has_marker(&marker("daar-3"))).await;
        (reloaded, now_ms() - t)
    };
    let (sampled, (reloaded, ms)) = futures_util::future::join(sample(4000.0), poll).await;
    let sampled = sampled?;
    out["while_playing"] = json!({
        "other_put": status,
        "reloaded": reloaded,
        "ms": ms,
        "still_playing": playing(),
        "notice": toasts_with(NOTICE) > 0,
        "steps_back": sampled["steps_back"],
        "max_step_s": sampled["max_step_s"],
        "rate": sampled["rate"],
        "underruns_new": sampled["worker"]["underruns_new"],
    });
    app(|a| a.app.ctrl.play_pause()).await?;
    Ok(out)
}

/// Web extras phase C (the song plays): "Probleem melden…" with a screenshot and "Idee voorstellen…" through the
/// app's window state (as the user fills it in), sent to `serve.py`'s in-memory `api/melding`, read back with
/// `GET api/_meldingen` (the screenshot a PNG, no notes); then the session summary (`api/statistiek`) with the
/// counters of what the self-test did. Screenshots of the windows: `10-probleem`, `11-toon-alles`, `12-bedankt`,
/// `13-idee`.
async fn melding_step() -> Result<Value, String> {
    use maatwerk::ui::melding::{Kind, Phase, open};
    const NOTE: &str = "geheime-notitie-zelftest";
    let mut out = json!({});
    app(|a| a.app.ctrl.set_song_notes(NOTE)).await?;
    app(|a| a.app.ctrl.play_pause()).await?;
    let playing = || reported_status().transport == Transport::Playing;
    wait(3000.0, playing).await;
    let phase = || try_app(|a| a.app.melding.as_ref().map(|m| m.phase.clone())).flatten();
    let send = |kind: Kind| async move {
        let t = now_ms();
        app(|a| {
            if let Some(m) = a.app.melding.as_mut() {
                m.send();
            }
        })
        .await?;
        let done = wait(30_000.0, || {
            matches!(phase(), Some(Phase::Sent(_) | Phase::Failed(_)))
        })
        .await;
        let p = phase();
        Ok::<_, String>(json!({
            "soort": kind.soort(),
            "sent": done,
            "phase": format!("{p:?}"),
            "ms": now_ms() - t,
        }))
    };

    // The problem: the screenshot first (the window opens once it is taken).
    let t = now_ms();
    let s0 = stats_len();
    app(|a| open(&mut a.app, Kind::Probleem)).await?;
    let asked_ms = now_ms() - t;
    let opened = wait(5000.0, || matches!(phase(), Some(Phase::Editing))).await;
    let (shot, capture_ms) = try_app(|a| {
        let m = a.app.melding.as_ref();
        (
            m.and_then(|m| m.shot.as_ref().map(|s| s.resolution())),
            m.map(|m| (m.capture_ms, m.capture_frames)),
        )
    })
    .unwrap_or_default();
    out["probleem_open"] = json!({
        "opened": opened, "ms": now_ms() - t, "open_call_ms": asked_ms, "capture_ms_frames": capture_ms, "shot": shot,
    });
    sleep(1100).await;
    out["probleem_open"]["worker"] = stats_since(s0);
    let s0 = stats_len();
    app(|a| {
        if let Some(m) = a.app.melding.as_mut() {
            m.what = "Zelftest: het geluid haperde even bij de loop.".into();
            m.doing = "Loop op 70 %, toonhoogte −1.".into();
            m.include_shot = true;
        }
    })
    .await?;
    sleep(400).await;
    screenshot("10-probleem").await;
    app(|a| {
        if let Some(m) = a.app.melding.as_mut() {
            m.show_all = true;
        }
    })
    .await?;
    sleep(400).await;
    screenshot("11-toon-alles").await;
    sleep(1100).await;
    out["probleem_preview_worker"] = stats_since(s0);
    let s0 = stats_len();
    out["probleem"] = send(Kind::Probleem).await?;
    sleep(1100).await;
    out["probleem"]["worker"] = stats_since(s0);
    sleep(300).await;
    screenshot("12-bedankt").await;
    app(|a| a.app.melding = None).await?;

    // The idea.
    app(|a| open(&mut a.app, Kind::Idee)).await?;
    app(|a| {
        if let Some(m) = a.app.melding.as_mut() {
            m.title = "Zelftest-idee".into();
            m.text = "Een knop die de loop vijf keer speelt en dan stopt.".into();
        }
    })
    .await?;
    sleep(400).await;
    screenshot("13-idee").await;
    out["idee"] = send(Kind::Idee).await?;
    app(|a| a.app.melding = None).await?;
    out["played_through"] = json!(playing());
    app(|a| a.app.ctrl.play_pause()).await?;

    // What the server got.
    let (status, text, _) = super::sync::raw_url("GET", "api/_meldingen").await?;
    let got: Value = serde_json::from_str(&text).unwrap_or_default();
    let list = got.as_array().cloned().unwrap_or_default();
    let by = |kind: &str| list.iter().rev().find(|m| m["soort"] == kind).cloned();
    if let (Some(p), Some(i)) = (by("probleem"), by("idee")) {
        let env = &p["omgeving"];
        let keys = |v: &Value| v.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>());
        out["server"] = json!({
            "status": status,
            "probleem_png_bytes": p["png"],
            "probleem_keys": keys(env),
            "probleem_nummer": env["nummer"],
            "probleem_audio_minutes": env["audio"]["per_minuut"].as_array().map(Vec::len),
            "probleem_log_lines": env["log"].as_array().map(Vec::len),
            "probleem_tekst": p["tekst"],
            "notes_absent": !p.to_string().contains(NOTE),
            "idee_keys": keys(&i["omgeving"]),
            "idee_titel": i["titel"],
        });
    } else {
        out["server"] = json!({ "status": status, "error": "not both received", "got": got });
    }
    // The session summary, as the 5-minute timer sends it.
    out["statistiek_status"] = json!(super::stats::send_now().await);
    out["statistiek_ticks"] = json!(super::stats::ticks());
    let (_, text, _) = super::sync::raw_url("GET", "api/_statistiek").await?;
    let all: Value = serde_json::from_str(&text).unwrap_or_default();
    out["statistiek"] = all
        .get(super::stats::session_id())
        .cloned()
        .unwrap_or(Value::Null);
    Ok(out)
}

/// A second browser (`?synccheck=1`, an empty profile): what it opens from the server after its start.
async fn sync_check() -> Result<Value, String> {
    let t0 = now_ms();
    // Since phase D the app opens on the start screen: "Verder" opens the song the first browser left.
    let now = maatwerk::diag::unix_now();
    if wait(30_000.0, || {
        try_app(|a| a.app.ctrl.web_start(now).is_some()).unwrap_or(false)
    })
    .await
    {
        app(|a| a.app.ctrl.web_continue()).await?;
    }
    if !wait(120_000.0, || open_song().is_some()).await {
        return Err("no song open after 120 s".into());
    }
    let markers = try_app(|a| {
        (a.app.ctrl.state.project.markers.iter())
            .filter(|m| m.text.starts_with("sync-"))
            .map(|m| m.text.clone())
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    // Web extras phase E: the rondleiding was answered in the first browser (synced `oefenen.json`): not asked here.
    sleep(500).await;
    let tour_asked = try_app(|a| a.app.tour.asking).unwrap_or(false);
    Ok(json!({
        "mode": format!("{:?}", sync::mode()),
        "open_song": open_song(),
        "rondleiding_asked": tour_asked,
        "markers": markers,
        "ms": now_ms() - t0,
    }))
}

/// Hands the offline step's first part to the test (`window.__mwOffline`): without a network nothing reaches
/// `/report`.
fn leave_for_test(part: &Value) {
    if let Some(w) = web_sys::window() {
        let _ = js_sys::Reflect::set(&w, &"__mwOffline".into(), &part.to_string().into());
    }
}

/// Web extras phase F (`web/run-chromium.py --offline`, after a first visit that played the first song): the page
/// was opened without a network, from what `sw.js` and `localStorage` keep. The start screen says so; the first
/// song opens and plays (underruns counted); a marker is added (kept in the browser); the second song, never
/// opened, says it is not on this device while the first plays on. Then (the test puts the network back) the
/// marker reaches the server.
async fn offline_step(report: &mut Value) -> Result<(), String> {
    const NOT_KEPT: &str = "nog niet op dit toestel bewaard";
    let rt = rt();
    let t0 = now_ms();
    let mut out = json!({ "mode_at_start": format!("{:?}", sync::mode()) });
    if !wait(30_000.0, || {
        rt.loader.borrow().index.is_some() || rt.loader.borrow().index_error.is_some()
    })
    .await
    {
        return Err("no index after 30 s".into());
    }
    out["index_ms"] = json!(now_ms() - t0);
    out["index_error"] = json!(rt.loader.borrow().index_error.clone());
    let index = rt.loader.borrow().index.clone().ok_or("index unreadable")?;
    let show = index.shows.first().ok_or("no show")?.clone();
    let now = maatwerk::diag::unix_now();
    if !wait(10_000.0, || {
        try_app(|a| a.app.ctrl.web_start(now).is_some()).unwrap_or(false)
    })
    .await
    {
        return Err("no start screen after 10 s".into());
    }
    out["start_screen_offline_line"] = json!(try_app(|a| a.app.ctrl.web_offline()));
    out["go"] = json!(
        try_app(|a| a
            .app
            .ctrl
            .web_start(now)
            .and_then(|i| i.go.as_ref().map(|g| g.label.clone())))
        .flatten()
    );
    let t = now_ms();
    app(|a| a.app.ctrl.web_continue()).await?;
    if !wait(60_000.0, || {
        !rt.engine.borrow().ready.is_empty() && open_song().is_some()
    })
    .await
    {
        return Err("the first song did not open offline within 60 s".into());
    }
    let first = open_song().unwrap_or_default();
    out["first_song"] = json!(first);
    out["first_song_ms"] = json!(now_ms() - t);
    sleep(300).await;
    let asked = try_app(|a| a.app.tour.asking).unwrap_or(false);
    out["tour_asked"] = json!(asked);
    if asked {
        app(|a| maatwerk::ui::tour::answer(&mut a.app, false)).await?;
    }
    audio::resume();
    if !wait(5_000.0, || reported_status().load == LoadState::Ready).await {
        return Err(format!("load state not Ready: {:?}", reported_status().load));
    }
    app(|a| a.app.ctrl.seek(SourceTime(30.0))).await?;
    app(|a| a.app.ctrl.play_pause()).await?;
    if !wait(3_000.0, || reported_status().transport == Transport::Playing).await {
        return Err("not playing 3 s after Play".into());
    }
    out["play"] = sample(10_000.0).await?;
    // A change, kept in this browser until the server is back.
    exec(MarkerCmd::Add {
        at: SourceTime(40.0),
        text: "offline-1".into(),
    })
    .await?;
    app(|a| a.flush_save()).await?;
    let key = maatwerk::store::key::song(&show.id, &first);
    out["marker_in_browser"] = json!(
        local_storage()
            .and_then(|s| s.get_item(&key).ok().flatten())
            .is_some_and(|t| t.contains("offline-1"))
    );
    // A song this browser never opened: it says so, the first one plays on.
    let other = (show.songs.iter())
        .find(|s| s.key != first)
        .map(|s| s.key.clone())
        .ok_or("no second song")?;
    let s0 = stats_len();
    app(|a| a.app.ctrl.open_show_song(&other)).await?;
    let said = wait(30_000.0, || toasts_with(NOT_KEPT) > 0).await;
    let during = sample(2_000.0).await?;
    out["uncached"] = json!({
        "song": other,
        "said": said,
        "toast": try_app(|a| a.app.ctrl.toasts.iter().map(|t| t.text.clone()).find(|t| t.contains(NOT_KEPT))).flatten(),
        "still_open": open_song(),
        "still_playing": reported_status().transport == Transport::Playing,
        "loading": try_app(|a| a.app.ctrl.loading()),
        "worker": stats_since(s0),
        "sample": during,
    });
    app(|a| a.app.ctrl.play_pause()).await?;
    out["ms"] = json!(now_ms() - t0);
    leave_for_test(&out);
    // The test puts the network back: the sync catches up (the browser's `online` event, else its next try).
    let t = now_ms();
    let caught_up = wait(180_000.0, || {
        sync::mode() == sync::Mode::On && sync::credentials().is_some() && !sync::waiting()
    })
    .await;
    let ms = now_ms() - t;
    // The app takes `Offline(false)` with its next frame.
    let line_gone = wait(3_000.0, || {
        try_app(|a| !a.app.ctrl.web_offline()).unwrap_or(false)
    })
    .await;
    out["back_online"] = json!({
        "caught_up": caught_up,
        "ms": ms,
        "mode": format!("{:?}", sync::mode()),
        "offline_line_gone": line_gone,
    });
    if caught_up {
        let (status, text, _) = sync::raw("GET", &key, None, &[]).await?;
        out["back_online"]["marker_on_server"] = json!(status == 200 && text.contains("offline-1"));
    }
    report["offline"] = out;
    Ok(())
}
