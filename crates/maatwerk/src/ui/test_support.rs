//! The shared harness of the headless UI tests (egui_kittest, no renderer): the main window on a [`FakeEngine`]
//! with a manual clock, pointer gestures, and the one temp-dir helper of all tests.
//!
//! The tests live inside the binary crate (not in `tests/`): `maatwerk` has no library target, so an
//! integration test could only reach `ui` by re-including `main.rs`'s whole module tree.

#[cfg(unix)]
use std::path::Path;
use std::sync::Arc;

use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, TouchPhase, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mw_core::time::SourceTime;
use mw_core::{MusicalPos, RecBar};

use super::app::MaatwerkApp;
use super::controller::Controller;
use super::engine::{EngineKind, FakeEngine, FakeProbe, ManualClock};
use super::timeline::Geom;

/// A temp dir for test files (never the real `~/.config`): in `$MW_TEST_TMP` when set (scripts/env.local.sh can
/// point it at a roomy disk), else in the system temp dir. Keep it short enough for a socket path (`sun_path`:
/// 108 bytes). Private (`0700`) whatever the umask: the IPC tests use it as the socket's directory, which must not
/// be readable by others (with umask 022, as on GitHub's runners, it would be `0755`).
pub fn temp_dir(prefix: &str) -> tempfile::TempDir {
    let base = std::env::var_os("MW_TEST_TMP")
        .filter(|v| !v.is_empty())
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    std::fs::create_dir_all(&base).expect("temp base");
    let dir = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(base)
        .expect("temp dir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("temp dir 0700");
    }
    dir
}

/// The factor on a timing test's budget: 3 on a shared CI runner (the `CI` variable, which GitHub Actions sets),
/// else 1. The tests keep printing what they measured.
pub fn timing_slack() -> u32 {
    if std::env::var_os("CI").is_some() { 3 } else { 1 }
}

/// An app on a [`FakeEngine`] with a manual clock, without a song and without a config folder.
pub fn fake_app() -> (MaatwerkApp, FakeProbe, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::default());
    let fake = FakeEngine::with_clock(clock.clone(), 0.0);
    let probe = fake.probe();
    let app = MaatwerkApp::new(Controller::new(Box::new(fake), EngineKind::Fake));
    (app, probe, clock)
}

/// `app` in a `w`×`h` window at 60 frames per second, three frames drawn.
pub fn harness(app: MaatwerkApp, w: f32, h: f32) -> Harness<'static, MaatwerkApp> {
    let mut h = Harness::builder()
        .with_size(Vec2::new(w, h))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut MaatwerkApp| app.ui(ui), app);
    h.run_steps(3);
    h
}

/// Clicks at `at` and lets `settle` frames pass.
pub fn click<S>(h: &mut Harness<'_, S>, at: Pos2, settle: usize) {
    h.hover_at(at);
    h.run_steps(1);
    h.drag_at(at);
    h.run_steps(1);
    h.drop_at(at);
    h.run_steps(settle);
}

/// Drags from `from` to `to` in six moves and lets `settle` frames pass.
pub fn drag<S>(h: &mut Harness<'_, S>, from: Pos2, to: Pos2, settle: usize) {
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    h.run_steps(1);
    for k in 1..=6 {
        h.hover_at(from + (to - from) * (k as f32 / 6.0));
        h.run_steps(1);
    }
    h.drop_at(to);
    h.run_steps(settle);
}

pub struct T {
    pub h: Harness<'static, MaatwerkApp>,
    pub probe: FakeProbe,
    pub clock: Arc<ManualClock>,
    /// Frames after a key, click, press or drag.
    pub settle: usize,
}

/// The demo song in a 1600×1000 window.
pub fn setup() -> T {
    demo(1600.0, 1000.0)
}

/// The demo song in a `w`×`h` window.
pub fn demo(w: f32, h: f32) -> T {
    setup_with(w, h, |app| app.open_demo())
}

