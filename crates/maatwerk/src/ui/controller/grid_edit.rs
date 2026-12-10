//! "Rooster bewerken" (T4, SPEC 0.4.6; DESIGN §3.2 "Derived grid"): the controller side of the derived grid. The
//! edit bar, the ruler menu and the timeline's beat gestures call these; every change is one `GridCmd` (so undo,
//! re-snap and the score-map cascade are the usual ones). While the bar is open the project state keeps the
//! structure it opened with ([`mw_core::state::GridEditBase`]); closing it settles the score map and says once what
//! moved along ([`Controller::sync_grid_edit`]).

use std::sync::Arc;

use mw_core::command::GridCmd;
use mw_core::grid::{GridDerive, GridError, LINE_TOL_S, RampPlan, Region};
use mw_core::{Grid, RecBar, Snap, SourceTime, TimeSig};

use super::Controller;
use crate::analysis::beat_curve::BeatCurve;

/// A beat added on the ruler snaps to the strongest onset of the mix within this distance.
pub const ONSET_SNAP_S: f64 = 0.06;
/// A dragged beat snaps to an onset only this close to the pointer (on screen), and never farther than
/// [`ONSET_SNAP_S`]: it lands where it is released (R3).
pub const DROP_SNAP_PX: f64 = 4.0;
/// A dragged beat stays this far from its neighbours.
pub const DROP_GAP_S: f64 = 0.03;
/// The ruler's "tellen wijken af" band reaches this far around the disagreement.
pub const DISAGREE_MARGIN_S: f64 = 0.2;
/// Two sets of beats "differ" in a band where a beat moved more than this.
const EDITED_TOL_S: f64 = 1e-3;
/// Said once when the bar closes and sections, markers or loops moved with the grid.
pub const MOVED_ALONG: &str = "Secties, markers en loops schuiven mee met het rooster.";

/// The derivation of one grid with what the bar shows of it, made once per grid (not per frame).
#[derive(Debug, Clone)]
pub struct DeriveCache {
    /// The grid it belongs to.
    grid: Grid,
    /// Its derivation (or the one that gives a plain grid back).
    pub derive: GridDerive,
    /// Local bar-line edits that apply.
    pub active_edits: usize,
    /// Bars of another length than their stuk's.
    pub irregular: Vec<RecBar>,
    /// Where the beat tracker left the analysis' tempo model (`tempo.json`), marked faintly on the ruler; without
    /// the places where the user edited the grid ([`untouched_bands`]).
    pub disagreements: Vec<(f64, f64)>,
    /// The beat tracker's confidence per frame (0.4.2 A), drawn under the detected beats.
    pub curve: Option<Arc<BeatCurve>>,
    /// The song's analysis has a grid but no curve (analysed before 0.4.2): the edit bar says how to get one.
    pub curve_missing: bool,
    /// The beats a drag in the ruler can move (0.4.2 F1, [`GridDerive::handles`]).
    pub handles: Vec<f64>,
}

/// Where a dragged detected beat lands (R3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeatDrop {
    /// Its time.
    pub t: f64,
    /// `true` if it snapped to an onset.
    pub snapped: bool,
}

/// The values of sorted `v` within `lo..=hi`.
fn within(v: &[f64], lo: f64, hi: f64) -> &[f64] {
    &v[v.partition_point(|&x| x < lo)..v.partition_point(|&x| x <= hi)]
}

/// `true` if `a` and `b` (sorted times) differ within `lo..=hi`: another count, or a time moved over
/// [`EDITED_TOL_S`].
fn differs(a: &[f64], b: &[f64], lo: f64, hi: f64) -> bool {
    let (x, y) = (within(a, lo, hi), within(b, lo, hi));
    x.len() != y.len() || x.iter().zip(y).any(|(p, q)| (p - q).abs() > EDITED_TOL_S)
}

