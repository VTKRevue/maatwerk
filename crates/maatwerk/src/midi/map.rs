//! MIDI time → score bar and beat → recording time (DESIGN §3.3 "MIDI mapping (MS1)").
//!
//! 1. **MIDI bars** ([`bars_from_signatures`]): the played bars of the export, in ticks, from the file's own time
//!    signatures from tick 0 (MuseScore writes one at every repeat jump and meter change, and a pickup's actual
//!    length as its signature). The pause MuseScore inserts after a section break (a whole bar without notes
//!    between two tempo events) is skipped. With a linked score the bars must be its unrolled bars, same count and
//!    same lengths ([`check_bars`]), else the file does not belong to that score and nothing plays. Without a
//!    score a lone full-rest bar between two tempo changes is taken for such a pause and dropped (it cannot be
//!    told apart; the bars after it then play one bar early).
//! 2. **Pairing** ([`rec_to_midi`]): which MIDI bar every recording bar plays. Through the score map: recording bar
//!    → (section, score number, pass) → the pass-th time that written bar is played in the unrolled score (the
//!    last time when the recording plays it more often). A score's pickup and other excluded bars have no number,
//!    so the map never names them: an unmapped recording bar r plays the excluded bar k − 1 when bar r + 1 plays
//!    k and the two have about the same length. Without a map: recording bar n = MIDI bar n. Unmapped recording
//!    bars stay silent; score bars no recording bar plays are skipped.
//! 3. **Within a bar** ([`map`]) time is proportional: the fraction of the MIDI bar becomes the same fraction of
//!    the recording bar in grid-beat coordinates (`midi_beat / score_bar_beats × rec_bar_beats`), so the notes
//!    follow the grid's beats. A note that ends in a later bar ends there when the recording plays that bar next,
//!    else at the end of its own bar. Bars whose lengths differ (another meter, a half-time grid) are counted for a
//!    warning and mapped proportionally all the same.

use std::collections::HashMap;

use mw_audio::facade::{MidiControl, MidiNote};
use mw_core::time::SourceTime;
use mw_core::{Grid, ScoreMap};

use super::smf::MidiFile;
use crate::score::PlayedBar;

/// One played bar of the MIDI file, in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiBar {
    pub start: u64,
    /// `> 0`.
    pub len: u64,
}

impl MidiBar {
    fn end(&self) -> u64 {
        self.start + self.len
    }
}

/// The section pause MuseScore writes at `t` (a tempo event there, the next one later, no note in between):
/// where the music goes on.
fn pause_end(f: &MidiFile, t: u64) -> Option<u64> {
    if !f.tempo_at(t) {
        return None;
    }
    let next = f.next_tempo_after(t)?;
    (!f.note_in(t, next)).then_some(next)
}

/// Bars from the file's own time signatures (no score linked). A bar ends early where a new time signature comes
/// (MuseScore writes a pickup's actual length as its signature).
pub fn bars_from_signatures(f: &MidiFile) -> Vec<MidiBar> {
    let end = f.end();
    let mut bars = Vec::new();
    let mut t = 0u64;
    let (mut num, mut den) = (4u64, 4u64);
    let mut si = 0;
    while t < end && bars.len() < 100_000 {
        while si < f.sigs.len() && f.sigs[si].0 <= t {
            (num, den) = (u64::from(f.sigs[si].1), u64::from(f.sigs[si].2));
            si += 1;
        }
        let mut len = (num * 4 * u64::from(f.tpq) / den).max(1);
        if let Some(&(next, _, _)) = f.sigs.get(si)
            && next < t + len
        {
            len = next - t;
        }
        // A whole bar without notes between two tempo events is a section pause, not a bar.
        if let Some(p) = pause_end(f, t).filter(|&p| p == t + len) {
            t = p;
            continue;
        }
        bars.push(MidiBar { start: t, len });
        t += len;
    }
    bars
}

/// The file's bars must be the linked score's unrolled bars (`played`): the same count and the same lengths (Dutch
/// error when the file is not an export of this score, or of another version of it).
pub fn check_bars(f: &MidiFile, bars: &[MidiBar], played: &[PlayedBar]) -> Result<(), String> {
    let tpq = f64::from(f.tpq);
    let same = bars.len() == played.len()
        && (bars.iter().zip(played)).all(|(b, p)| b.len == (p.len.quarters() * tpq).round().max(1.0) as u64);
    if same {
        Ok(())
    } else {
        Err(
            "De MIDI past niet bij de gekoppelde partituur (andere maten); exporteer ze opnieuw uit MuseScore of \
             koppel de juiste partituur."
                .to_owned(),
        )
    }
}