/// A `w`×`h` window with the song (and anything else) `open` installs.
pub fn setup_with(w: f32, h: f32, open: impl FnOnce(&mut MaatwerkApp)) -> T {
    let (mut app, probe, clock) = fake_app();
    open(&mut app);
    T {
        h: harness(app, w, h),
        probe,
        clock,
        settle: 2,
    }
}

impl T {
    pub fn frames(&mut self, n: usize) {
        self.h.run_steps(n);
    }

    pub fn app(&self) -> &MaatwerkApp {
        self.h.state()
    }

    pub fn app_mut(&mut self) -> &mut MaatwerkApp {
        self.h.state_mut()
    }

    pub fn key(&mut self, key: egui::Key, m: Modifiers) {
        self.h.key_press_modifiers(m, key);
        self.frames(2);
    }

    /// A key as egui-winit 0.38 reports it: the logical key plus the physical one.
    pub fn raw_key(&mut self, logical: egui::Key, physical: egui::Key, m: Modifiers) {
        for pressed in [true, false] {
            self.h.event(Event::Key {
                key: logical,
                physical_key: Some(physical),
                pressed,
                repeat: false,
                modifiers: m,
            });
        }
        self.frames(2);
    }

    pub fn typed(&mut self, text: &str) {
        for c in text.chars() {
            self.h.event(Event::Text(c.to_string()));
        }
        self.frames(1);
    }

    /// Clicks the widget labelled `label`.
    pub fn press(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.frames(self.settle);
    }

    /// Opens the "☰" menu and clicks its item `item` (e.g. "Rooster…" opens that window).
    pub fn menu(&mut self, item: &str) {
        self.press(super::menu::MENU);
        self.press(item);
    }

    /// The open menu's widget labelled `label` (the start screen has an "Openen…" and an "Openen" too).
    pub fn in_menu<'a>(&'a self, label: &'a str) -> egui_kittest::Node<'a> {
        let mut nodes = self
            .h
            .query_all_by_label(label)
            .filter(|n| n.rect().left() < 340.0);
        let node = nodes.next().unwrap_or_else(|| panic!("{label} not in the menu"));
        assert!(nodes.next().is_none(), "{label} twice in the menu");
        node
    }

    pub fn click(&mut self, at: Pos2) {
        click(&mut self.h, at, self.settle);
    }

    pub fn drag(&mut self, from: Pos2, to: Pos2) {
        drag(&mut self.h, from, to, self.settle);
    }

    /// Hovers `at` and turns the mouse wheel by `dy` `unit`s (no frames after it).
    pub fn wheel_at(&mut self, at: Pos2, unit: MouseWheelUnit, dy: f32) {
        self.h.hover_at(at);
        self.frames(1);
        self.h.event(Event::MouseWheel {
            unit,
            delta: vec2(0.0, dy),
            modifiers: Modifiers::NONE,
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
        });
    }

    pub fn track(&self, id: &str) -> mw_core::mixer::Track {
        let tracks = &self.app().ctrl.state.project.tracks;
        tracks.iter().find(|x| x.id.as_str() == id).unwrap().clone()
    }

    /// Lets `secs` pass on both clocks (engine and UI frames at 60 Hz).
    pub fn play_for(&mut self, secs: f64) {
        let frames = (secs * 60.0).round() as usize;
        for _ in 0..frames {
            self.clock.advance(1.0 / 60.0);
            self.frames(1);
        }
    }

    pub fn bar(&self, n: u32) -> SourceTime {
        self.app().ctrl.state.grid().unwrap().bar_start(RecBar(n))
    }

    pub fn beat(&self, bar: u32, beat: u16) -> SourceTime {
        let grid = self.app().ctrl.state.grid().unwrap();
        grid.time(MusicalPos::at_beat(RecBar(bar), beat)).unwrap()
    }

    pub fn geom(&self) -> Geom {
        self.app().geom.expect("timeline drawn")
    }

    pub fn seek(&mut self, to: SourceTime) {
        self.app_mut().ctrl.seek(to);
        self.frames(1);
    }

    pub fn playhead(&self) -> SourceTime {
        self.app().ctrl.playhead()
    }

