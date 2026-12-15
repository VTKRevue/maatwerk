//! The start screen's greeting (web extras phase D, `docs/agents/web-d.md`; reworked with the user on 2026-12-12,
//! `BEGROETINGEN.md`): mostly a plain line ("Goeiemorgen, Lotte.", "Welkom terug, Lotte."), now and then
//! ([`SPECIAL_PERCENT`]) a small special one ("Koffie en uitschrijven, Lotte?", a loop played often). Pure: the clock
//! and the facts come in, so the rules are tested with fixed clocks and counts.
//!
//! Maatwerk's users are the people who write out the parts (uitschrijven), not the band rehearsing: no lines about
//! practising or rehearsals, nothing exaggerated. Only the user's own data: their first name, their own listening
//! counts (`maatwerk/oefenen.json`, [`crate::oefenen`]). Never about others, never mocking.

/// A local calendar time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

impl Clock {
    /// The local time of Unix time `unix` (the browser's time zone on the web).
    pub fn at(unix: u64) -> Clock {
        let (year, month, day, hour, minute, _) = crate::diag::local_time(unix);
        Clock {
            year,
            month,
            day,
            hour,
            minute,
        }
    }

    /// Days since 1970-01-01 of this date.
    pub fn days(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }

    /// 0 = Monday … 6 = Sunday.
    pub fn weekday(&self) -> u32 {
        // 1970-01-01 was a Thursday (3).
        ((self.days() + 3).rem_euclid(7)) as u32
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's `days_from_civil`).
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `"2027-03-12"` → days since 1970-01-01.
pub fn parse_date(s: &str) -> Option<i64> {
    let mut it = s.trim().get(..10)?.split('-');
    let y = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| days_from_civil(y, m, d))
}

/// A loop the user played often: in `song`, bars `bars` ("63–66"), `times` passes.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopFact {
    pub song: String,
    pub bars: String,
    pub times: u32,
}

/// A song the user worked on a lot: `minutes` of playing time.
#[derive(Debug, Clone, PartialEq)]
pub struct SongFact {
    pub song: String,
    pub minutes: u32,
}

/// What the greeting may use. All optional: without anything the time of day and the weekday remain.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// The user's first name (`api/ik`'s `voornaam`).
    pub name: Option<String>,
    /// Nothing played and never here before.
    pub first_visit: bool,
    /// Days since the previous visit.
    pub days_away: Option<u32>,
    /// The loop played most.
    pub loop_often: Option<LoopFact>,
    /// The song played most.
    pub song_often: Option<SongFact>,
}

/// A loop counts as "played often" from this many passes.
pub const LOOP_OFTEN: u32 = 15;
/// A song counts as "worked on a lot" from this many minutes.
pub const SONG_OFTEN_MIN: u32 = 30;
/// Away this many days: the plain line is "Welkom terug".
pub const AWAY_LONG_DAYS: u32 = 14;
/// Away this many days: "Fijn dat je er weer bent" may come.
pub const AWAY_DAYS: u32 = 4;
/// How often (in %) a special line is shown instead of the plain one, when one fits.
pub const SPECIAL_PERCENT: u64 = 10;

/// The chosen greeting: `id` names the line (variety: a special line never comes twice in a row), `text` is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Greeting {
    pub id: String,
    pub text: String,
}

/// One possible line: its id, text, weight (a higher weight is chosen more often within its kind) and whether it is
/// a special line (else a plain one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: &'static str,
    pub text: String,
    pub weight: u32,
    pub special: bool,
}

/// ", Lotte" or "".
fn comma_name(f: &Facts) -> String {
    f.name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map_or_else(String::new, |n| format!(", {n}"))
}

/// "45 minuten", "1 uur", "2,5 uur".
fn duration(minutes: u32) -> String {
    match minutes {
        0..=89 => format!("{minutes} minuten"),
        _ => {
            let half_hours = (minutes + 15) / 30;
            if half_hours.is_multiple_of(2) {
                format!("{} uur", half_hours / 2)
            } else {
                format!("{},5 uur", half_hours / 2)
            }
        }
    }
}

