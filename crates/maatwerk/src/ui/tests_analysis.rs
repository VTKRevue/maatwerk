//! UI of the analysis on this computer (S1): banner, installation window, progress in the top bar, stop in the
//! menu, the separation model in Instellingen. Fake workers and a fake uv (`test_support::fake_analysis`).

use web_time::{Duration, Instant};

use egui_kittest::kittest::{NodeT, Queryable};

use super::controller::{
    BANNER_TEXT, GRID_TIME, INSTALL_BUTTON, REDO_GRID, REDO_STEMS, SETUP_CONFIRM, SETUP_MODEL_QUESTION,
    SETUP_QUESTION, STEMS_READY,
};
use super::test_support::{T, fake_analysis, noise_wav, open_with_analysis, script, setup_with, temp_dir};
use crate::settings::SeparationModel;

/// A real (short) song with the analysis set up by `fake_analysis(installed, slow)`.
fn song(installed: bool, slow: bool) -> (T, tempfile::TempDir) {
    song_at(1600.0, installed, slow)
}

/// [`song`] in a window `w` px wide.
fn song_at(w: f32, installed: bool, slow: bool) -> (T, tempfile::TempDir) {
    let d = temp_dir("ui-ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), installed, slow);
    let root = d.path().join("cache");
    let t = setup_with(w, 1000.0, |app| {
        open_with_analysis(&mut app.ctrl, &wav, &root, dd, providers)
    });
    (t, d)
}

/// Draws frames (real time passes for the workers) until `done`.
fn frames_until(t: &mut T, what: &str, done: impl Fn(&T) -> bool) {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        t.frames(1);
        if done(t) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for: {what}");
}

/// Draws frames until the fake analysis of [`song`] is done and settled: the grid in, the stems loaded, nothing
/// queued or loading. Not just "idle and not loading": the queue is idle a few frames before the controller polls
/// the separation's last update, and only then does the stems loader start (the "Het nummer laadt nog" of
/// [`super::controller::Controller::redo_disabled`], which hides the redo rows and the curve hint).
fn frames_until_analysed(t: &mut T) {
    frames_until(t, "analysed, stems loaded", |t| {
        let c = &t.app().ctrl;
        c.state.grid().is_some()
            && c.loaded_tracks.iter().any(|id| id.as_str() == "vocals")
            && !c.analysis_busy()
            && !c.loading()
    });
}

#[test]
fn the_banner_offers_the_installation_and_the_jobs_follow() {
    let (mut t, _d) = song(false, false);
    t.h.get_by_label(BANNER_TEXT);
    t.press(INSTALL_BUTTON);
    // The window says what and where, and installs on request.
    t.h.get_by_label_contains("PyTorch (enkel CPU), beat_this en de modellen");
    t.press(SETUP_CONFIRM);
    assert!(t.app().ctrl.analysis_setup_running() || t.app().ctrl.analysis_installed());
    assert!(
        t.h.query_by_label(BANNER_TEXT).is_none(),
        "no banner while installing"
    );
    frames_until(&mut t, "installed, analysed", |t| {
        t.app().ctrl.state.grid().is_some()
    });
    assert!(t.app().ctrl.analysis_installed());
}

#[test]
fn the_banner_can_be_dismissed() {
    let (mut t, _d) = song(false, false);
    t.press("Niet nu");
    assert!(t.h.query_by_label(BANNER_TEXT).is_none());
    // The menu still offers it, saying on hover what it is for.
    t.press(super::menu::MENU);
    let row = t.in_menu(INSTALL_BUTTON).rect();
    t.h.hover_at(row.center());
    t.frames(45);
    t.h.get_by_label(super::menu::INSTALL_HOVER);
    t.press(INSTALL_BUTTON);
    t.h.get_by_label(SETUP_CONFIRM);
    t.press("Annuleren");
    assert!(!t.app().ctrl.analysis.confirm_open);
}

/// The user asked for one clear question with the sizes before anything is downloaded (0.4.0 step 4): the
/// banner, the ☰ row and Instellingen only open the window; only its button starts uv.
#[test]
fn nothing_is_downloaded_before_the_question_is_answered() {
    let (mut t, d) = song(false, false);
    let data = d.path().join("data");
    let untouched = |t: &T| {
        !t.app().ctrl.analysis_setup_running()
            && !data.join("venv").exists()
            && !data.join("logs").join("setup.log").exists()
    };
    t.press(INSTALL_BUTTON);
    t.frames(3);
    // 0.7.0: the model first ("goed" is the default), then one question with the download size and the disk
    // space of that model.
    t.h.get_by_label(SETUP_MODEL_QUESTION);
    let question = |m: SeparationModel| format!("{SETUP_QUESTION} {}", m.setup_download());
    let disk = |m: SeparationModel| {
        format!(
            "Nodig: {} vrije schijfruimte in {}",
            m.setup_disk(),
            data.display()
        )
    };
    t.h.get_by_label(&question(SeparationModel::Best));
    t.h.get_by_label_contains(&disk(SeparationModel::Best));
    assert!(SETUP_QUESTION.ends_with("downloaden?"));
    assert!(SeparationModel::Best.setup_download().ends_with("GB"));
    assert!(
        t.h.query_by_label(SeparationModel::Fast.label()).is_none(),
        "two choices"
    );
    // Choosing "snel" is the setting; the sizes follow.
    t.press(SeparationModel::Good.label());
    assert_eq!(t.app().ctrl.settings.separation_model, SeparationModel::Good);
    t.h.get_by_label(&question(SeparationModel::Good));
    t.h.get_by_label_contains(&disk(SeparationModel::Good));
    assert!(untouched(&t), "the window alone starts nothing");
    t.press("Annuleren");
    t.frames(3);
    assert!(untouched(&t), "cancelled: nothing downloaded");
    // Instellingen and the ☰ row open the same question.
    t.press("Niet nu");
    t.app_mut().settings_open = true;
    t.frames(2);
    t.press(INSTALL_BUTTON);
    t.app_mut().settings_open = false;
    t.frames(2);
    t.h.get_by_label_contains(SETUP_QUESTION);
    assert!(untouched(&t));
    t.press("Annuleren");
    t.menu(INSTALL_BUTTON);
    t.h.get_by_label_contains(SETUP_QUESTION);
    assert!(untouched(&t));
    t.press(SETUP_CONFIRM);
    assert!(t.app().ctrl.analysis_setup_running() || t.app().ctrl.analysis_installed());
    frames_until(&mut t, "installed", |t| t.app().ctrl.analysis_installed());
    assert!(data.join("logs").join("setup.log").is_file());
}

#[test]
fn progress_in_the_top_bar_and_stop_in_the_menu() {
    let (mut t, _d) = song(true, true);
    assert!(t.h.query_by_label(BANNER_TEXT).is_none(), "installed: no banner");
    frames_until(&mut t, "progress shown", |t| {
        t.h.query_by_label_contains("Analyse: tellen… 40 %").is_some()
    });
    t.menu("Analyse stoppen");
    frames_until(&mut t, "stopped", |t| !t.app().ctrl.analysis_busy());
    t.frames(2);
    assert!(t.h.query_by_label_contains("Analyse: tellen").is_none());
    t.h.get_by_label_contains("Analyse gestopt");
    // Start again from the menu.
    t.menu("Analyse starten");
    assert!(t.app().ctrl.analysis_busy());
    t.app_mut().ctrl.cancel_analysis();
    frames_until(&mut t, "stopped again", |t| !t.app().ctrl.analysis_busy());
}

/// R2: the two ☰ rows each ask first, saying what is replaced and how long it takes; Esc cancels, Enter starts.
#[test]
fn analysing_again_asks_first() {
    let (mut t, _d) = song(true, false);
    frames_until_analysed(&mut t);
    t.press(super::menu::MENU);
    for row in [REDO_GRID, REDO_STEMS] {
        let why = t.app().ctrl.redo_disabled(super::controller::Redo::Grid);
        assert!(!t.in_menu(row).accesskit_node().is_disabled(), "{row}: {why:?}");
    }
    t.press(REDO_GRID);
    t.h.get_by_label_contains(&format!("opnieuw bepaald uit de opname ({GRID_TIME}"));
    t.h.get_by_label_contains("ook als je het bewerkt hebt. Ctrl + Z brengt het vorige terug");
    t.key(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(t.app().ctrl.analysis.redo_confirm.is_none());
    assert!(
        t.h.query_by_label_contains("ook als je het bewerkt hebt")
            .is_none()
    );
    assert!(!t.app().ctrl.analysis_busy(), "cancelled: nothing runs");
    // The stems: the model of Instellingen, named, with its time.
    t.app_mut().ctrl.settings.separation_model = SeparationModel::Fast;
    t.menu(REDO_STEMS);
    t.h.get_by_label_contains(&format!(
        "met het model uit Instellingen: {}. Dat duurt ±4 min",
        SeparationModel::Fast.label()
    ));
    t.press("Annuleren");
    assert!(t.app().ctrl.analysis.redo_confirm.is_none());
    // Enter starts; the rows are disabled while it runs, with the reason on hover.
    t.menu(REDO_GRID);
    t.probe.take_log();
    t.key(egui::Key::Enter, egui::Modifiers::NONE);
    assert!(t.app().ctrl.analysis.redo_confirm.is_none());
    t.h.get_by_label_contains("Het rooster wordt opnieuw bepaald");
    // Enter is not "Restart" (Enter in the keymap) while the question is open.
    let seeks = t.probe.take_log();
    assert!(
        !seeks
            .iter()
            .any(|e| matches!(e, mw_audio::facade::EngineCommand::Seek(_))),
        "{seeks:?}"
    );
    frames_until(&mut t, "done", |t| {
        t.app()
            .ctrl
            .toasts
            .iter()
            .any(|x| x.text.starts_with("Het rooster is opnieuw bepaald"))
    });
    // While it ran the rows were disabled (the reason on hover): `the_rows_say_why_they_cannot_run`.
}

/// Review 0.4.1 (opnieuw 3, probe E; stijl 3): Enter starts only when no widget has the keyboard: a line typed in
/// the notes while the question is open is not a "yes", and Enter on a Tab-focused "Annuleren" cancels.
#[test]
fn enter_in_a_field_or_on_cancel_does_not_start_analysing_again() {
    let (mut t, _d) = song(true, false);
    frames_until_analysed(&mut t);
    t.menu(REDO_GRID);
    assert!(t.app().ctrl.analysis.redo_confirm.is_some());
    t.h.get_by_label(super::notes::NOTES_FIELD).click();
    t.frames(2);
    t.typed("intro");
    t.key(egui::Key::Enter, egui::Modifiers::NONE);
    assert!(!t.app().ctrl.analysis_busy(), "Enter in the notes: no re-run");
    assert!(t.app().ctrl.analysis.redo_confirm.is_some(), "still asking");
    assert!(
        (t.app().ctrl.state.project.notes.as_deref()).is_some_and(|n| n.starts_with("intro")),
        "{:?}",
        t.app().ctrl.state.project.notes
    );
    // Enter on the focused "Annuleren" cancels, nothing more.
    t.h.get_by_label("Annuleren").focus();
    t.frames(2);
    t.key(egui::Key::Enter, egui::Modifiers::NONE);
    assert!(t.app().ctrl.analysis.redo_confirm.is_none());
    assert!(!t.app().ctrl.analysis_busy());
    // The app keeps the controller's Undo key (for the toasts) to the keymap.
    assert_eq!(t.app().ctrl.undo_key.as_deref(), Some("Ctrl + Z"));
    t.app_mut().keymap.set(
        mw_core::Action::Undo,
        vec![mw_core::KeyChord::plain(mw_core::Key::U)],
    );
    t.frames(1);
    assert_eq!(t.app().ctrl.undo_key.as_deref(), Some("U"));
}

/// 0.7.0: the vocal extras are in the Sporen window (not in ☰: it fits 720 px only as it is). "Zang splitsen in
/// lead en backing…" asks first (with the time); once the parts are there the button makes way for the check box
/// "Lead en backing tonen" (on after the split).
#[test]
fn splitting_the_vocals_from_the_tracks_window() {
    use super::controller::{PARTS_SHOWN, SPLIT_TIME};
    let (mut t, _d) = song(true, false);
    frames_until_analysed(&mut t);
    let split = super::controller::Redo::Split.row();
    t.press(super::menu::MENU);
    assert!(t.h.query_by_label(split).is_none(), "not in the menu");
    t.press("Sporen…");
    assert!(t.h.query_by_label(PARTS_SHOWN).is_none(), "no parts yet");
    // Fix 0.7 F2.4: only stems from a separation get the extras' buttons.
    fn analysis(t: &mut T) -> &mut mw_core::project::Analysis {
        t.app_mut().ctrl.state.project.analysis.as_mut().unwrap()
    }
    let model = analysis(&mut t).stems_model.take();
    assert!(model.is_some());
    t.frames(2);
    assert!(t.h.query_by_label(split).is_none());
    // The heading stays for "Stuk verplaatsen" (0.7 laptop test), which needs no separation.
    t.h.get_by_label(super::menu::MOVE_TITLE);
    analysis(&mut t).stems_model = model;
    t.frames(2);
    t.h.get_by_label(super::menu::FOR_THE_BAND);
    t.press(split);
    t.h.get_by_label_contains(&format!("gesplitst in lead en backing. Dat duurt {SPLIT_TIME}"));
    t.press(super::menu::SPLIT_START);
    assert!(t.app().ctrl.analysis_busy());
    frames_until(&mut t, "the parts", |t| {
        let c = &t.app().ctrl;
        c.parts_track().is_some() && !c.loading() && !c.analysis_busy()
    });
    t.frames(2);
    let vocals = mw_core::mixer::TrackId::new("vocals");
    assert!(t.app().ctrl.parts_shown(&vocals));
    assert!(t.h.query_by_label(split).is_none());
    assert_eq!(
        t.h.get_by_label(PARTS_SHOWN).accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    t.press(PARTS_SHOWN);
    assert!(!t.app().ctrl.parts_shown(&vocals));
}

/// 0.7.0 amendment: "Reverb uit toevoegen…" (Sporen window) asks first (with the time); then the vocals strip has
/// its "reverb uit" button (off) and the button makes way for the check box "Reverb uit aanbieden" (on); off: the
/// strip's button goes and "reverb uit" is off.
#[test]
fn adding_reverb_uit_from_the_tracks_window() {
    use super::controller::{DEREVERB_TIME, DRY_OFFERED};
    let (mut t, _d) = song(true, false);
    frames_until_analysed(&mut t);
    let row = super::controller::Redo::Dereverb.row();
    assert!(
        t.h.query_by_label("Reverb uit op Zang").is_none(),
        "no button yet"
    );
    t.press(super::menu::MENU);
    t.press("Sporen…");
    assert!(t.h.query_by_label(DRY_OFFERED).is_none());
    t.press(row);
    t.h.get_by_label_contains(&format!("ook zonder galm berekend. Dat duurt {DEREVERB_TIME}"));
    t.press(super::menu::DEREVERB_START);
    assert!(t.app().ctrl.analysis_busy());
    frames_until(&mut t, "the dry vocals", |t| {
        let c = &t.app().ctrl;
        c.loaded_tracks.iter().any(|id| id.as_str() == "vocals~dry") && !c.loading() && !c.analysis_busy()
    });
    t.frames(2);
    assert_eq!(
        t.h.get_by_label("Reverb uit op Zang").accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::False)
    );
    assert!(t.h.query_by_label(row).is_none());
    t.press("Reverb uit op Zang");
    let vocals = |t: &T| {
        let p = &t.app().ctrl.state.project;
        p.tracks
            .iter()
            .find(|t| t.id.as_str() == "vocals")
            .unwrap()
            .clone()
    };
    assert!(vocals(&t).dry);
    assert_eq!(
        t.h.get_by_label(DRY_OFFERED).accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    t.press(DRY_OFFERED);
    t.frames(2);
    assert!(!vocals(&t).dry_offered && !vocals(&t).dry);
    assert!(t.h.query_by_label("Reverb uit op Zang").is_none());
    assert!(t.app().ctrl.save_pending(), "saved with the song");
}

#[test]
fn the_separation_model_is_a_setting() {
    let (mut t, _d) = song(true, false);
    t.app_mut().settings_open = true;
    t.frames(2);
    t.h.get_by_label_contains("Geïnstalleerd in");
    t.h.get_by_role_and_label(egui::Role::ComboBox, "Sporen scheiden")
        .click();
    t.frames(2);
    t.press(SeparationModel::Fast.label());
    assert_eq!(t.app().ctrl.settings.separation_model, SeparationModel::Fast);
    frames_until(&mut t, "idle", |t| !t.app().ctrl.analysis_busy());
}

#[test]
fn the_analysis_status_fits_the_top_bar_and_the_transport_stays_put() {
    for w in [super::MIN_WIDTH, 960.0, 1100.0, 1280.0, 1920.0] {
        let (mut t, _d) = song_at(w, true, true);
        frames_until(&mut t, "status", |t| {
            t.h.query_by_label_contains("Analyse: tellen…").is_some()
        });
        let play = t.h.get_by_label("Afspelen").rect();
        let field = t.h.get_by_label("Opdracht").rect();
        let time = t.h.get_by_label_contains(" / 0:30.0").rect();
        assert!(
            field.right() < time.left() && time.right() <= w,
            "{field:?} {time:?} at {w}"
        );
        t.app_mut().ctrl.cancel_analysis();
        frames_until(&mut t, "stopped", |t| !t.app().ctrl.analysis_busy());
        t.frames(2);
        if w >= 1060.0 {
            assert_eq!(
                t.h.get_by_label("Afspelen").rect(),
                play,
                "the transport moved at {w}"
            );
        }
    }
}

/// Asks the window to close (the window manager's close button).
fn request_close(t: &mut T) {
    (t.h.input_mut().viewports)
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    t.frames(1);
}

fn close_cancelled(t: &T) -> bool {
    t.h.output().viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose)
}

#[test]
fn closing_while_the_stems_are_separated_asks_first() {
    let d = temp_dir("ui-ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, mut providers) = fake_analysis(d.path(), true, false);
    let sep = d.path().join("sep-endless.sh");
    script(
        &sep,
        "read req\nID=$(printf '%s' \"$req\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\n\
         echo '{\"v\":1,\"id\":\"'\"$ID\"'\",\"progress\":0.3,\"message\":\"segment\"}'\n\
         while read line; do case \"$line\" in *cancel*) exit 0;; esac; done",
    );
    providers.separator.command = vec!["/bin/sh".into(), sep.display().to_string()];
    let root = d.path().join("cache");
    let mut t = setup_with(1600.0, 1000.0, |app| {
        open_with_analysis(&mut app.ctrl, &wav, &root, dd, providers)
    });
    // Without a separation running, closing is not held up.
    request_close(&mut t);
    assert!(!close_cancelled(&t) && !t.app().close_asked);
    frames_until(&mut t, "separating", |t| {
        t.app().ctrl.separating().is_some_and(|f| f > 0.2)
    });
    request_close(&mut t);
    assert!(close_cancelled(&t));
    t.frames(2);
    let restarts = super::controller::CLOSE_RESTARTS;
    t.h.get_by_label(&format!("Sporen scheiden is bezig (30 %). {restarts}"));
    t.press("Annuleren");
    assert!(!t.app().close_asked);
    assert!(t.app().ctrl.separating().is_some(), "still separating");
    request_close(&mut t);
    t.frames(2);
    t.press("Afsluiten");
    // Confirmed: the next close request goes through.
    request_close(&mut t);
    assert!(!close_cancelled(&t));
    t.app_mut().ctrl.cancel_analysis();
    frames_until(&mut t, "stopped", |t| !t.app().ctrl.analysis_busy());
}

#[test]
fn stems_wait_in_a_banner_while_playing() {
    let (mut t, _d) = song(true, false);
    t.app_mut().ctrl.play_pause();
    frames_until(&mut t, "the banner", |t| t.app().ctrl.stems_waiting());
    t.frames(2);
    t.h.get_by_label(&format!("{STEMS_READY} —"));
    t.press("Nu laden");
    frames_until(&mut t, "loaded", |t| {
        !t.app().ctrl.loading()
            && t.app()
                .ctrl
                .loaded_tracks
                .iter()
                .any(|id| id.as_str() == "vocals")
    });
    t.frames(2);
    assert!(t.h.query_by_label("Nu laden").is_none());
    frames_until(&mut t, "idle", |t| !t.app().ctrl.analysis_busy());
}

#[test]
fn a_declined_analysis_grid_comes_back_from_the_rooster_window() {
    let (mut t, _d) = song(true, false);
    frames_until_analysed(&mut t);
    let analysis = t.app().ctrl.state.grid().cloned();
    // An offer in the banner, declined.
    t.app_mut().ctrl.pending_grid = analysis.clone();
    t.frames(2);
    t.h.get_by_label("Verfijnd rooster klaar — toepassen?");
    t.press("Nee, mijn rooster houden");
    assert!(t.app().ctrl.pending_grid.is_none());
    // Without a grid now; the edit bar brings the analysis grid back (asks first; undoable).
    assert!(
        t.app_mut()
            .ctrl
            .execute_or_toast(mw_core::GridCmd::ReplaceGrid { grid: None })
    );
    t.key(egui::Key::G, egui::Modifiers::NONE);
    t.press(super::grid_edit::BACK);
    t.h.get_by_label_contains("Je rooster vervangen door dat van de analyse?");
    t.press("Vervangen");
    assert_eq!(t.app().ctrl.state.grid().cloned(), analysis);
    t.app_mut().ctrl.undo();
    assert!(t.app().ctrl.state.grid().is_none());
}

/// 0.4.2 A: an analysis without the beat tracker's confidence (an older worker) gets one hint in the edit bar; a
/// click asks to determine the grid again, and the new analysis brings the curve (drawn under the ticks).
#[test]
fn an_analysis_without_the_curve_says_how_to_get_it() {
    use super::grid_edit::CURVE_HINT;
    let (mut t, d) = song(true, false);
    frames_until_analysed(&mut t);
    assert!(
        t.h.query_by_label(CURVE_HINT).is_none(),
        "not without the edit bar"
    );
    t.app_mut().ctrl.state.view.grid_edit_open = true;
    t.frames(3);
    assert!(t.app().grid_edit.curve.is_none());
    t.h.get_by_label(CURVE_HINT).click();
    t.frames(2);
    t.h.get_by_label_contains("ook als je het bewerkt hebt");
    // The new worker sends the curve.
    script(
        &d.path().join("beats.sh"),
        r#"read req
ID=$(printf '%s' "$req" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
echo '{"v":1,"id":"'"$ID"'","result":{"beats":[0.5,1.0,1.5,2.0,2.5,3.0,3.5,4.0,4.5,5.0,5.5,6.0],"downbeats":[0.5,2.5,4.5],"beat_curve":{"fps":50,"beat":[0,40,255,30]}}}'"#,
    );
    t.press(super::menu::REDO_GRID_START);
    frames_until(&mut t, "the curve", |t| t.app().grid_edit.curve.is_some());
    assert_eq!(t.app().grid_edit.curve.as_ref().unwrap().beat, [0, 40, 255, 30]);
    t.frames(2);
    assert!(t.h.query_by_label(CURVE_HINT).is_none(), "the hint went");
    t.app_mut().ctrl.state.view.grid_edit_open = false;
    t.frames(2);
    assert!(t.app().grid_edit.curve.is_none(), "drawn only in the edit mode");
}

/// The hint never offers to replace the user's own grid edits, nor the grid of a song from a package (the
/// sender's): only the analysis grid as it came, of one's own song.
#[test]
fn the_curve_hint_only_for_an_unedited_analysis_grid_of_ones_own() {
    use super::grid_edit::CURVE_HINT;
    let (mut t, _d) = song(true, false);
    frames_until_analysed(&mut t);
    t.app_mut().ctrl.state.view.grid_edit_open = true;
    t.frames(3);
    t.h.get_by_label(CURVE_HINT);
    // Edited: no hint (undo brings the analysis grid, and the hint, back).
    let mut edited = t.app().ctrl.state.grid().cloned().unwrap();
    edited.source = mw_core::GridSource::Edited;
    assert!(
        t.app_mut()
            .ctrl
            .execute_or_toast(mw_core::GridCmd::ReplaceGrid { grid: Some(edited) })
    );
    t.frames(3);
    assert!(
        t.h.query_by_label(CURVE_HINT).is_none(),
        "not over an edited grid"
    );
    t.app_mut().ctrl.undo();
    t.frames(3);
    t.h.get_by_label(CURVE_HINT);
    // From a package: no hint.
    t.app_mut().ctrl.state.project.analysis.as_mut().unwrap().folder = Some("analyse".into());
    t.frames(3);
    assert!(!t.app().ctrl.curve_hint_applies());
    assert!(
        t.h.query_by_label(CURVE_HINT).is_none(),
        "not in a song from a package"
    );
}

/// The hint steps aside while new stems load ("Het nummer laadt nog": determining the grid again cannot start then)
/// and comes back after: what made the two hint tests above flaky when they did not wait for the stems.
#[test]
fn the_curve_hint_waits_while_the_stems_load() {
    use super::grid_edit::CURVE_HINT;
    let (mut t, _d) = song(true, false);
    // Playing: the stems wait in the banner, the grid is in.
    t.app_mut().ctrl.play_pause();
    frames_until(&mut t, "the grid, the stems waiting", |t| {
        let c = &t.app().ctrl;
        c.state.grid().is_some() && c.stems_waiting() && !c.analysis_busy() && !c.loading()
    });
    t.app_mut().ctrl.state.view.grid_edit_open = true;
    t.frames(3);
    t.h.get_by_label(CURVE_HINT);
    // Loading them (the banner's "Nu laden"): no hint until they are in.
    t.app_mut().ctrl.load_waiting_stems();
    let c = &mut t.app_mut().ctrl;
    assert_eq!(
        c.redo_disabled(super::controller::Redo::Grid),
        Some("Het nummer laadt nog")
    );
    assert!(!c.curve_hint_applies());
    assert!(c.derive_cache().is_some_and(|d| d.curve_missing), "still missing");
    frames_until(&mut t, "loaded", |t| {
        let c = &t.app().ctrl;
        !c.loading() && c.loaded_tracks.iter().any(|id| id.as_str() == "vocals")
    });
    t.frames(2);
    t.h.get_by_label(CURVE_HINT);
    t.app_mut().ctrl.play_pause();
}
