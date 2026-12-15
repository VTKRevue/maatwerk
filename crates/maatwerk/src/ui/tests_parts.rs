//! 0.7.0 in the window: "reverb uit" and the lead/backing sub-strips of the vocals strip, the mix they make, the
//! fit of a 6-stem console, and the K2 choice of a part.

use egui_kittest::kittest::{NodeT, Queryable};
use mw_core::Action;
use mw_core::command::MixerCmd;
use mw_core::mixer::{Part, TrackId};

use super::test_support::{T, demo, setup_with};

/// The 6-stem demo song (stem gain 0,724, every vocals variant loaded, the split shown) in a `w`×`h` window.
fn six(w: f32, h: f32) -> T {
    let mut t = setup_with(w, h, |app| {
        let title = Some(super::demo::DEMO_TITLE.to_owned());
        app.ctrl.install(super::demo::six_stem_session(), false, title);
    });
    t.frames(2);
    t
}

/// `(gain, rendered)` the engine got for `id`.
fn sent(t: &T, id: &str) -> (Option<f64>, bool) {
    let mix = t.probe.mix().expect("a mix was sent");
    let m = mix.tracks.iter().find(|m| m.id.as_str() == id);
    let m = m.unwrap_or_else(|| panic!("{id} not in the mix"));
    (m.gain_db, m.visible)
}

fn close(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 1e-6)
}

/// −20·log10(0,724), the demo's stem gain undone.
fn offset() -> f64 {
    -20.0 * 0.724f64.log10()
}

fn vocals() -> TrackId {
    TrackId::new("vocals")
}

#[test]
fn the_mix_undoes_the_stem_gain_and_plays_the_parts() {
    let mut t = six(1600.0, 1000.0);
    // Shown and both parts loaded: the parts play, the base and ~dry are silent and not rendered; the dry parts
    // (one click away: "reverb uit") are silent but rendered (0.7 laptop test: switching is a crossfade).
    let (g, r) = sent(&t, "vocals");
    assert!(g.is_none() && !r);
    for id in ["vocals~lead", "vocals~backing"] {
        let (g, r) = sent(&t, id);
        assert!(close(g, offset()) && r, "{id}: {g:?}");
    }
    assert_eq!(sent(&t, "vocals~dry"), (None, false));
    for id in ["vocals~lead_dry", "vocals~backing_dry"] {
        assert_eq!(sent(&t, id), (None, true), "{id}");
    }
    let mix = t.probe.mix().expect("a mix was sent");
    let standby = |id: &str| (mix.tracks.iter()).any(|m| m.id.as_str() == id && m.standby);
    assert!(standby("vocals~lead_dry") && !standby("vocals~lead") && !standby("vocals"));
    // Every stem gets the offset, the hidden original none (it is silent anyway).
    assert!(close(sent(&t, "guitar").0, offset()));
    assert_eq!(sent(&t, "orig").0, None);
    // Reverb uit: the dry parts.
    t.app_mut().ctrl.mixer(MixerCmd::SetDry {
        track: vocals(),
        on: true,
    });
    t.frames(2);
    assert!(close(sent(&t, "vocals~lead_dry").0, offset()));
    assert_eq!(sent(&t, "vocals~lead"), (None, true));
    // A part's volume and mute.
    let c = &mut t.app_mut().ctrl;
    c.mixer(MixerCmd::SetPartGain {
        track: vocals(),
        part: Part::Backing,
        db: -6.0,
    });
    c.mixer(MixerCmd::SetPartMute {
        track: vocals(),
        part: Part::Lead,
        on: true,
    });
    t.frames(2);
    assert!(close(sent(&t, "vocals~backing_dry").0, offset() - 6.0));
    assert_eq!(
        sent(&t, "vocals~lead_dry"),
        (None, true),
        "a muted part stays rendered"
    );
    // Not shown by the maker: "reverb uit" plays ~dry instead of the base.
    t.app_mut().ctrl.mixer(MixerCmd::SetPartsShown {
        track: vocals(),
        on: false,
    });
    t.frames(2);
    assert!(close(sent(&t, "vocals~dry").0, offset()));
    assert_eq!(sent(&t, "vocals~backing_dry"), (None, false));
    assert_eq!(sent(&t, "vocals"), (None, true), "the base is one click away");
    t.app_mut().ctrl.mixer(MixerCmd::SetDry {
        track: vocals(),
        on: false,
    });
    t.frames(2);
    assert!(close(sent(&t, "vocals").0, offset()));
}

