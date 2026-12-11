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
use mw_core::command::{EqCmd, LoopCmd, MixerCmd, TransportCmd};
use mw_core::mixer::{EqBand, EqTarget};
use mw_core::time::SourceTime;
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use super::api::WebHost as _;
use super::engine::{WebEngine, reported_status};
use super::loader::{Host, requests};
use super::{audio, log, now_ms, repaint, rt};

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
    clear_store();
    let mut report = json!({ "query": web_sys::window().and_then(|w| w.location().search().ok()) });
    let t0 = now_ms();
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

/// The test profile starts without the user's songs and settings.
fn clear_store() {
    if let Some(s) = local_storage() {
        for k in store_keys().into_iter().filter(|k| k.starts_with("maatwerk/")) {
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
    // The app opens the show's first song itself (the store is empty); ask only if it did not.
    if !wait(3000.0, || requests() > 0).await {
        Host.request_song(&show.id, &show.songs.first().ok_or("no song")?.key);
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
    screenshot("1-geladen").await;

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

    // Another song while this one plays (stretched: the worker's hardest case): it plays on while the next one
    // loads.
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
    sleep(1200).await; // one more stats message
    Ok(())
}