    /// The playhead is inside the visible part of the timeline.
    pub fn playhead_visible(&self) -> bool {
        let ph = self.playhead().0;
        let (a, b) = self.geom().visible();
        ph >= a && ph <= b
    }

    /// Shows display bars `a..=b` in the timeline.
    pub fn show_bars(&mut self, a: i32, b: i32) {
        self.app_mut().view.center_on_bars = Some((a, b));
        self.frames(2);
    }
}

// ------------------------------------------------------------------------------------------ analysis (S1)

/// Writes an executable shell script.
#[cfg(unix)]
pub fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A data folder under `dir` with fake analysis workers (shell scripts speaking protocol v1) as providers:
/// `beats` answers 12 beats at 120 BPM from 0.5 s (with `slow` it never answers: it only stops on a cancel or
/// EOF); `separate` copies its input to `vocals.flac` (Demucs models), or with `model` `fv4_sw` returns the six
/// stems (vocals = the input, the others 30 s of silence) with `gain` 0.5 (0.7.0); `split_vocals` returns
/// `vocals_lead` = its vocals, `vocals_backing` = silence, and the `_dry` ones when it gets `vocals_dry`;
/// `dereverb` returns `vocals_dry` = its vocals, and `vocals_lead_dry` = its lead, `vocals_backing_dry` = silence
/// when it gets the parts. A fake `uv` makes a fake venv, so `setup` works. With `installed` the environment
/// counts as set up already.
#[cfg(unix)]
pub fn fake_analysis(
    dir: &Path,
    installed: bool,
    slow: bool,
) -> (
    crate::analysis::setup::DataDir,
    crate::analysis::providers::Providers,
) {
    let dd = crate::analysis::setup::DataDir::at(dir.join("data"));
    std::fs::create_dir_all(&dd.workers).unwrap();
    std::fs::create_dir_all(dd.uv.parent().unwrap()).unwrap();
    std::fs::write(dd.workers.join("uv.lock"), "version = 1\n").unwrap();
    script(
        &dd.uv,
        r#"if [ "$1" = venv ]; then for last; do :; done; mkdir -p "$last/bin"
printf '#!/bin/sh\necho torch nep\n' > "$last/bin/python"; chmod +x "$last/bin/python"; fi
echo "uv $1" >&2"#,
    );
    if installed {
        std::fs::create_dir_all(dd.python().parent().unwrap()).unwrap();
        std::fs::write(dd.python(), "").unwrap();
        let h = crate::analysis::cache::sha256_file(&dd.workers.join("uv.lock")).unwrap();
        std::fs::write(dd.venv().join(".maatwerk-setup"), format!("lock_sha256={h}\n")).unwrap();
    }
    let id = r#"read req
ID=$(printf '%s' "$req" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')"#;
    let beats = dir.join("beats.sh");
    let answer = r#"echo '{"v":1,"id":"'"$ID"'","result":{"beats":[0.5,1.0,1.5,2.0,2.5,3.0,3.5,4.0,4.5,5.0,5.5,6.0],"downbeats":[0.5,2.5,4.5]}}'"#;
    if slow {
        script(
            &beats,
            &format!(
                "{id}\necho '{{\"v\":1,\"id\":\"'\"$ID\"'\",\"progress\":0.4,\"message\":\"tellen\"}}'\n\
                 while read line; do case \"$line\" in *cancel*) exit 0;; esac; done"
            ),
        );
    } else {
        script(&beats, &format!("{id}\n{answer}"));
    }
    let silence = dir.join("silence.flac");
    crate::analysis::flac::write(&silence, &vec![0; 30 * 44_100 * 2], 2, 16, 44_100).unwrap();
    let field = |k: &str| format!(r#"$(printf '%s' "$req" | sed -n 's/.*"{k}":"\([^"]*\)".*/\1/p')"#);
    let sep = dir.join("separate.sh");
    script(
        &sep,
        &format!(
            r#"{id}
out={out}
inp={inp}
model={model}
cp "$inp" "$out/vocals.flac"
if [ "$model" = fv4_sw ]; then
  for s in drums bass guitar piano other; do cp '{silence}' "$out/$s.flac"; done
  echo '{{"v":1,"id":"'"$ID"'","result":{{"files":{{"vocals":"vocals.flac","drums":"drums.flac","bass":"bass.flac","guitar":"guitar.flac","piano":"piano.flac","other":"other.flac"}},"sample_rate":44100,"gain":0.5}}}}'
else
  echo '{{"v":1,"id":"'"$ID"'","result":{{"files":{{"vocals":"vocals.flac"}},"sample_rate":44100}}}}'
fi"#,
            out = field("out_dir"),
            inp = field("input"),
            model = field("model"),
            silence = silence.display(),
        ),
    );
    let split = dir.join("split.sh");
    script(
        &split,
        &format!(
            r#"{id}
out={out}
voc={voc}
dry={dry}
cp "$voc" "$out/lead.flac"
cp '{silence}' "$out/backing.flac"
if [ -n "$dry" ]; then
  cp "$dry" "$out/lead_dry.flac"; cp '{silence}' "$out/backing_dry.flac"
  echo '{{"v":1,"id":"'"$ID"'","result":{{"files":{{"vocals_lead":"lead.flac","vocals_backing":"backing.flac","vocals_lead_dry":"lead_dry.flac","vocals_backing_dry":"backing_dry.flac"}},"sample_rate":44100}}}}'
else
  echo '{{"v":1,"id":"'"$ID"'","result":{{"files":{{"vocals_lead":"lead.flac","vocals_backing":"backing.flac"}},"sample_rate":44100}}}}'
fi"#,
            out = field("out_dir"),
            voc = field("vocals"),
            dry = field("vocals_dry"),
            silence = silence.display(),
        ),
    );
    let dereverb = dir.join("dereverb.sh");
    script(
        &dereverb,
        &format!(
            r#"{id}
out={out}
voc={voc}
lead={lead}
cp "$voc" "$out/dry.flac"
if [ -n "$lead" ]; then
  cp "$lead" "$out/lead_dry.flac"; cp '{silence}' "$out/backing_dry.flac"
  echo '{{"v":1,"id":"'"$ID"'","result":{{"files":{{"vocals_dry":"dry.flac","vocals_lead_dry":"lead_dry.flac","vocals_backing_dry":"backing_dry.flac"}},"sample_rate":44100}}}}'
else
  echo '{{"v":1,"id":"'"$ID"'","result":{{"files":{{"vocals_dry":"dry.flac"}},"sample_rate":44100}}}}'
fi"#,
            out = field("out_dir"),
            voc = field("vocals"),
            lead = field("vocals_lead"),
            silence = silence.display(),
        ),
    );
    let mut p = crate::analysis::providers::Providers::default();
    p.beats.command = vec!["/bin/sh".into(), beats.display().to_string()];
    p.separator.command = vec!["/bin/sh".into(), sep.display().to_string()];
    p.split_vocals.command = vec!["/bin/sh".into(), split.display().to_string()];
    p.dereverb.command = vec!["/bin/sh".into(), dereverb.display().to_string()];
    (dd, p)
}

/// A 30 s stereo WAV of quiet noise at 44.1 kHz.
#[cfg(unix)]
pub fn noise_wav(path: &Path) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    let mut x: u32 = 99;
    for _ in 0..30 * 44_100 * 2 {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        w.write_sample(((x >> 16) as i16) / 8).unwrap();
    }
    w.finalize().unwrap();
}

/// Opens `wav` for real (`session::open_in`) and installs it in `app`'s controller after turning on the
/// analysis with `dd`/`providers` and the cache root `root`.
#[cfg(unix)]
pub fn open_with_analysis(
    ctrl: &mut Controller,
    wav: &Path,
    root: &Path,
    dd: crate::analysis::setup::DataDir,
    providers: crate::analysis::providers::Providers,
) {
    ctrl.enable_local_analysis(dd, root.to_path_buf(), providers);
    let opened = crate::session::open_in(wav, root, &|_, _| {}).expect("open the wav");
    ctrl.install(opened, true, None);
}
