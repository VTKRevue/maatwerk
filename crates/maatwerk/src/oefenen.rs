//! The user's practice counts, `maatwerk/oefenen.json` (web extras phase D, `docs/agents/web-d.md`): synced like
//! the user's other data (web extras phase A), read by the start screen's greetings ([`crate::greet`]).
//!
//! Per song (`<show id>/<song key>`) the playing time and, per bar range that was looped ("63–66", as the loop's
//! label; a loop off the grid is not counted), the number of passes heard; per show the last package whose changes the user saw; the last visit and
//! the last greeting (so the next one differs); when the rondleiding was offered (web extras phase E). Small: at most [`MAX_LOOPS`] ranges per song (the most played).
//!
//! Counting happens in memory ([`Practice`]) and is added to what the store has at most every
//! [`WRITE_EVERY_S`] and when the page is hidden ([`Practice::write`]): read, add, write, so the counts another
//! device brought in through the sync are kept. The counts written but not on the server yet are kept too: when
//! another device's text wins (the sync's "server wins"), they are added to it again ([`Practice::rebase`]; review
//! fix 24), and the marks merge (`gezien` the highest, `rondleiding` and `bezoek` kept).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::store::Store;

/// The store key (synced; the server's `eigen.keys.SYNCED`).
pub const KEY: &str = "maatwerk/oefenen.json";
/// At most this many looped ranges per song (the most played).
pub const MAX_LOOPS: usize = 50;
/// The counts go to the store at most this often while playing (s).
pub const WRITE_EVERY_S: f64 = 30.0;
/// A gap between two ticks counts at most this long (s): a frozen page or a sleeping laptop adds nothing.
pub const MAX_STEP_S: f64 = 70.0;

/// `maatwerk/oefenen.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Oefenen {
    /// `<show id>/<song key>` → that song's counts.
    #[serde(default)]
    pub nummers: BTreeMap<String, Nummer>,
    /// Show id → the last package (its id) whose changes the user saw on the start screen.
    #[serde(default)]
    pub gezien: BTreeMap<String, u64>,
    /// The last visit (the start screen), Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bezoek: Option<u64>,
    /// The id of the last greeting ([`crate::greet::Greeting::id`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub begroeting: Option<String>,
    /// When the rondleiding was offered (answered either way) or run, Unix seconds (web extras phase E): it is not
    /// offered again, on any device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rondleiding: Option<u64>,
    /// Unknown fields, kept.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// One song's counts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Nummer {
    /// Playing time (s).
    #[serde(default)]
    pub seconden: f64,
    /// The looped bar ranges, most played first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lussen: Vec<Lus>,
}

/// A looped bar range and how often it was heard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lus {
    /// The loop's bars, as its label: "63–66", "24", "44–47 (2e keer)". Only loops on whole bars are counted
    /// (web extras phase F); files from before may hold an off-grid label ("63.3 → 66.2").
    pub maten: String,
    pub keer: u32,
}

impl Oefenen {
    /// From `store` (nothing or something unreadable: empty).
    pub fn load(store: &dyn Store) -> Oefenen {
        (store.read(KEY))
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Into `store` (only when the text differs).
    pub fn save(&self, store: &dyn Store) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        if store.read(KEY).as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        store.write(KEY, &text)
    }

    /// Adds `delta` (and keeps the [`MAX_LOOPS`] most played ranges per song).
    pub fn add(&mut self, delta: &Delta) {
        for (song, s) in &delta.seconds {
            let n = self.nummers.entry(song.clone()).or_default();
            n.seconden = ((n.seconden + s) * 10.0).round() / 10.0;
        }
        for ((song, bars), k) in &delta.passes {
            let n = self.nummers.entry(song.clone()).or_default();
            match n.lussen.iter_mut().find(|l| &l.maten == bars) {
                Some(l) => l.keer = l.keer.saturating_add(*k),
                None => n.lussen.push(Lus {
                    maten: bars.clone(),
                    keer: *k,
                }),
            }
            n.lussen
                .sort_by(|a, b| b.keer.cmp(&a.keer).then_with(|| a.maten.cmp(&b.maten)));
            n.lussen.truncate(MAX_LOOPS);
        }
    }