/// `true` if a gap between the beats of `a` within `lo..=hi` differs from the gap between the beats of `b` with the
/// same numbers (both the same count): a Ctrl drag elsewhere shifts beats but keeps their gaps (review 0.4.2b).
fn gaps_differ(a: &[f64], b: &[f64], lo: f64, hi: f64) -> bool {
    let (i, j) = (a.partition_point(|&t| t < lo), a.partition_point(|&t| t <= hi));
    (i.max(1)..j.min(a.len())).any(|k| ((a[k] - a[k - 1]) - (b[k] - b[k - 1])).abs() > EDITED_TOL_S)
}

/// The tempo model's disagreement `bands` that the user has not edited yet (R3): only what the user did to the
/// beats there counts. A band counts as edited when, within it and its drawn margin [`DISAGREE_MARGIN_S`], the
/// detected beats of `g`'s derivation differ from the beats of the `analysis` grid the bands belong to (with as
/// many beats as the analysis grid: a gap between two beats changed, beat by beat, so a Ctrl drag elsewhere keeps
/// the band; else a beat moved, added or removed; without a derivation: `g`'s beats from those of the analysis grid
/// in `g`'s tempo, [`super::analysis::in_users_tempo`]), or when a region whose beats the user chose (doorgetrokken, a ramp,
/// tapped) overlaps the band itself. Bar lines, Tel 1, the meter, the factor (×2, ÷2, ÷3) and Tempo ×2 / ÷2 leave
/// every band. Undo brings the grid back, and with it the band. Without the analysis grid every band stays.
pub fn untouched_bands(bands: &[(f64, f64)], analysis: Option<&Grid>, g: &Grid) -> Vec<(f64, f64)> {
    let Some(a) = analysis else {
        return bands.to_vec();
    };
    let (detected, own, reference) = match &g.derive {
        Some(d) => (&d.detected, d.own_beat_spans(), a.beats.clone()),
        None => (
            &g.beats,
            Vec::new(),
            super::analysis::in_users_tempo(Some(g), a.clone()).beats,
        ),
    };
    // With as many beats as the analysis, beat by beat: the gaps (a Ctrl drag before a band keeps it); else the
    // times.
    let edited = |x: f64, y: f64| {
        let (lo, hi) = (x - DISAGREE_MARGIN_S, y + DISAGREE_MARGIN_S);
        let moved = if reference.len() == detected.len() {
            gaps_differ(&reference, detected, lo, hi)
        } else {
            differs(&reference, detected, lo, hi)
        };
        moved || own.iter().any(|&(s, e)| s < y && e > x)
    };
    (bands.iter().copied()).filter(|&(x, y)| !edited(x, y)).collect()
}

/// How a short bar can go ("Korte maat weghalen", UX 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortBarFix {
    /// A neighbour makes a full bar with it: remove this bar line.
    Merge(RecBar),
    /// A loose short bar: two choices, "Bij vorige maat voegen (n tellen)" and "Maten erna opschuiven".
    Choose {
        /// Beats of the previous bar plus this one.
        joined: u8,
        /// Beats every later bar line moves.
        shift: u8,
    },
}

/// A factor change: ÷3 proposes 4 beats in 12/8 (triplet eighths found as beats); leaving ÷3 goes back to 4/4.
pub fn set_factor(r: &mut Region, merge: u8, split: u8) {
    let was3 = r.merge == 3;
    (r.merge, r.split) = (merge, split);
    if merge == 3 {
        (r.beats_per_bar, r.sig) = (4, TimeSig::new(12, 8));
    } else if was3 {
        (r.beats_per_bar, r.sig) = (4, TimeSig::FOUR_FOUR);
    }
}

/// New beats per bar: the meter follows (n/4, or 3n/8 in a compound meter).
pub fn set_beats_per_bar(r: &mut Region, n: u8) {
    r.beats_per_bar = n;
    r.sig = if r.sig.is_compound() && n <= 21 {
        TimeSig::new(3 * n, 8)
    } else {
        TimeSig::new(n, 4)
    };
}