#[test]
fn a_soloed_part_solos_the_vocals_and_slots_stay_strips() {
    let mut t = six(1600.0, 1000.0);
    t.app_mut().ctrl.mixer(MixerCmd::SetPartSolo {
        track: vocals(),
        part: Part::Backing,
        on: true,
    });
    t.frames(2);
    assert!(sent(&t, "vocals~backing").0.is_some());
    assert_eq!(sent(&t, "vocals~lead").0, None, "the other part is out");
    assert_eq!(sent(&t, "drums").0, None, "a soloed part solos its strip");
    // Alt+1 is still the whole vocals, Alt+2 the drums: the parts have no slot.
    t.app_mut().ctrl.run_action(Action::MuteSlot(1));
    t.frames(2);
    assert!(t.track("vocals").mute);
    assert_eq!(
        sent(&t, "vocals~backing").0,
        None,
        "muting the strip silences its parts"
    );
    t.app_mut().ctrl.run_action(Action::SoloSlot(2));
    t.frames(2);
    assert!(t.track("drums").solo);
    // Alt+0 clears the parts' solos too.
    t.app_mut().ctrl.run_action(Action::MixClear);
    t.frames(2);
    let p = t.track("vocals").parts.unwrap();
    assert!(!p.backing.solo && !t.track("vocals").mute);
}

#[test]
fn the_vocals_strip_gets_reverb_uit_and_folds_out_its_parts() {
    let mut t = six(1920.0, 1080.0);
    let zang = t.h.get_by_label("Volume Zang").rect();
    let fold = super::console::fold_label(&t.track("vocals"));
    // Folded: no parts yet.
    assert!(t.h.query_by_label("Volume Lead").is_none());
    t.press("Reverb uit op Zang");
    assert!(t.track("vocals").dry);
    t.press(&fold);
    assert!(t.track("vocals").parts.unwrap().open);
    // Two narrow faders after the strip's own, inside its frame (the next strip moves right), in line with the
    // strips' faders.
    let lead = t.h.get_by_label("Volume Lead").rect();
    let backing = t.h.get_by_label("Volume Backing").rect();
    let drums = t.h.get_by_label("Volume Drums").rect();
    assert_eq!(
        t.h.get_by_label("Volume Zang").rect(),
        zang,
        "the strip does not move"
    );
    for r in [lead, backing, drums] {
        assert!((r.top() - zang.top()).abs() < 0.5 && (r.height() - zang.height()).abs() < 0.5);
    }
    assert!(zang.right() < lead.left() && lead.right() < backing.left() && backing.right() < drums.left());
    assert!(lead.width() < zang.width());
    // The handle stays on the frame's right edge, now after the parts.
    let handle = t.h.get_by_label(&fold).rect();
    assert!(
        backing.right() < handle.left() && handle.right() < drums.left() - 8.0,
        "{handle:?}"
    );
    // Their names a bit lower than the strip names, in line with the channel mode ("reverb uit" sits there).
    let reverb = t.h.get_by_label("Reverb uit op Zang").rect();
    for name in ["Lead", "Backing"] {
        let r = t.h.get_by_label(name).rect();
        assert!(
            (r.center().y - reverb.center().y).abs() < 1.5,
            "{name}: {r:?} {reverb:?}"
        );
    }
    // Their M and S in line with the strips'.
    let m = t.h.get_by_label("Lead dempen").rect();
    let m_zang = t.h.get_by_label_contains("Zang dempen").rect();
    assert!((m.center().y - m_zang.center().y).abs() < 0.5, "{m:?} {m_zang:?}");
    t.press("Lead dempen");
    t.press("Backing solo");
    let p = t.track("vocals").parts.unwrap();
    assert!(p.lead.mute && p.backing.solo);
    // Fold in: the parts go, their mix stays.
    t.press(&fold);
    assert!(t.h.query_by_label("Volume Lead").is_none());
    assert!(t.track("vocals").parts.unwrap().backing.solo);
    assert_eq!(super::console::DRY_TIP, "Reverb uit: zang zonder galm");
}

