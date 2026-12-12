//! The start screen's greeting (web extras phase D, `docs/agents/web-d.md`): a short, warm line chosen by context
//! (time of day, day of the week, a first visit, back after a long time, a loop played often, a song practised a
//! lot, the days until the première, a new package), never the same one twice in a row. Pure: the clock and the
//! facts come in, so the rules are tested with fixed clocks and counts.
//!
//! Only the user's own data: their first name, their own practice counts (`maatwerk/oefenen.json`,
//! [`crate::oefenen`]), the show's première date. Never about others, never mocking. Most lines are about
//! practising (the band members); a beheerder (who writes the parts) gets a few arranger lines too.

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

/// A song the user practised a lot: `minutes` of playing time.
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
    /// A beheerder (writes the parts): a few arranger lines too.
    pub arranger: bool,
    /// Nothing practised and never here before.
    pub first_visit: bool,
    /// Days since the previous visit.
    pub days_away: Option<u32>,
    /// The loop played most.
    pub loop_often: Option<LoopFact>,
    /// The song practised most.
    pub song_often: Option<SongFact>,
    /// Days until the première (0 = today; negative = past).
    pub premiere_in: Option<i64>,
    /// The show has a package the user has not seen yet.
    pub new_package: bool,
}

/// A loop counts as "played often" from this many passes.
pub const LOOP_OFTEN: u32 = 15;
/// A song counts as "practised a lot" from this many minutes.
pub const SONG_OFTEN_MIN: u32 = 30;
/// Away this many days: "welkom terug".
pub const AWAY_LONG_DAYS: u32 = 14;
/// Away this many days: "fijn dat je er weer bent".
pub const AWAY_DAYS: u32 = 4;
/// The première is mentioned from this many days before.
pub const PREMIERE_DAYS: i64 = 60;

/// The chosen greeting: `id` names the line (variety: the next one is never the same), `text` is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Greeting {
    pub id: String,
    pub text: String,
}

/// One possible line: its id, text and weight (a higher weight is chosen more often).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: &'static str,
    pub text: String,
    pub weight: u32,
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

/// Every line that fits the clock and the facts.
pub fn candidates(clock: &Clock, f: &Facts) -> Vec<Candidate> {
    let n = comma_name(f);
    let mut out = Vec::new();
    let mut add = |id: &'static str, text: String, weight: u32| out.push(Candidate { id, text, weight });
    // The time of day.
    match clock.hour {
        0..=4 => {
            if f.arranger {
                add("nacht-transcriberen", format!("Late transcribeersessie{n}."), 3);
            }
            add("nacht-oefenen", format!("Late oefensessie{n}."), 3);
            add(
                "nacht-zacht",
                format!("Nog wakker{n}? Dan oefenen we zachtjes."),
                1,
            );
        }
        5..=7 => {
            add("vroeg", format!("Vroege vogel{n}!"), 2);
            add(
                "vroeg-koffie",
                format!("Goeiemorgen{n}. Eerst koffie, dan de partituur."),
                1,
            );
        }
        8..=11 => {
            add("morgen", format!("Goeiemorgen{n}."), 2);
            add("morgen-fris", "Een frisse ochtend om te oefenen.".to_owned(), 1);
        }
        12..=13 => add(
            "middagpauze",
            "Middagpauze? Eén nummertje kan altijd.".to_owned(),
            2,
        ),
        14..=17 => {
            add("middag", format!("Goeiemiddag{n}."), 2);
            add("middag-oefenen", format!("Tijd voor een oefensessie{n}?"), 1);
        }
        18..=22 => {
            add("avond", format!("Goeienavond{n}."), 2);
            add("avond-repetitie", format!("Avondrepetitie{n}? Daar gaan we."), 1);
            if f.arranger {
                add("avond-schrijven", format!("Weer aan het uitschrijven{n}?"), 1);
            }
        }
        _ => {
            add(
                "slapengaan",
                format!("Nog snel een nummer voor het slapengaan{n}?"),
                2,
            );
            if f.arranger {
                add("laat-transcriberen", format!("Late transcribeersessie{n}."), 2);
            }
        }
    }
    // The day of the week.
    match clock.weekday() {
        0 => add("maandag", "Maandag: nieuwe week, nieuwe maten.".to_owned(), 1),
        4 => add("vrijdag", "Vrijdag! De week afsluiten met muziek.".to_owned(), 1),
        5 | 6 => add("weekend", format!("Weekend en toch oefenen{n}. Chapeau!"), 1),
        _ => {}
    }
    // The user's own history.
    if f.first_visit {
        add("welkom", format!("Welkom bij Maatwerk{n}!"), 12);
        add(
            "welkom-kies",
            format!("Welkom{n}! Kies een nummer en speel mee."),
            8,
        );
    } else if let Some(d) = f.days_away {
        if d >= AWAY_LONG_DAYS {
            add("terug-lang", format!("Lang niet gezien{n}! Welkom terug."), 8);
            add(
                "terug-klaar",
                format!("Welkom terug{n}. Je nummers staan nog klaar."),
                5,
            );
        } else if d >= AWAY_DAYS {
            add("terug", format!("Fijn dat je er weer bent{n}."), 3);
        }
    }
    if let Some(l) = f.loop_often.as_ref().filter(|l| l.times >= LOOP_OFTEN) {
        let (bars, song, k) = (&l.bars, &l.song, l.times);
        add(
            "loop-kan-het",
            format!("Maat {bars} in {song} al {k} keer gehoord. Je kan het."),
            4,
        );
        add(
            "loop-komt-goed",
            format!("Maat {bars} in {song} al {k} keer beluisterd: komt goed!"),
            4,
        );
        add(
            "loop-bijna",
            format!("{k} keer maat {bars} van {song}. Dat zit er bijna in."),
            2,
        );
    }
    if let Some(s) = f.song_often.as_ref().filter(|s| s.minutes >= SONG_OFTEN_MIN) {
        let (t, song) = (duration(s.minutes), &s.song);
        add(
            "nummer-hoor-je",
            format!("Al {t} {song} geoefend. Dat hoor je straks."),
            3,
        );
        add("nummer-knap", format!("{song}: al {t} geoefend. Knap werk."), 2);
    }
    match f.premiere_in {
        Some(0) => add(
            "premiere-vandaag",
            format!("Vandaag is het première. Toi toi toi{n}!"),
            30,
        ),
        Some(1) => add(
            "premiere-morgen",
            "Morgen is het première. Je bent er klaar voor.".to_owned(),
            20,
        ),
        Some(d @ 2..=14) => add(
            "premiere-bijna",
            format!("Nog {d} dagen tot de première. Komt goed!"),
            6,
        ),
        Some(d @ 15..=PREMIERE_DAYS) => add("premiere", format!("Nog {d} dagen tot de première."), 2),
        _ => {}
    }
    if f.new_package {
        if f.arranger {
            add("pakket-klaar", "Er staat een nieuw pakket online.".to_owned(), 3);
        } else {
            add(
                "pakket-nieuw",
                "Er zijn nummers bijgewerkt: kijk even wat er veranderde.".to_owned(),
                4,
            );
        }
    }
    out
}