impl Controller {
    /// The grid's derivation (a plain grid: the one that gives it back exactly, [`GridDerive::infer`]) and what the
    /// bar shows of it; cached per grid.
    pub fn derive_cache(&mut self) -> Option<&DeriveCache> {
        let g = self.state.grid()?;
        if self.derive_cache.as_ref().is_none_or(|c| c.grid != *g) {
            let g = g.clone();
            let entry = self.song_entry();
            let fit = entry.as_ref().and_then(crate::analysis::tempo::load);
            let curve = entry.as_ref().and_then(BeatCurve::load).map(Arc::new);
            let curve_missing = curve.is_none() && entry.as_ref().is_some_and(|e| e.manifest.grid.is_some());
            let disagreements = match fit {
                Some(f) if !f.disagreements.is_empty() => {
                    let analysis =
                        (entry.as_ref()).and_then(|e| crate::analysis::grid_of_entry(e).ok().flatten());
                    untouched_bands(&f.disagreements, analysis.as_ref(), &g)
                }
                _ => Vec::new(),
            };
            let derive = g
                .derive
                .as_deref()
                .cloned()
                .unwrap_or_else(|| GridDerive::infer(&g));
            let active_edits = derive.grid_counted().map_or(0, |(_, n)| n);
            let irregular = derive.irregular_bars(&g);
            let handles = derive.handles();
            self.derive_cache = Some(Box::new(DeriveCache {
                grid: g,
                derive,
                active_edits,
                irregular,
                disagreements,
                curve,
                curve_missing,
                handles,
            }));
        }
        self.derive_cache.as_deref()
    }

    /// The grid's derivation (see [`Controller::derive_cache`]).
    pub fn derive_base(&mut self) -> Option<GridDerive> {
        self.derive_cache().map(|c| c.derive.clone())
    }

    /// The detected beats the edit mode shows as faint ticks (the derivation's: a plain grid's own beats, so for
    /// an analysis grid the tempo model's beats, `bars.json`).
    pub fn detected_beats(&mut self) -> Option<Vec<f64>> {
        self.derive_cache().map(|c| c.derive.detected.clone())
    }

    /// Where the beat tracker disagreed with the tempo model (see [`DeriveCache::disagreements`]).
    pub fn tempo_disagreements(&mut self) -> Vec<(f64, f64)> {
        self.derive_cache()
            .map(|c| c.disagreements.clone())
            .unwrap_or_default()
    }

    /// The beats a drag in the ruler can move (see [`DeriveCache::handles`]).
    pub fn grid_handles(&mut self) -> Option<Vec<f64>> {
        self.derive_cache().map(|c| c.handles.clone())
    }

    /// The beat tracker's confidence for the edit mode (see [`DeriveCache::curve`]).
    pub fn beat_curve(&mut self) -> Option<Arc<BeatCurve>> {
        self.derive_cache().and_then(|c| c.curve.clone())
    }

    /// The tempo model of the open song's analysis (`tempo.json`), if it has one.
    pub fn tempo_fit(&self) -> Option<crate::analysis::tempo::TempoFit> {
        crate::analysis::tempo::load(&self.song_entry()?)
    }

    /// The edit bar may suggest determining the grid again to get the beat tracker's confidence (0.4.2 A): only
    /// for the analysis grid as it came (not edited, so nothing of the user's is replaced), not in a song from a
    /// package (its grid is the sender's, [`Controller::notes_locked`]), and only when it can be done
    /// ([`Controller::redo_disabled`]).
    pub fn curve_hint_applies(&self) -> bool {
        self.state
            .grid()
            .is_some_and(|g| matches!(g.source, mw_core::GridSource::Auto { .. }))
            && !self.notes_locked()
            && self.redo_disabled(super::Redo::Grid).is_none()
    }

    /// How far the open song's analysis grid was moved onto the drum attacks (0.4.2), if it was.
    pub fn grid_offset_s(&self) -> Option<f64> {
        Some(crate::analysis::grid_offset_s(&self.song_entry()?)).filter(|&o| o != 0.0)
    }

    /// Changes the derivation with `f` (given the current grid) and installs the result as one undoable step.
    /// Errors become a toast.
    pub fn derive_with(&mut self, f: impl FnOnce(&mut GridDerive, &Grid) -> Result<(), GridError>) -> bool {
        let (Some(mut d), Some(g)) = (self.derive_base(), self.state.grid().cloned()) else {
            self.error(mw_core::CommandError::NoGrid.to_string());
            return false;
        };
        match f(&mut d, &g) {
            Ok(()) => self.execute_or_toast(GridCmd::Derive(Box::new(d))),
            Err(e) => {
                self.error(e.to_string());
                false
            }
        }
    }