/// The MIDI bar each recording bar plays (`None` = silent), for a grid of `rec_bars` bars (`rec_len`: a recording
/// bar's length in quarters) and `midi_bars` MIDI bars. With a non-empty score map and the unrolled score: through
/// the map (see the module docs); else bar n = n.
pub fn rec_to_midi(
    rec_bars: usize,
    rec_len: impl Fn(usize) -> Option<f64>,
    score: Option<(&ScoreMap, &[PlayedBar])>,
    midi_bars: usize,
) -> Vec<Option<usize>> {
    let Some((map, played)) = score.filter(|(m, _)| !m.is_empty()) else {
        return (0..rec_bars).map(|r| (r < midi_bars).then_some(r)).collect();
    };
    // Where every written bar (section, number) is played, in order.
    let mut plays: HashMap<(u32, i32), Vec<usize>> = HashMap::new();
    for (k, b) in played.iter().enumerate() {
        if let Some(n) = b.number {
            plays.entry((b.section, n)).or_default().push(k);
        }
    }
    let mut out = vec![None; rec_bars];
    let mut seen: HashMap<(u32, i32), usize> = HashMap::new();
    for seg in &map.segments {
        for r in seg.rec.clone() {
            let number = seg.score.start() + (r - seg.rec.start()) as i32;
            let key = (seg.section, number);
            let pass = seen.entry(key).or_insert(0);
            *pass += 1;
            let k = plays
                .get(&key)
                .and_then(|ks| ks.get((*pass).min(ks.len()) - 1).copied());
            if let (Some(slot), Some(k)) = (out.get_mut(r as usize), k)
                && k < midi_bars
            {
                *slot = Some(k);
            }
        }
    }
    // A pickup (or another excluded bar) before a mapped bar: the unmapped recording bar before it plays it, when
    // their lengths agree (a quarter's slack). From the back, so a run of excluded bars is paired too.
    for r in (0..rec_bars.saturating_sub(1)).rev() {
        let Some(k) = out[r + 1].filter(|&k| k > 0) else {
            continue;
        };
        let e = &played[k - 1];
        let fits = rec_len(r).is_some_and(|q| (q - e.len.quarters()).abs() <= 0.25);
        if out[r].is_none() && e.number.is_none() && fits {
            out[r] = Some(k - 1);
        }
    }
    out
}

/// The MIDI mapped onto the recording.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mapped {
    /// Sorted by `on`.
    pub notes: Vec<MidiNote>,
    /// Setup first, then by time.
    pub controls: Vec<MidiControl>,
    /// Recording bars that play MIDI.
    pub mapped: usize,
    /// Recording bars whose MIDI bar has another length (in quarters) than they have.
    pub other_length: Vec<u32>,
}

/// Length of a grid bar in quarters: its beats, each a quarter of the displayed meter's denominator, or a dotted
/// one in a compound meter.
pub fn rec_quarters(grid: &Grid, r: usize) -> Option<f64> {
    let b = grid.bars.get(r)?;
    let den = f64::from(b.sig.den.max(1));
    let beat = if b.subdivisions() == 3 {
        12.0 / den
    } else {
        4.0 / den
    };
    (b.beat_count > 0).then(|| f64::from(b.beat_count) * beat)
}

/// Maps the file's notes and controllers onto the recording (see the module docs).
pub fn map(f: &MidiFile, bars: &[MidiBar], grid: &Grid, pairing: &[Option<usize>]) -> Mapped {
    let mut out = Mapped::default();
    let at = |r: usize, frac: f64| -> SourceTime {
        let c0 = grid.bar_line_coord(r as i64);
        let c1 = grid.bar_line_coord(r as i64 + 1);
        grid.time_at_coord(c0 + frac.clamp(0.0, 1.0) * (c1 - c0))
    };
    // The bar a tick is in (the last bar starting at or before it) and the fraction of it.
    let locate = |t: u64| -> Option<(usize, f64)> {
        let k = bars.partition_point(|b| b.start <= t).checked_sub(1)?;
        let b = bars[k];
        Some((k, ((t - b.start) as f64 / b.len as f64).min(1.0)))
    };
    for (r, k) in pairing.iter().enumerate() {
        let Some(k) = *k else { continue };
        let Some(bar) = bars.get(k) else { continue };
        out.mapped += 1;
        let q = bar.len as f64 / f64::from(f.tpq);
        if rec_quarters(grid, r).is_some_and(|rq| (rq - q).abs() > 0.01) {
            out.other_length.push(r as u32);
        }
        let i0 = f.notes.partition_point(|n| n.on < bar.start);
        for n in f.notes[i0..].iter().take_while(|n| n.on < bar.end()) {
            let on = at(r, (n.on - bar.start) as f64 / bar.len as f64);
            let off = match locate(n.off.saturating_sub(1).max(n.on)) {
                // Ends in this bar (the tick before the off is still inside it).
                Some((k2, _)) if k2 == k => at(r, (n.off - bar.start) as f64 / bar.len as f64),
                Some((k2, _)) if k2 > k => {
                    // Later bar: only if the recording goes on through the same MIDI bars.
                    let d = k2 - k;
                    let run = (1..=d)
                        .take_while(|&j| pairing.get(r + j).copied().flatten() == Some(k + j))
                        .count();
                    if run == d {
                        let b2 = bars[k2];
                        at(r + d, (n.off - b2.start) as f64 / b2.len as f64)
                    } else {
                        at(r + run, 1.0)
                    }
                }
                _ => at(r, 1.0),
            };
            if off > on {
                out.notes.push(MidiNote {
                    on,
                    off,
                    channel: n.channel,
                    key: n.key,
                    velocity: n.velocity,
                    part: n.part,
                });
            }
        }
        let c0 = f.controls.partition_point(|c| c.tick < bar.start.max(1));
        for c in f.controls[c0..].iter().take_while(|c| c.tick < bar.end()) {
            out.controls.push(MidiControl {
                time: Some(at(r, (c.tick - bar.start) as f64 / bar.len as f64)),
                channel: c.channel,
                status: c.status,
                data1: c.data1,
                data2: c.data2,
            });
        }
    }
    out.notes.sort_by(|a, b| a.on.0.total_cmp(&b.on.0));
    let t = |c: &MidiControl| c.time.map_or(f64::NEG_INFINITY, |t| t.0);
    out.controls.sort_by(|a, b| t(a).total_cmp(&t(b)));
    // The channel setup (tick 0) first, applied wherever playback starts.
    let setup = f
        .controls
        .iter()
        .take_while(|c| c.tick == 0)
        .map(|c| MidiControl {
            time: None,
            channel: c.channel,
            status: c.status,
            data1: c.data1,
            data2: c.data2,
        });
    out.controls = setup.chain(out.controls).collect();
    out
}