/// Every line that fits the clock and the facts: the plain lines (always at least one) and the special ones.
pub fn candidates(clock: &Clock, f: &Facts) -> Vec<Candidate> {
    let n = comma_name(f);
    let mut out = Vec::new();
    let mut plain = |id: &'static str, text: String, weight: u32| {
        out.push(Candidate {
            id,
            text,
            weight,
            special: false,
        });
    };
    // The plain line: a first visit, back after a long time, else the time of day.
    if f.first_visit {
        plain("welkom", format!("Welkom bij Maatwerk{n}!"), 3);
        plain(
            "welkom-kies",
            format!("Welkom{n}! Kies een nummer om te beginnen."),
            2,
        );
    } else if f.days_away.is_some_and(|d| d >= AWAY_LONG_DAYS) {
        plain("terug", format!("Welkom terug{n}."), 1);
    } else {
        match clock.hour {
            0..=4 => plain("nacht", format!("Late uitschrijfsessie{n}."), 1),
            5..=11 => plain("morgen", format!("Goeiemorgen{n}."), 1),
            12..=17 => plain("middag", format!("Goeiemiddag{n}."), 1),
            _ => plain("avond", format!("Goeienavond{n}."), 1),
        }
    }
    let mut special = |id: &'static str, text: String, weight: u32| {
        out.push(Candidate {
            id,
            text,
            weight,
            special: true,
        });
    };
    // The time of day.
    match clock.hour {
        0..=4 => {
            special("nacht-wakker", format!("Nog wakker{n}?"), 1);
            special("nachtuil", "Hallo, nachtuil.".to_owned(), 1);
        }
        5..=7 => special("vroeg", format!("Vroege vogel{n}!"), 1),
        14..=17 => special("middag-sessie", format!("Tijd voor een uitschrijfsessie{n}?"), 1),
        18..=21 => special("avond-dag", format!("Hoe was je dag{n}?"), 1),
        22..=23 => special(
            "slapengaan",
            format!("Nog even uitschrijven voor het slapengaan{n}?"),
            1,
        ),
        _ => {}
    }
    if (5..=16).contains(&clock.hour) {
        special("koffie", format!("Koffie en uitschrijven{n}?"), 1);
    }
    // The day of the week.
    match clock.weekday() {
        0 => special("maandag", "Maandag: nieuwe week, nieuwe maten.".to_owned(), 1),
        4 => special("vrijdag", format!("Fijne vrijdag{n}."), 1),
        6 => special("zondag", format!("Zondagsessie{n}?"), 1),
        _ => {}
    }
    // Any time.
    special("hoe-gaat-het", format!("Hoe gaat het{n}?"), 1);
    // The user's own history.
    if !f.first_visit {
        match f.days_away {
            Some(d) if d >= AWAY_LONG_DAYS => {
                special("terug-lang", format!("Lang niet gezien{n}! Welkom terug."), 1);
                special(
                    "terug-klaar",
                    format!("Welkom terug{n}. Je nummers staan nog klaar."),
                    1,
                );
            }
            Some(d) if d >= AWAY_DAYS => special("terug-fijn", format!("Fijn dat je er weer bent{n}."), 1),
            Some(_) => special("daar-ben-je", format!("Daar ben je weer{n}."), 1),
            None => {}
        }
    }
    if let Some(l) = f.loop_often.as_ref().filter(|l| l.times >= LOOP_OFTEN) {
        let (bars, song, k) = (&l.bars, &l.song, l.times);
        special(
            "loop-komt-goed",
            format!("Maat {bars} in {song} al {k} keer beluisterd: komt goed!"),
            2,
        );
        special(
            "loop-bijna",
            format!("{k} keer maat {bars} van {song}. Dat zit er bijna in."),
            2,
        );
    }
    if let Some(s) = f.song_often.as_ref().filter(|s| s.minutes >= SONG_OFTEN_MIN) {
        let (t, song) = (duration(s.minutes), &s.song);
        special(
            "nummer-gewerkt",
            format!("Al {t} aan {song} gewerkt. Dat hoor je straks."),
            2,
        );
    }
    out
}

/// A line for the clock and the facts. `seed` decides (the page's clock in practice): in [`SPECIAL_PERCENT`] % of
/// the seeds a special line (by weight; never `last`, the previous visit's id), else the plain one (by weight; it may
/// repeat: "Goeiemorgen" every morning is fine).
pub fn choose(clock: &Clock, f: &Facts, last: Option<&str>, seed: u64) -> Greeting {
    let all = candidates(clock, f);
    let roll = mix(seed);
    let specials: Vec<&Candidate> = (all.iter()).filter(|c| c.special && Some(c.id) != last).collect();
    let pool: Vec<&Candidate> = if roll % 100 < SPECIAL_PERCENT && !specials.is_empty() {
        specials
    } else {
        all.iter().filter(|c| !c.special).collect()
    };
    let total: u64 = pool.iter().map(|c| u64::from(c.weight)).sum();
    let mut pick = mix(roll) % total.max(1);
    for c in &pool {
        if pick < u64::from(c.weight) {
            return Greeting {
                id: c.id.to_owned(),
                text: c.text.clone(),
            };
        }
        pick -= u64::from(c.weight);
    }
    // Unreachable: there is always a plain line.
    Greeting {
        id: "hallo".to_owned(),
        text: format!("Hallo{}.", comma_name(f)),
    }
}