    /// The edit bar opened or closed this frame (call once per frame, before the score's follow-up): on close the
    /// coalescing ends, a hand-made score map is remapped once from the grid the bar opened with (part of the last
    /// step), the score follow-up compares with that grid, and one quiet message says what moved along.
    pub fn sync_grid_edit(&mut self) {
        if self.state.view.grid_edit_open {
            self.state.open_grid_edit();
            return;
        }
        let Some(close) = self.state.close_grid_edit() else {
            return;
        };
        self.history.break_coalescing();
        if let Some(map) = close.score_map {
            self.amend_score_map(map);
        }
        self.score_follow_up = self.state.score_map_after_grid_change(close.opened_with.as_ref());
        if close.anchors_moved {
            self.info(MOVED_ALONG);
        }
    }

    /// The region of the derivation at the playhead.
    fn region_at_playhead(&mut self) -> Option<usize> {
        let t = self.playhead().0;
        self.derive_cache().map(|c| c.derive.region_at(t))
    }

    /// `,` / `.` and the edit bar's ◀ ▶: every bar line of the stuk under the playhead `delta` units later (one
    /// detected beat; one beat of a ×2/×3 stuk).
    pub fn nudge_downbeat(&mut self, delta: i64) {
        let t = self.playhead().0;
        self.derive_with(|d, _| d.nudge(d.region_at(t), delta));
    }

    /// "1 tel = …" for the stuk under the playhead. The first factor change without a numbering anchor keeps the
    /// number of the bar under the playhead (P3).
    pub fn set_stuk_factor(&mut self, merge: u8, split: u8) -> bool {
        let Some(r) = self.region_at_playhead() else {
            return false;
        };
        let at = self.bar_at_playhead();
        self.derive_with(|d, g| {
            if d.anchor.is_none()
                && let Some(j) = at
                && let Some(n) = g.bar_map().number(j)
            {
                d.number_bar(g, j, n);
            }
            d.set_stuk(r, |x| set_factor(x, merge, split));
            Ok(())
        })
    }

    /// Beats per bar or meter of the stuk under the playhead.
    pub fn set_stuk_bar(&mut self, beats_per_bar: Option<u8>, sig: Option<TimeSig>) -> bool {
        let Some(r) = self.region_at_playhead() else {
            return false;
        };
        self.derive_with(|d, _| {
            d.set_stuk(r, |x| {
                if let Some(n) = beats_per_bar {
                    set_beats_per_bar(x, n);
                }
                if let Some(s) = sig {
                    x.sig = s;
                }
            });
            Ok(())
        })
    }

    /// The bar under the playhead.
    pub fn bar_at_playhead(&self) -> Option<RecBar> {
        let g = self.state.grid()?;
        let t = self.playhead();
        g.bar_at(t).or_else(|| {
            Some(RecBar(if t < g.start_time() {
                0
            } else {
                g.bar_count() as u32 - 1
            }))
        })
    }

    /// What "Korte maat weghalen" can do for bar `j`: `None` for a full or long bar, the pickup and the last bar.
    pub fn short_bar_fix(&mut self, j: RecBar) -> Option<ShortBarFix> {
        let k = j.index();
        let c = self.derive_cache()?;
        let g = &c.grid;
        let n = g.bar_count();
        let bar = g.bars.get(k)?;
        let full = c.derive.regions[c.derive.region_at(g.bar_start(j).0 + 1e-3)].beats_per_bar;
        if bar.exclude_from_count || k + 1 >= n || bar.beat_count >= full {
            return None;
        }
        let cnt = |i: usize| g.bars[i].beat_count;
        if k > 0 && !g.bars[k - 1].exclude_from_count && cnt(k) + cnt(k - 1) == full {
            return Some(ShortBarFix::Merge(j));
        }
        if cnt(k) + cnt(k + 1) == full {
            return Some(ShortBarFix::Merge(RecBar(j.0 + 1)));
        }
        Some(ShortBarFix::Choose {
            joined: cnt(k).saturating_add(if k > 0 { cnt(k - 1) } else { 0 }),
            shift: full - cnt(k),
        })
    }