    /// The loop heard most often (of the bar ranges a greeting can name: "24", "63–66"): song id, range, passes.
    pub fn top_loop(&self) -> Option<(&str, &Lus)> {
        (self.nummers.iter())
            .flat_map(|(song, n)| n.lussen.iter().map(move |l| (song.as_str(), l)))
            .filter(|(_, l)| plain_bars(&l.maten))
            .max_by(|a, b| a.1.keer.cmp(&b.1.keer).then_with(|| b.0.cmp(a.0)))
    }

    /// The song practised longest: song id, seconds.
    pub fn top_song(&self) -> Option<(&str, f64)> {
        (self.nummers.iter())
            .map(|(song, n)| (song.as_str(), n.seconden))
            .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)))
    }
}

/// A range a greeting can say as "maat …": bar numbers only ("24", "63–66").
fn plain_bars(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '–')
}

/// Counts not yet in the store.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Delta {
    /// Song id → playing time (s).
    pub seconds: BTreeMap<String, f64>,
    /// (song id, the loop's label) → passes.
    pub passes: BTreeMap<(String, String), u32>,
}

impl Delta {
    pub fn is_empty(&self) -> bool {
        self.seconds.is_empty() && self.passes.is_empty()
    }

    /// `other` added to this.
    pub fn extend(&mut self, other: &Delta) {
        for (k, s) in &other.seconds {
            *self.seconds.entry(k.clone()).or_default() += s;
        }
        for (k, n) in &other.passes {
            *self.passes.entry(k.clone()).or_default() += n;
        }
    }
}

/// The counting of this page (in the controller): playing time per song and loop passes.
#[derive(Debug, Clone, Default)]
pub struct Practice {
    /// Not in the store yet.
    pub delta: Delta,
    /// The last tick's clock (s).
    last_tick: Option<f64>,
    /// The last write (s).
    last_write: Option<f64>,
    /// The last loop pass seen: (song, epoch, pass).
    last_pass: Option<(String, u64, u32)>,
    /// Counts written into the store whose upload is not confirmed yet (the key still waits for the server).
    pending: Delta,
    /// The text this page wrote last (its marks: `gezien`, `rondleiding`, `bezoek`, `begroeting`).
    mine: Option<Oefenen>,
}

impl Practice {
    /// Once a second (the page's timer): `song` played since the last tick (`None`: nothing playing). `true`
    /// when the counts are due to be written ([`WRITE_EVERY_S`]).
    pub fn tick(&mut self, now: f64, song: Option<&str>) -> bool {
        let dt = self.last_tick.map_or(0.0, |t| (now - t).clamp(0.0, MAX_STEP_S));
        self.last_tick = Some(now);
        if let Some(s) = song
            && dt > 0.0
        {
            *self.delta.seconds.entry(s.to_owned()).or_default() += dt;
        }
        let due = self.last_write.is_none_or(|t| now - t >= WRITE_EVERY_S);
        if self.last_write.is_none() {
            self.last_write = Some(now);
        }
        due && !self.delta.is_empty()
    }

    /// Each frame while `song` plays its loop `bars`: the engine's loop pass in `epoch` (1-based; 0 = no loop
    /// engaged). Every new pass is one more time heard.
    pub fn loop_pass(&mut self, song: &str, bars: &str, epoch: u64, pass: u32) {
        if pass == 0 {
            return;
        }
        let key = (song.to_owned(), epoch, pass);
        if self.last_pass.as_ref() == Some(&key) {
            return;
        }
        self.last_pass = Some(key);
        *(self.delta.passes)
            .entry((song.to_owned(), bars.to_owned()))
            .or_default() += 1;
    }

    /// Adds what was counted to what `store` has (read, add, write), at `now` (s).
    pub fn write(&mut self, store: &dyn Store, now: f64) -> Result<(), String> {
        self.last_write = Some(now);
        if self.delta.is_empty() {
            return Ok(());
        }
        let mut o = Oefenen::load(store);
        o.add(&self.delta);
        let delta = std::mem::take(&mut self.delta);
        if let Err(e) = self.save(store, &o, &delta) {
            self.delta = delta;
            return Err(e);
        }
        Ok(())
    }