/// The desktop's start screen (no name, no history: the clock only), the same lines. `seed` is fixed per run, so
/// the line stays put while the screen is shown.
pub fn desktop(clock: &Clock, seed: u64) -> String {
    choose(clock, &Facts::default(), None, seed).text
}

/// A seed's bits spread (splitmix64), so neighbouring seeds pick differently.
fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saturday 12 December 2026 at `hour`.
    fn at(hour: u32) -> Clock {
        Clock {
            year: 2026,
            month: 12,
            day: 12,
            hour,
            minute: 5,
        }
    }

    fn ids(c: &Clock, f: &Facts) -> Vec<&'static str> {
        candidates(c, f).into_iter().map(|c| c.id).collect()
    }

    fn plain(c: &Clock, f: &Facts) -> Vec<String> {
        (candidates(c, f).into_iter())
            .filter(|c| !c.special)
            .map(|c| c.text)
            .collect()
    }

    fn lotte() -> Facts {
        Facts {
            name: Some("Lotte".into()),
            ..Facts::default()
        }
    }

    #[test]
    fn calendar_arithmetic() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(at(10).weekday(), 5, "12 December 2026 is a Saturday");
        let monday = Clock { day: 14, ..at(10) };
        assert_eq!(monday.weekday(), 0);
        assert_eq!(parse_date("2027-03-12"), Some(days_from_civil(2027, 3, 12)));
        assert_eq!(
            parse_date("2027-03-12T20:00:00+01:00"),
            Some(days_from_civil(2027, 3, 12))
        );
        assert_eq!(parse_date("2027-13-12"), None);
        assert_eq!(parse_date("morgen"), None);
    }

    #[test]
    fn the_plain_line_follows_the_time_of_day_a_first_visit_and_a_long_absence() {
        let mut f = lotte();
        assert_eq!(plain(&at(1), &f), ["Late uitschrijfsessie, Lotte."]);
        assert_eq!(plain(&at(9), &f), ["Goeiemorgen, Lotte."]);
        assert_eq!(plain(&at(15), &f), ["Goeiemiddag, Lotte."]);
        assert_eq!(plain(&at(20), &f), ["Goeienavond, Lotte."]);
        assert_eq!(plain(&at(23), &f), ["Goeienavond, Lotte."]);
        // Without a name the line still reads well.
        assert_eq!(plain(&at(9), &Facts::default()), ["Goeiemorgen."]);
        f.days_away = Some(AWAY_LONG_DAYS);
        assert_eq!(plain(&at(9), &f), ["Welkom terug, Lotte."]);
        f.days_away = Some(AWAY_LONG_DAYS - 1);
        assert_eq!(plain(&at(9), &f), ["Goeiemorgen, Lotte."]);
        f.first_visit = true;
        f.days_away = Some(40);
        let first = plain(&at(9), &f);
        assert!(
            first.contains(&"Welkom bij Maatwerk, Lotte!".to_owned()),
            "{first:?}"
        );
        assert!(
            !ids(&at(9), &f).iter().any(|i| i.starts_with("terug")),
            "a first visit is no return"
        );
    }

    #[test]
    fn the_special_lines_fit_the_hour_the_weekday_and_the_history() {
        let f = lotte();
        assert!(ids(&at(1), &f).contains(&"nachtuil"));
        assert!(ids(&at(6), &f).contains(&"vroeg"));
        assert!(ids(&at(9), &f).contains(&"koffie"));
        assert!(!ids(&at(20), &f).contains(&"koffie"));
        assert!(ids(&at(15), &f).contains(&"middag-sessie"));
        assert!(ids(&at(19), &f).contains(&"avond-dag"));
        assert!(ids(&at(23), &f).contains(&"slapengaan"));
        let tuesday = Clock { day: 15, ..at(15) };
        let friday = Clock { day: 18, ..at(15) };
        let sunday = Clock { day: 13, ..at(15) };
        let monday = Clock { day: 14, ..at(15) };
        assert!(ids(&friday, &f).contains(&"vrijdag"));
        assert!(ids(&sunday, &f).contains(&"zondag"));
        assert!(ids(&monday, &f).contains(&"maandag"));
        assert!(
            !ids(&tuesday, &f)
                .iter()
                .any(|i| ["maandag", "vrijdag", "zondag"].contains(i))
        );
        let away = |d| Facts {
            days_away: Some(d),
            ..lotte()
        };
        assert!(ids(&at(15), &away(1)).contains(&"daar-ben-je"));
        assert!(ids(&at(15), &away(5)).contains(&"terug-fijn"));
        assert!(ids(&at(15), &away(20)).contains(&"terug-lang"));
        assert!(!ids(&at(15), &f).contains(&"daar-ben-je"), "never here before");
        // Nothing about practising or rehearsing, and "uitschrijven", not "transcriberen".
        let mut all = f.clone();
        all.days_away = Some(1);
        all.loop_often = Some(LoopFact {
            song: "Rosanna".into(),
            bars: "24".into(),
            times: 87,
        });
        all.song_often = Some(SongFact {
            song: "Trage Wals".into(),
            minutes: 150,
        });
        for hour in 0..24 {
            for day in 12..19 {
                for c in candidates(&Clock { day, ..at(hour) }, &all) {
                    let t = c.text.to_lowercase();
                    assert!(
                        !["oefen", "repeti", "transcrib"].iter().any(|w| t.contains(w)),
                        "{}",
                        c.text
                    );
                }
            }
        }
    }

    #[test]
    fn a_loop_played_often_and_a_song_worked_on_a_lot_are_named() {
        let mut f = lotte();
        f.loop_often = Some(LoopFact {
            song: "Rosanna".into(),
            bars: "24".into(),
            times: 87,
        });
        f.song_often = Some(SongFact {
            song: "Trage Wals".into(),
            minutes: 150,
        });
        let texts: Vec<String> = candidates(&at(15), &f).into_iter().map(|c| c.text).collect();
        assert!(texts.contains(&"Maat 24 in Rosanna al 87 keer beluisterd: komt goed!".to_owned()));
        assert!(texts.contains(&"87 keer maat 24 van Rosanna. Dat zit er bijna in.".to_owned()));
        assert!(texts.contains(&"Al 2,5 uur aan Trage Wals gewerkt. Dat hoor je straks.".to_owned()));
        // Below the thresholds: not yet.
        f.loop_often.as_mut().unwrap().times = LOOP_OFTEN - 1;
        f.song_often.as_mut().unwrap().minutes = SONG_OFTEN_MIN - 1;
        let ids = ids(&at(15), &f);
        assert!(
            !ids.iter()
                .any(|i| i.starts_with("loop-") || i.starts_with("nummer-"))
        );
        assert_eq!(duration(45), "45 minuten");
        assert_eq!(duration(60), "60 minuten");
        assert_eq!(duration(120), "2 uur");
    }

    #[test]
    fn mostly_the_plain_line_now_and_then_a_special_one_never_twice_in_a_row() {
        let f = lotte();
        let c = Clock { day: 18, ..at(20) }; // a Friday evening: three special lines fit
        let mut specials = 0;
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0..2000 {
            let g = choose(&c, &f, Some("avond-dag"), seed);
            let fits = candidates(&c, &f);
            let me = fits.iter().find(|x| x.id == g.id && x.text == g.text);
            let me = me.unwrap_or_else(|| panic!("{g:?} does not fit"));
            if me.special {
                specials += 1;
                assert_ne!(g.id, "avond-dag", "the previous special line, seed {seed}");
                seen.insert(g.id);
            } else {
                assert_eq!(g.text, "Goeienavond, Lotte.");
            }
        }
        assert!((140..=260).contains(&specials), "about 10 %: {specials} of 2000");
        assert!(seen.len() >= 2, "variety: {seen:?}");
        // The plain line may repeat: it is every evening's.
        assert!((0..50).any(|s| choose(&c, &f, Some("avond"), s).id == "avond"));
    }

    #[test]
    fn the_desktop_greets_by_the_clock_only() {
        let mut lines = std::collections::BTreeSet::new();
        for seed in 0..500 {
            let t = desktop(&at(20), seed);
            assert!(!t.contains(", "), "no name: {t}");
            lines.insert(t);
        }
        assert!(lines.contains("Goeienavond."), "{lines:?}");
        assert!(lines.len() >= 2, "now and then a special one: {lines:?}");
        assert_eq!(
            desktop(&at(20), 7),
            desktop(&at(20), 7),
            "a fixed seed keeps its line"
        );
    }
}