    /// "Korte maat weghalen" when a neighbour makes a full bar with it (no other line moves).
    pub fn merge_bar_line(&mut self, line: RecBar) -> bool {
        self.execute_or_toast(GridCmd::RemoveBarLine { bar: line })
    }

    /// "Maten erna opschuiven" for the short bar `j`: it becomes a full bar, every bar line after it later.
    pub fn shift_after_short_bar(&mut self, j: RecBar) -> bool {
        self.derive_with(|d, g| d.shift_after(g, j))
    }

    /// "Terug naar de analyse": the analysis grid as it came (no derivation), one undoable step.
    pub fn back_to_analysis(&mut self) {
        match self.song_entry().map(|e| crate::analysis::grid_of_entry(&e)) {
            Some(Ok(Some(g))) => {
                if self.state.grid() == Some(&g) {
                    self.info("Het rooster is al dat van de analyse.");
                } else if self.execute_or_toast(GridCmd::ReplaceGrid { grid: Some(g) }) {
                    self.pending_grid = None;
                    self.info(format!(
                        "Rooster van de analyse terug{}.",
                        self.undo_note("vorige")
                    ));
                }
            }
            Some(Err(e)) => self.error(format!("Het maatrooster uit de analyse is onbruikbaar: {e:#}")),
            _ => self.info("Dit nummer heeft geen analyse."),
        }
    }

    /// `t` moved to the strongest nearby onset of the original (or the first track), if there is one (on K2's
    /// mono analysis copy, `ui::selection_spectrum`).
    pub fn snap_to_onset(&self, t: f64) -> f64 {
        self.selection_spectrum.onset_near(t, ONSET_SNAP_S).unwrap_or(t)
    }