    /// Saves `o` (this page's change of the file, with the counts `added`): every write of `oefenen.json` goes
    /// through here, so what may still be lost to another device's text is known. A key that no longer waits for
    /// the server had its earlier counts confirmed.
    pub fn save(&mut self, store: &dyn Store, o: &Oefenen, added: &Delta) -> Result<(), String> {
        if !store.waiting(KEY) {
            self.pending = Delta::default();
        }
        o.save(store)?;
        self.pending.extend(added);
        self.mine = Some(o.clone());
        Ok(())
    }

    /// Another device's text replaced this page's change that had not reached the server (the sync's `lost`): the
    /// counts not confirmed are added to it again and the marks merge (`gezien` per show the highest; `rondleiding`,
    /// `bezoek`, `begroeting` kept when the other text has none, `bezoek` the latest). They stay pending until
    /// that write is confirmed.
    pub fn rebase(&mut self, store: &dyn Store) -> Result<(), String> {
        let Some(mine) = self.mine.clone() else {
            return Ok(());
        };
        let mut o = Oefenen::load(store);
        for (show, id) in &mine.gezien {
            let g = o.gezien.entry(show.clone()).or_default();
            *g = (*g).max(*id);
        }
        o.rondleiding = o.rondleiding.or(mine.rondleiding);
        o.bezoek = o.bezoek.max(mine.bezoek);
        o.begroeting = o.begroeting.or(mine.begroeting);
        o.add(&self.pending);
        o.save(store)?;
        self.mine = Some(o);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemStore;

    /// A store whose `oefenen.json` waits for the server until `confirm`.
    #[derive(Default)]
    struct Synced {
        mem: MemStore,
        waiting: std::cell::Cell<bool>,
    }

    impl Store for Synced {
        fn read(&self, key: &str) -> Option<String> {
            self.mem.read(key)
        }
        fn write(&self, key: &str, text: &str) -> Result<(), String> {
            self.waiting.set(true);
            self.mem.write(key, text)
        }
        fn waiting(&self, _: &str) -> bool {
            self.waiting.get()
        }
    }

    /// Review fix 24: another device's text wins (a 409, a poll): this page's counts not yet on the server are added
    /// to it again, the marks merge; counts already confirmed are not added twice.
    #[test]
    fn counts_not_on_the_server_yet_survive_another_devices_text() {
        let store = Synced::default();
        let mut p = Practice::default();
        p.tick(0.0, Some("revue/rosanna"));
        p.tick(20.0, Some("revue/rosanna"));
        p.write(&store, 20.0).unwrap();
        // Uploaded: confirmed.
        store.waiting.set(false);
        p.tick(30.0, Some("revue/rosanna"));
        p.loop_pass("revue/rosanna", "63–66", 1, 1);
        p.write(&store, 30.0).unwrap();
        let mut mine = Oefenen::load(&store);
        mine.gezien.insert("revue".into(), 9);
        mine.rondleiding = Some(1000);
        p.save(&store, &mine, &Delta::default()).unwrap();
        // Another device's text (it had the first 20 s, and counts of its own) replaces it.
        let mut other = Oefenen::default();
        other.nummers.entry("revue/rosanna".into()).or_default().seconden = 20.0 + 15.0;
        other.gezien.insert("revue".into(), 8);
        store
            .mem
            .write(KEY, &serde_json::to_string(&other).unwrap())
            .unwrap();
        p.rebase(&store).unwrap();
        let o = Oefenen::load(&store);
        assert_eq!(
            o.nummers["revue/rosanna"].seconden, 45.0,
            "20 (confirmed) + 15 (there) + 10 (here)"
        );
        assert_eq!(o.nummers["revue/rosanna"].lussen[0].keer, 1);
        assert_eq!(o.gezien["revue"], 9);
        assert_eq!(o.rondleiding, Some(1000));
        // Still pending until confirmed: lost again, added again (never twice into the same text).
        store
            .mem
            .write(KEY, &serde_json::to_string(&other).unwrap())
            .unwrap();
        p.rebase(&store).unwrap();
        assert_eq!(Oefenen::load(&store).nummers["revue/rosanna"].seconden, 45.0);
        // Confirmed: the next write starts afresh.
        store.waiting.set(false);
        p.tick(31.0, Some("revue/rosanna"));
        p.write(&store, 31.0).unwrap();
        store
            .mem
            .write(KEY, &serde_json::to_string(&other).unwrap())
            .unwrap();
        p.rebase(&store).unwrap();
        assert_eq!(
            Oefenen::load(&store).nummers["revue/rosanna"].seconden,
            36.0,
            "only the last second"
        );
    }

    #[test]
    fn playing_time_and_loop_passes_are_counted_and_written_every_30_s() {
        let store = MemStore::new();
        let mut p = Practice::default();
        assert!(
            !p.tick(100.0, Some("revue/rosanna")),
            "the first tick only starts the clock"
        );
        for t in 101..=129 {
            assert!(!p.tick(f64::from(t), Some("revue/rosanna")), "{t}");
        }
        // A pause counts nothing; a frozen page at most 70 s.
        p.tick(400.0, Some("revue/rosanna"));
        assert_eq!(p.delta.seconds["revue/rosanna"], 29.0 + MAX_STEP_S);
        // Each new pass (also after a seek: a new epoch) once.
        for (epoch, pass) in [(1, 1), (1, 1), (1, 2), (1, 2), (1, 3), (2, 1), (2, 0)] {
            p.loop_pass("revue/rosanna", "63–66", epoch, pass);
        }
        assert_eq!(p.delta.passes[&("revue/rosanna".into(), "63–66".into())], 4);
        assert!(p.tick(401.0, None), "due: more than 30 s since the last write");
        p.write(&store, 401.0).unwrap();
        assert!(p.delta.is_empty());
        let o = Oefenen::load(&store);
        assert_eq!(o.nummers["revue/rosanna"].seconden, 99.0);
        assert_eq!(
            o.nummers["revue/rosanna"].lussen,
            [Lus {
                maten: "63–66".into(),
                keer: 4
            }]
        );
        // Nothing new: nothing due.
        assert!(!p.tick(440.0, None));
    }

    #[test]
    fn writing_adds_to_what_another_device_brought_in() {
        let store = MemStore::new();
        let mut other = Oefenen::default();
        other.nummers.insert(
            "revue/rosanna".into(),
            Nummer {
                seconden: 600.0,
                lussen: vec![Lus {
                    maten: "24".into(),
                    keer: 80,
                }],
            },
        );
        other.gezien.insert("revue".into(), 7);
        other.extra.insert("toekomst".into(), serde_json::json!(1));
        other.save(&store).unwrap();
        let mut p = Practice::default();
        p.tick(0.0, None);
        p.tick(60.0, Some("revue/rosanna"));
        for pass in 1..=7 {
            p.loop_pass("revue/rosanna", "24", 3, pass);
        }
        p.write(&store, 60.0).unwrap();
        let o = Oefenen::load(&store);
        assert_eq!(o.nummers["revue/rosanna"].seconden, 660.0);
        assert_eq!(o.nummers["revue/rosanna"].lussen[0].keer, 87);
        assert_eq!(o.gezien["revue"], 7, "the rest stays");
        assert_eq!(o.extra["toekomst"], 1, "unknown fields stay");
        assert_eq!(
            o.top_loop().map(|(s, l)| (s, l.keer)),
            Some(("revue/rosanna", 87))
        );
        assert_eq!(o.top_song(), Some(("revue/rosanna", 660.0)));
    }

    #[test]
    fn at_most_fifty_ranges_per_song_the_most_played_kept() {
        let mut o = Oefenen::default();
        let mut d = Delta::default();
        for i in 0..60u32 {
            d.passes.insert(("s".into(), format!("{i}")), i + 1);
        }
        o.add(&d);
        let l = &o.nummers["s"].lussen;
        assert_eq!(l.len(), MAX_LOOPS);
        assert_eq!((l[0].maten.as_str(), l[0].keer), ("59", 60));
        assert_eq!(l[MAX_LOOPS - 1].keer, 11);
        // A range a greeting cannot say is never the "top loop".
        let mut o = Oefenen::default();
        let mut d = Delta::default();
        d.passes.insert(("s".into(), "63.3 → 66.2".into()), 99);
        d.passes.insert(("s".into(), "0:12–0:20".into()), 99);
        d.passes.insert(("s".into(), "12–13".into()), 2);
        o.add(&d);
        assert_eq!(o.top_loop().map(|(_, l)| l.maten.as_str()), Some("12–13"));
        // Junk in the store: empty.
        let store = MemStore::new();
        store.write(KEY, "{kapot").unwrap();
        assert_eq!(Oefenen::load(&store), Oefenen::default());
    }
}