/// Laptop test 0.7 (14 Dec.): "reverb uit" is a small toggle like the EQ toggle, beside the channel mode, under the
/// EQ toggle; no row of its own, so no strip changes height or layout because of it.
#[test]
fn reverb_uit_is_a_small_toggle_under_the_eq_toggle() {
    let mut t = six(1920.0, 1080.0);
    let reverb = t.h.get_by_label("Reverb uit op Zang").rect();
    let eq = t.h.get_by_label("EQ van Zang aan").rect();
    assert!((reverb.width() - eq.width()).abs() < 0.5, "{reverb:?} {eq:?}");
    assert!((reverb.left() - eq.left()).abs() < 0.5, "{reverb:?} {eq:?}");
    let m = t.h.get_by_label_contains("Zang dempen").rect();
    assert!(eq.bottom() < reverb.top() && reverb.bottom() < m.top());
    // The M/S and the faders of every strip in line, as in a song without "reverb uit".
    let plain = demo(1920.0, 1080.0);
    for name in ["Zang", "Drums"] {
        let a = t.h.get_by_label(&format!("Volume {name}")).rect();
        let b = plain.h.get_by_label(&format!("Volume {name}")).rect();
        assert!(
            (a.top() - b.top()).abs() < 0.5 && (a.height() - b.height()).abs() < 0.5,
            "{a:?} {b:?}"
        );
    }
    let m_drums = t.h.get_by_label_contains("Drums dempen").rect();
    assert!((m.top() - m_drums.top()).abs() < 0.5);
    // Lit when on (its accessible state), and off again.
    t.press("Reverb uit op Zang");
    assert!(t.track("vocals").dry);
    assert_eq!(
        t.h.get_by_label("Reverb uit op Zang").accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    t.press("Reverb uit op Zang");
    assert!(!t.track("vocals").dry);
    // In every channel mode: the narrower dropdown still fits its label.
    for mode in mw_core::mixer::ChannelMode::ALL {
        t.app_mut().ctrl.mixer(MixerCmd::SetChannelMode {
            track: vocals(),
            mode,
        });
        t.frames(2);
        let r = t.h.get_by_label("Reverb uit op Zang").rect();
        assert!((r.left() - eq.left()).abs() < 0.5, "{mode:?}: {r:?} {eq:?}");
    }
}

#[test]
fn six_stems_with_the_parts_open_fit_a_full_hd_window_and_the_smallest() {
    // 1920×1080: every strip without scrolling, with room left for a MIDI strip.
    let mut t = six(1920.0, 1080.0);
    t.app_mut().ctrl.mixer(MixerCmd::SetPartsOpen {
        track: vocals(),
        open: true,
    });
    t.frames(3);
    // The click and master strips follow the track strips while they fit (they are pinned at the right only
    // when the strips scroll): a MIDI strip (126 px) still fits before the window's edge.
    let rest = t.h.get_by_label("Volume Rest").rect();
    let klik = t.h.get_by_label("Volume klik").rect();
    let master = t.h.get_by_label("Volume master").rect();
    assert!(rest.right() < klik.left() && klik.right() < master.left());
    assert!(master.right() + 126.0 < 1920.0 - 60.0, "{master:?}");
    assert!(master.bottom() <= 1080.0);
    // The smallest window: the console keeps its minimum, the faders in line and inside the window (the strips
    // scroll sideways as before). Laptop test 0.7: "reverb uit" and the handle take no row, so the console and its
    // faders are exactly a 4-stem song's.
    let mut t = six(900.0, 600.0);
    t.app_mut().ctrl.mixer(MixerCmd::SetPartsOpen {
        track: vocals(),
        open: true,
    });
    t.frames(3);
    let zang = t.h.get_by_label("Volume Zang").rect();
    let lead = t.h.get_by_label("Volume Lead").rect();
    let master = t.h.get_by_label("Volume master").rect();
    let plain = demo(900.0, 600.0);
    let plain_zang = plain.h.get_by_label("Volume Zang").rect();
    let plain_master = plain.h.get_by_label("Volume master").rect();
    assert!(zang.height() >= 69.0, "{zang:?}");
    assert_eq!(plain_zang, zang);
    assert_eq!(
        (plain_master.top(), plain_master.bottom()),
        (master.top(), master.bottom()),
        "the same console"
    );
    assert!((lead.top() - zang.top()).abs() < 0.5 && (master.top() - zang.top()).abs() < 0.5);
    assert!(master.bottom() <= 600.0, "{master:?}");
    // The compact strip (the EQ button beside the name): "reverb uit" still beside the channel mode.
    let reverb = t.h.get_by_label("Reverb uit op Zang").rect();
    let m = t.h.get_by_label_contains("Zang dempen").rect();
    assert!(
        reverb.bottom() < m.top() && reverb.left() > zang.left(),
        "{reverb:?}"
    );
    let handle =
        t.h.get_by_label(&super::console::fold_label(&t.track("vocals")))
            .rect();
    assert!((handle.top() - zang.top()).abs() < 0.5 && (handle.height() - zang.height()).abs() < 0.5);
}

/// Fix 0.7 F2.3 and F2.5: a soloed part is a solo of its strip everywhere (K2's automatic choice); both parts
/// muted, the strip is silent and dimmed. The mini window's side: the test below.
#[test]
fn the_parts_count_for_their_strip_in_k2_and_the_console() {
    let mut t = six(1600.0, 1000.0);
    // The EQ panel on the drums: K2's automatic choice would take it, but a soloed part solos the vocals (and K2
    // takes that part, laptop test 0.7).
    t.app_mut().ctrl.state.view.eq_target = Some(mw_core::mixer::EqTarget::Track(TrackId::new("drums")));
    solo_backing(&mut t);
    let got = super::selection_spectrum::track_for(t.app(), None);
    assert_eq!(got.as_ref().map(TrackId::as_str), Some("vocals~backing"));
    // Both parts muted: nothing of the vocals plays.
    mute_both_parts(&mut t);
    assert!(!t.track("vocals").mute);
    assert!(!t.app().ctrl.tracks_heard()[1], "the console dims the strip");
    assert_eq!(sent(&t, "vocals~lead").0, None);
    // One part back: heard again.
    unmute_lead(&mut t);
    assert!(t.app().ctrl.tracks_heard()[1]);
}

/// The same in the mini window: a soloed part solos "Zang"; both parts muted, it says the strip is silent. Unix
/// only: the mini window (`ui::remote`) is (the Windows CI of 0.7.0 failed to compile it).
#[cfg(unix)]
#[test]
fn the_parts_count_for_their_strip_in_the_mini_window() {
    let mut t = six(1600.0, 1000.0);
    let zang = |t: &T| t.app().ctrl.mini_status().tracks[0].clone();
    assert_eq!(zang(&t).name, "Zang");
    assert!(zang(&t).audible && !zang(&t).solo);
    solo_backing(&mut t);
    assert!(zang(&t).solo && zang(&t).audible);
    mute_both_parts(&mut t);
    assert!(!zang(&t).audible, "the mini window: silent");
    unmute_lead(&mut t);
    assert!(zang(&t).audible);
}

fn solo_backing(t: &mut T) {
    t.app_mut().ctrl.mixer(MixerCmd::SetPartSolo {
        track: vocals(),
        part: Part::Backing,
        on: true,
    });
    t.frames(2);
}

/// Clears the mix, then mutes both vocals parts.
fn mute_both_parts(t: &mut T) {
    let c = &mut t.app_mut().ctrl;
    c.run_action(Action::MixClear);
    for part in Part::ALL {
        c.mixer(MixerCmd::SetPartMute {
            track: vocals(),
            part,
            on: true,
        });
    }
    t.frames(2);
}

fn unmute_lead(t: &mut T) {
    t.app_mut().ctrl.mixer(MixerCmd::SetPartMute {
        track: vocals(),
        part: Part::Lead,
        on: false,
    });
    t.frames(2);
}

/// Fix 0.7 F2.4: the maker's check boxes sit last in the Sporen window, under "Voor de band (gaat mee in het
/// pakket)"; a band member's copy of a package song and a stem folder (S3) have none of it.
#[test]
fn the_sporen_window_has_the_makers_part_last() {
    use super::controller::{DRY_OFFERED, PARTS_SHOWN};
    use super::menu::FOR_THE_BAND;
    let mut t = six(1600.0, 1000.0);
    t.app_mut().tools.tracks = true;
    t.frames(2);
    let heading = t.h.get_by_label(FOR_THE_BAND).rect();
    let ab = t.h.get_by_label_contains("Origineel ↔ sporen").rect();
    let clear = t.h.get_by_label_contains("Alles terug aan").rect();
    let dry = t.h.get_by_label(DRY_OFFERED).rect();
    let parts = t.h.get_by_label(PARTS_SHOWN).rect();
    assert!(ab.bottom() < heading.top() && clear.bottom() < heading.top());
    assert!(heading.bottom() <= dry.top() && dry.bottom() <= parts.top());
    // A band member's copy of a package song (its own analysis folder): not theirs to choose.
    let analysis = t.app().ctrl.state.project.analysis.clone();
    t.app_mut().ctrl.state.project.analysis.as_mut().unwrap().folder = Some("analyse".into());
    t.frames(2);
    assert!(t.app().ctrl.notes_locked());
    assert!(t.h.query_by_label(FOR_THE_BAND).is_none() && t.h.query_by_label(DRY_OFFERED).is_none());
    // A stem folder (S3): its stems are not a separation.
    let p = &mut t.app_mut().ctrl.state.project;
    p.analysis = analysis;
    p.audio = mw_core::project::AudioSource::StemsFolder {
        duration_s: p.audio.duration_s(),
        tracks: Vec::new(),
        extra: Default::default(),
    };
    t.frames(2);
    assert!(t.h.query_by_label(FOR_THE_BAND).is_none() && t.h.query_by_label(PARTS_SHOWN).is_none());
}

/// Laptop test 0.7 (14 Dec.): the parts fold out with a thin handle on the vocals strip's right edge, over the
/// fader's height; folded, the strip is as wide as the others.
#[test]
fn the_fold_handle_sits_on_the_vocals_strips_edge() {
    let mut t = six(1920.0, 1080.0);
    let fold = super::console::fold_label(&t.track("vocals"));
    let b = t.h.get_by_label(&fold).rect();
    let zang = t.h.get_by_label("Volume Zang").rect();
    assert!(b.width() <= 12.0, "thin: {b:?}");
    assert!((b.top() - zang.top()).abs() < 0.5 && (b.height() - zang.height()).abs() < 0.5);
    let x = |l: &str| t.h.get_by_label(l).rect().left();
    let (drums, bas) = (x("Volume Drums"), x("Volume Bas"));
    assert!(
        zang.right() < b.left() && b.right() < drums - 8.0,
        "{b:?} {drums}"
    );
    assert!(
        ((drums - zang.left()) - (bas - drums)).abs() < 0.5,
        "{zang:?} {drums} {bas}"
    );
    assert_eq!(super::console::FOLD_TIP, "Lead en backing");
    t.press(&fold);
    assert!(t.track("vocals").parts.unwrap().open);
    // Without the parts shown: no handle.
    t.app_mut().ctrl.mixer(MixerCmd::SetPartsShown {
        track: vocals(),
        on: false,
    });
    t.frames(2);
    assert!(t.h.query_by_label(&fold).is_none());
}

#[test]
fn a_song_without_variants_has_no_reverb_toggle_or_handle() {
    // The 4-stem demo: no toggle, no handle, the faders as long as before.
    let t = demo(1600.0, 1000.0);
    assert!(t.h.query_by_label("Reverb uit op Zang").is_none());
    assert!(
        t.h.query_by_label(&super::console::fold_label(&t.track("vocals")))
            .is_none()
    );
    let six = six(1600.0, 1000.0);
    let (a, b) = (
        t.h.get_by_label("Volume Zang").rect(),
        six.h.get_by_label("Volume Zang").rect(),
    );
    assert!((a.height() - b.height()).abs() < 0.5, "{a:?} {b:?}");
}

/// Laptop test 0.7 (14 Dec.): "in piano mode (P), als zang gemute staat selecteert 'auto' nog steeds zang". Auto
/// takes a soloed strip (or part), else the EQ panel's track if it is heard, else the first stem that is heard.
#[test]
fn k2_auto_skips_what_is_not_heard() {
    let mut t = demo(1600.0, 1000.0);
    let auto = |t: &T| super::selection_spectrum::track_for(t.app(), None).map(|id| id.as_str().to_owned());
    assert_eq!(auto(&t).as_deref(), Some("vocals"));
    t.app_mut().ctrl.mixer(MixerCmd::ToggleMute { track: vocals() });
    t.frames(2);
    assert_eq!(auto(&t).as_deref(), Some("drums"), "the vocals are muted");
    // The EQ panel on the bass: taken while heard, not when another strip is soloed.
    let bass = TrackId::new("bass");
    t.app_mut().ctrl.state.view.eq_target = Some(mw_core::mixer::EqTarget::Track(bass.clone()));
    assert_eq!(auto(&t).as_deref(), Some("bass"));
    t.app_mut().ctrl.mixer(MixerCmd::ToggleSolo {
        track: TrackId::new("drums"),
    });
    t.frames(2);
    assert_eq!(auto(&t).as_deref(), Some("drums"), "the soloed strip");
    t.app_mut().ctrl.mixer(MixerCmd::ToggleSolo {
        track: TrackId::new("drums"),
    });
    t.app_mut().ctrl.mixer(MixerCmd::ToggleMute { track: bass });
    t.frames(2);
    assert_eq!(
        auto(&t).as_deref(),
        Some("drums"),
        "the EQ panel's track is muted"
    );
    // Everything muted: still something (the first stem).
    t.app_mut().ctrl.mixer(MixerCmd::ToggleMute {
        track: TrackId::new("drums"),
    });
    let rest = t
        .app()
        .ctrl
        .state
        .project
        .tracks
        .iter()
        .map(|x| x.id.clone())
        .collect::<Vec<_>>();
    for id in rest
        .into_iter()
        .filter(|id| !["vocals", "bass", "drums"].contains(&id.as_str()))
    {
        t.app_mut().ctrl.mixer(MixerCmd::ToggleMute { track: id });
    }
    t.frames(2);
    assert_eq!(auto(&t).as_deref(), Some("vocals"));
}

#[test]
fn the_spectrum_offers_the_parts_while_they_play() {
    let mut t = six(1600.0, 1000.0);
    t.app_mut().ctrl.state.view.piano_open = true;
    t.frames(3);
    t.press("Zang: lead");
    assert_eq!(
        t.app().piano.spectrum_track.as_ref().map(TrackId::as_str),
        Some("vocals~lead")
    );
    let picked = t.app().piano.spectrum_track.clone();
    let got = super::selection_spectrum::track_for(t.app(), picked.as_ref());
    assert_eq!(got.as_ref().map(TrackId::as_str), Some("vocals~lead"));
    t.h.get_by_label("Zang: backing");
    // Hidden by the maker: no part chips, the pick falls back.
    t.app_mut().ctrl.mixer(MixerCmd::SetPartsShown {
        track: vocals(),
        on: false,
    });
    t.frames(3);
    assert!(t.h.query_by_label("Zang: backing").is_none());
    let got = super::selection_spectrum::track_for(t.app(), picked.as_ref());
    assert_ne!(got.as_ref().map(TrackId::as_str), Some("vocals~lead"));
}