    /// Where the beat at `at` (a handle, [`DeriveCache::handles`]) lands when it is dropped at pointer time `t` with
    /// `px_per_s` on screen (R3): there, or on an onset or a drum hit (0.4.2 B) within [`DROP_SNAP_PX`] (not when
    /// `free`), and at least [`DROP_GAP_S`] from the beats that stay (`rest`, Ctrl: no upper bound; 0.4.2 F2). The
    /// ruler draws the drag with it and drops with it, so the beat lands where it was drawn.
    pub fn beat_drop(&mut self, at: f64, t: f64, px_per_s: f64, free: bool, rest: bool) -> BeatDrop {
        let (lo, hi) = self
            .derive_cache()
            .map_or((f64::NEG_INFINITY, f64::INFINITY), |c| {
                c.derive.drag_range(&c.handles, at, rest, DROP_GAP_S)
            });
        let clamp = |x: f64| if lo < hi { x.clamp(lo, hi) } else { x };
        let t = clamp(t);
        let radius = (DROP_SNAP_PX / px_per_s.max(1e-6)).min(ONSET_SNAP_S);
        // The original's onsets and the drum stem's kick and snare hits (0.4.2 B): the nearest one.
        let near = [
            self.selection_spectrum.onset_near(t, radius),
            self.drum_hits.near(t, radius),
        ]
        .into_iter()
        .flatten()
        .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()));
        match near.filter(|_| !free) {
            Some(s) => BeatDrop {
                t: clamp(s),
                snapped: true,
            },
            None => BeatDrop { t, snapped: false },
        }
    }

    /// The grid as it would be with the beat at `at` dragged to `t` (the drag's preview), if that is a valid grid.
    pub fn grid_with_beat_at(&mut self, at: f64, t: f64, rest: bool) -> Option<Grid> {
        let mut d = self.derive_base()?;
        d.drag(at, t, rest).ok()?;
        d.grid().ok()
    }

    /// Drags the beat at `at` to `t` exactly (the ruler computed `t` with [`Controller::beat_drop`]); `rest` (Ctrl):
    /// every later beat moves along (0.4.2 F2). One undo step.
    pub fn drag_beat(&mut self, at: f64, t: f64, rest: bool) -> bool {
        if !rest {
            return self.derive_with(|d, _| d.drag(at, t, rest));
        }
        // Ctrl: sections, markers and loops after it move along (one step with the grid).
        let Some(mut d) = self.derive_base() else {
            self.error(mw_core::CommandError::NoGrid.to_string());
            return false;
        };
        match d.drag(at, t, true) {
            Ok(()) => self.execute_or_toast(GridCmd::Shift {
                derive: Box::new(d),
                from: SourceTime(at),
                by: t - at,
            }),
            Err(e) => {
                self.error(e.to_string());
                false
            }
        }
    }

    /// Adds a detected beat near `t`: at the onset nearest to it, or midway between its neighbours.
    pub fn add_detected_beat(&mut self, t: f64) -> bool {
        let snapped = self.selection_spectrum.onset_near(t, ONSET_SNAP_S);
        self.derive_with(|d, _| {
            let at = snapped.unwrap_or_else(|| {
                let p = d.detected.partition_point(|&x| x < t);
                match (p.checked_sub(1).map(|i| d.detected[i]), d.detected.get(p)) {
                    (Some(a), Some(&b)) => 0.5 * (a + b),
                    _ => t,
                }
            });
            d.add_beat(at)
        })
    }

    /// Removes detected beat `i`.
    pub fn remove_detected_beat(&mut self, i: usize) -> bool {
        self.derive_with(|d, _| d.remove_beat(i))
    }

    /// "Rooster vanaf hier naar het begin (`back`) / einde doortrekken" from the line at the start of bar `j`: the
    /// bars before (after) it at the tempo of the bars after (before) it, phase-locked to that line.
    pub fn extend_grid(&mut self, j: RecBar, back: bool) -> bool {
        let end = self.song_end().0;
        self.derive_with(|d, g| {
            let t = g.bar_start(j).0;
            if back {
                d.extend_back(g, t)
            } else {
                d.extend_forward(g, t, end)
            }
        })
    }

    /// "Gevonden tellen gebruiken": the doorgetrokken region under the playhead follows the detected beats again.
    pub fn use_detected_beats(&mut self) -> bool {
        let t = self.playhead().0;
        self.derive_with(|d, _| d.use_detected(d.region_at(t)))
    }

    /// The end point of a ramp for the time `t` the user points at (the playhead, a right-click): on the grid the
    /// nearest grid beat, after it the strongest onset nearby (the last chord).
    pub fn ramp_end(&self, t: f64) -> f64 {
        match self.state.grid() {
            Some(g) if t <= g.beats[g.beats.len() - 1] + LINE_TOL_S => g.snap(SourceTime(t), Snap::Beat).0,
            _ => self.snap_to_onset(t),
        }
    }

    /// The ramp from bar `start` to `t1` (`bars`: `None` = the proposed number), for the dialog's preview.
    pub fn ramp_plan(&mut self, start: RecBar, t1: f64, bars: Option<u16>) -> Result<RampPlan, GridError> {
        let c = self.derive_cache().ok_or(GridError::CannotRamp)?;
        c.derive.ramp_plan(&c.grid, start, t1, bars)
    }

    /// The default first bar of a ramp to `t1` (where the tempo starts to change, else 4 bars before).
    pub fn ramp_start(&self, t1: f64) -> Option<RecBar> {
        GridDerive::ramp_start(self.state.grid()?, t1)
    }

    /// "Vertraging/versnelling tot hier": `bars` bars from bar `start` whose beat changes smoothly so that the last
    /// bar line lands on `t1`; one undoable step.
    pub fn apply_ramp(&mut self, start: RecBar, t1: f64, bars: u16) -> bool {
        let end = self.song_end().0;
        self.derive_with(|d, g| d.ramp(g, start, t1, bars, end))
    }

    /// A tapped stuk: the stuk of region `r` follows `taps` (heard times).
    pub fn tap_region(&mut self, r: usize, taps: Vec<SourceTime>) -> bool {
        let taps: Vec<f64> = taps.into_iter().map(|t| t.0).collect();
        self.derive_with(|d, _| d.tap_stuk(r, taps))
    }
}