/// A line for the clock and the facts, never `last` (the previous visit's id) when another fits. `seed` picks
/// among them, weighted (the page's clock in practice).
pub fn choose(clock: &Clock, f: &Facts, last: Option<&str>, seed: u64) -> Greeting {
    let all = candidates(clock, f);
    let fresh: Vec<&Candidate> = all.iter().filter(|c| Some(c.id) != last).collect();
    let pool: Vec<&Candidate> = if fresh.is_empty() {
        all.iter().collect()
    } else {
        fresh
    };
    let total: u64 = pool.iter().map(|c| u64::from(c.weight)).sum();
    let mut pick = mix(seed) % total.max(1);
    for c in &pool {
        if pick < u64::from(c.weight) {
            return Greeting {
                id: c.id.to_owned(),
                text: c.text.clone(),
            };
        }
        pick -= u64::from(c.weight);
    }
    // Unreachable: the time of day always gives a line.
    Greeting {
        id: "hallo".to_owned(),
        text: format!("Hallo{}.", comma_name(f)),
    }
}

/// The desktop's start screen (only its own local data: the clock): one line of the time of day, the arranger's.
pub fn desktop(clock: &Clock) -> String {
    match clock.hour {
        0..=4 => "Late transcribeersessie.",
        5..=11 => "Goeiemorgen.",
        12..=17 => "Goeiemiddag.",
        18..=22 => "Goeienavond.",
        _ => "Nog even uitschrijven voor het slapengaan?",
    }
    .to_owned()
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
    fn the_night_greets_a_late_session_with_the_name() {
        let mut f = lotte();
        let c = candidates(&at(1), &f);
        assert!(c.iter().any(|c| c.text == "Late oefensessie, Lotte."));
        assert!(
            !c.iter().any(|c| c.id == "nacht-transcriberen"),
            "only for who writes the parts"
        );
        f.arranger = true;
        assert!(
            candidates(&at(1), &f)
                .iter()
                .any(|c| c.text == "Late transcribeersessie, Lotte.")
        );
        // Without a name the line still reads well.
        assert!(
            candidates(&at(1), &Facts::default())
                .iter()
                .any(|c| c.text == "Late oefensessie.")
        );
        // Each part of the day has its own lines.
        assert!(ids(&at(7), &f).contains(&"vroeg"));
        assert!(ids(&at(9), &f).contains(&"morgen"));
        assert!(ids(&at(12), &f).contains(&"middagpauze"));
        assert!(ids(&at(15), &f).contains(&"middag"));
        assert!(ids(&at(20), &f).contains(&"avond"));
        assert!(ids(&at(23), &f).contains(&"slapengaan"));
        assert!(ids(&at(20), &f).contains(&"weekend"), "a Saturday");
        assert!(
            !ids(&Clock { day: 15, ..at(20) }, &f).contains(&"weekend"),
            "a Tuesday"
        );
    }

    #[test]
    fn a_loop_played_often_and_a_song_practised_a_lot_are_named() {
        let mut f = lotte();
        f.loop_often = Some(LoopFact {
            song: "Rosanna".into(),
            bars: "24".into(),
            times: 87,
        });
        f.song_often = Some(SongFact {
            song: "Piano Man".into(),
            minutes: 150,
        });
        let texts: Vec<String> = candidates(&at(15), &f).into_iter().map(|c| c.text).collect();
        assert!(texts.contains(&"Maat 24 in Rosanna al 87 keer beluisterd: komt goed!".to_owned()));
        assert!(texts.contains(&"Maat 24 in Rosanna al 87 keer gehoord. Je kan het.".to_owned()));
        assert!(texts.contains(&"Al 2,5 uur Piano Man geoefend. Dat hoor je straks.".to_owned()));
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
    fn the_premiere_the_first_visit_a_long_absence_and_a_new_package() {
        let mut f = lotte();
        f.premiere_in = Some(9);
        assert!(
            candidates(&at(15), &f)
                .iter()
                .any(|c| c.text == "Nog 9 dagen tot de première. Komt goed!")
        );
        f.premiere_in = Some(0);
        assert_eq!(
            choose(&at(15), &f, None, 1).id,
            "premiere-vandaag",
            "outweighs the rest"
        );
        f.premiere_in = Some(PREMIERE_DAYS + 1);
        assert!(!ids(&at(15), &f).iter().any(|i| i.starts_with("premiere")));
        f.premiere_in = Some(-3);
        assert!(
            !ids(&at(15), &f).iter().any(|i| i.starts_with("premiere")),
            "past"
        );
        f.premiere_in = None;
        f.first_visit = true;
        f.days_away = Some(40);
        let ids1 = ids(&at(15), &f);
        assert!(
            ids1.contains(&"welkom") && !ids1.contains(&"terug-lang"),
            "a first visit is no return"
        );
        f.first_visit = false;
        assert!(ids(&at(15), &f).contains(&"terug-lang"));
        f.days_away = Some(5);
        assert!(ids(&at(15), &f).contains(&"terug"));
        f.days_away = Some(1);
        assert!(!ids(&at(15), &f).iter().any(|i| i.starts_with("terug")));
        f.new_package = true;
        assert!(ids(&at(15), &f).contains(&"pakket-nieuw"));
        f.arranger = true;
        assert!(ids(&at(15), &f).contains(&"pakket-klaar"));
    }

    #[test]
    fn never_the_same_line_twice_in_a_row_and_each_seed_picks_one_that_fits() {
        let f = lotte();
        let c = at(20);
        let mut seen = std::collections::BTreeSet::new();
        let mut last: Option<String> = None;
        for seed in 0..200 {
            let g = choose(&c, &f, last.as_deref(), seed);
            assert_ne!(Some(&g.id), last.as_ref(), "seed {seed}");
            assert!(
                candidates(&c, &f)
                    .iter()
                    .any(|x| x.id == g.id && x.text == g.text)
            );
            seen.insert(g.id.clone());
            last = Some(g.id);
        }
        assert!(seen.len() >= 3, "variety: {seen:?}");
        // The only line that fits is allowed again (nothing else to say).
        let one = Candidate {
            id: "middagpauze",
            text: String::new(),
            weight: 1,
        };
        let noon = Clock { day: 15, ..at(12) }; // a Tuesday: no weekday line
        assert_eq!(ids(&noon, &Facts::default()), [one.id]);
        assert_eq!(
            choose(&noon, &Facts::default(), Some("middagpauze"), 7).id,
            "middagpauze"
        );
    }

    #[test]
    fn the_desktop_greets_by_the_clock_only() {
        assert_eq!(desktop(&at(2)), "Late transcribeersessie.");
        assert_eq!(desktop(&at(20)), "Goeienavond.");
    }
}
