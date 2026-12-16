//! Links to a song and a bar (web extras phase D, `docs/agents/web-d.md`): `?nummer=<song key>&maat=63` or
//! `maat=63-66` (a loop over those bars), optional `snelheid=80`, `stil=<role,role>`, `solo=<role>`,
//! `show=<id>`. A query string, not a hash: the login redirect keeps it. Pure (parsing and making links);
//! applying one is the controller's (`Controller::web_apply_link`).
//!
//! Bars are the numbers the band sees (the score numbers or the ruler's), with an optional pass (`44'2`), as the
//! command field reads them (`mw_core::cmdbar`). Roles are the track roles in Dutch (`zang`, `drums`, `bas`, `gitaar`,
//! `piano`, `rest`, `origineel`) or as the project names them (`vocals`, `guitar`, …, or a stems folder's own role).

use mw_core::mixer::TrackRole;

/// The query keys of a link (the page drops them from its address once read, so a reload does not apply the
/// link again).
pub const KEYS: [&str; 5] = ["nummer", "maat", "snelheid", "stil", "solo"];

/// The query key that opens the report dialog on start (`?melden=probleem` or `?melden=idee`): the server's
/// pages and the help page link there from their bar (DESIGN "Changes after 0.7.3: one top bar"). Dropped from
/// the page's address once read, like [`KEYS`].
pub const MELDEN: &str = "melden";

/// The report dialog a page's query asks for ([`MELDEN`]); `None` without one (or with another value).
pub fn melden(pairs: &[(String, String)]) -> Option<crate::ui::melding::Kind> {
    (pairs.iter())
        .rev()
        .find(|(k, _)| k == MELDEN)
        .and_then(|(_, v)| crate::ui::melding::Kind::from_soort(v))
}

/// The page's query once a link or [`MELDEN`] was read (the page drops them from its address, so a reload does not
/// apply them again): the other pairs (`show` and the test keys stay), or `None` when there was nothing to drop.
pub fn without_link_keys(pairs: &[(String, String)]) -> Option<Vec<(String, String)>> {
    let dropped = |k: &str| KEYS.contains(&k) || k == MELDEN;
    if !pairs.iter().any(|(k, _)| k == "nummer" || k == MELDEN) {
        return None;
    }
    Some((pairs.iter()).filter(|(k, _)| !dropped(k)).cloned().collect())
}

/// A parsed link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The show (`show=`; `None`: the page's own).
    pub show: Option<String>,
    /// The song's key.
    pub song: String,
    /// The bar or bar range as typed in the command field ("63", "63-66", "44'2").
    pub bars: Option<String>,
    /// Speed in percent.
    pub speed: Option<u32>,
    /// Roles to mute (`stil=`); with `solo`, every track's mute and solo are set as the link says.
    pub mute: Vec<String>,
    /// The role to solo.
    pub solo: Option<String>,
}

impl Link {
    /// The link in a page's query pairs (decoded); `None` without `nummer`; `Err` (Dutch) for a link that is not
    /// one (a bar that is not a number, a speed out of range).
    pub fn from_pairs(pairs: &[(String, String)]) -> Option<Result<Link, String>> {
        let get = |k: &str| {
            (pairs.iter())
                .rev()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.trim().to_owned())
        };
        let song = get("nummer")?;
        Some(Self::parse(get, song))
    }

    fn parse(get: impl Fn(&str) -> Option<String>, song: String) -> Result<Link, String> {
        if song.is_empty() {
            return Err("deze link noemt geen nummer".to_owned());
        }
        let bars = get("maat").filter(|b| !b.is_empty());
        if let Some(b) = &bars
            && !valid_bars(b)
        {
            return Err(format!("“{b}” is geen maat (bv. maat=63 of maat=63-66)"));
        }
        let speed = match get("snelheid").filter(|s| !s.is_empty()) {
            None => None,
            Some(s) => {
                let p: f64 = (s.trim_end_matches('%').trim().replace(',', "."))
                    .parse()
                    .map_err(|_| format!("“{s}” is geen snelheid (bv. snelheid=80)"))?;
                let (lo, hi) = mw_core::project::SPEED_RANGE;
                if !(lo * 100.0 - 1e-9..=hi * 100.0 + 1e-9).contains(&p) {
                    return Err(format!(
                        "snelheid {s} % kan niet (van {:.0} tot {:.0} %)",
                        lo * 100.0,
                        hi * 100.0
                    ));
                }
                Some(p.round() as u32)
            }
        };
        let list = |k: &str| -> Vec<String> {
            get(k)
                .map(|v| {
                    v.split(',')
                        .map(|r| r.trim().to_lowercase())
                        .filter(|r| !r.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        Ok(Link {
            show: get("show").filter(|s| !s.is_empty()),
            song,
            bars: bars.map(|b| b.replace(['–', '—'], "-")),
            speed,
            mute: list("stil"),
            solo: list("solo").into_iter().next(),
        })
    }

    /// Sets the mix (`stil` or `solo` given).
    pub fn sets_mix(&self) -> bool {
        !self.mute.is_empty() || self.solo.is_some()
    }

    /// The query string (without `?`), the keys in a fixed order.
    pub fn query(&self) -> String {
        let mut parts = Vec::new();
        if let Some(s) = &self.show {
            parts.push(format!("show={}", encode(s)));
        }
        parts.push(format!("nummer={}", encode(&self.song)));
        if let Some(b) = &self.bars {
            parts.push(format!("maat={}", encode(b)));
        }
        if let Some(s) = self.speed {
            parts.push(format!("snelheid={s}"));
        }
        if !self.mute.is_empty() {
            let m: Vec<String> = self.mute.iter().map(|r| encode(r)).collect();
            parts.push(format!("stil={}", m.join(",")));
        }
        if let Some(s) = &self.solo {
            parts.push(format!("solo={}", encode(s)));
        }
        parts.join("&")
    }
}

/// "63", "63-66", "44'2", "44'2-47'2" (and an en dash).
fn valid_bars(s: &str) -> bool {
    let one = |p: &str| {
        let mut it = p.splitn(2, '\'');
        let bar = it.next().unwrap_or("");
        let pass_ok = it
            .next()
            .is_none_or(|x| !x.is_empty() && x.len() <= 3 && x.bytes().all(|b| b.is_ascii_digit()));
        !bar.is_empty() && bar.len() <= 5 && bar.bytes().all(|b| b.is_ascii_digit()) && pass_ok
    };
    let s = s.replace(['–', '—'], "-");
    match s.split_once('-') {
        Some((a, b)) => one(a) && one(b),
        None => one(&s),
    }
}

/// A role's name in a link: Dutch for the stems everybody knows, else the project's own.
pub fn role_name(role: &TrackRole) -> String {
    match role {
        TrackRole::Extra(s) => s.to_lowercase(),
        r => r.label().to_lowercase(),
    }
}

/// Whether `name` (from a link) names `role`: its Dutch label or the project's name, any case.
pub fn names_role(name: &str, role: &TrackRole) -> bool {
    let n = name.trim().to_lowercase();
    n == role.as_str().to_lowercase() || n == role.label().to_lowercase()
}

/// Percent-encodes a query value as `encodeURIComponent` does.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_keeps_what_is_not_a_link() {
        let kv = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        // Nothing to drop: the address stays as it is.
        assert_eq!(without_link_keys(&kv(&[("show", "x"), ("debug", "1")])), None);
        // `melden` goes, also with a value that is none; `show` and the test keys stay.
        assert_eq!(
            without_link_keys(&kv(&[("show", "x"), ("melden", "probleem"), ("debug", "1")])),
            Some(kv(&[("show", "x"), ("debug", "1")]))
        );
        assert_eq!(
            without_link_keys(&kv(&[("melden", "%%rommel"), ("ram", "0"), ("sw", "0")])),
            Some(kv(&[("ram", "0"), ("sw", "0")]))
        );
        // A song link: all its keys go, a `melden` with it too.
        assert_eq!(
            without_link_keys(&kv(&[
                ("nummer", "rosanna"),
                ("maat", "12-16"),
                ("snelheid", "80"),
                ("stil", "zang"),
                ("solo", "bas"),
                ("melden", "idee"),
                ("show", "revue"),
                ("auto", "1"),
            ])),
            Some(kv(&[("show", "revue"), ("auto", "1")]))
        );
        // A key alone (no value) is a key too.
        assert_eq!(without_link_keys(&kv(&[("melden", "")])), Some(vec![]));
    }

    fn pairs(q: &str) -> Vec<(String, String)> {
        q.split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    }

    #[test]
    fn a_link_with_everything() {
        let l = Link::from_pairs(&pairs(
            "show=revue&nummer=rosanna&maat=63-66&snelheid=80&stil=Zang, bas&solo=drums",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            l,
            Link {
                show: Some("revue".into()),
                song: "rosanna".into(),
                bars: Some("63-66".into()),
                speed: Some(80),
                mute: vec!["zang".into(), "bas".into()],
                solo: Some("drums".into()),
            }
        );
        assert!(l.sets_mix());
        assert_eq!(
            l.query(),
            "show=revue&nummer=rosanna&maat=63-66&snelheid=80&stil=zang,bas&solo=drums"
        );
        // Read back: the same link.
        assert_eq!(Link::from_pairs(&pairs(&l.query())).unwrap().unwrap(), l);
    }

    #[test]
    fn only_a_song_and_a_bar_and_no_link_at_all() {
        let l = Link::from_pairs(&pairs("nummer=trage-wals&maat=24"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (l.bars.as_deref(), l.speed, l.sets_mix()),
            (Some("24"), None, false)
        );
        assert_eq!(l.query(), "nummer=trage-wals&maat=24");
        assert!(Link::from_pairs(&pairs("debug=1&ring=2048")).is_none(), "no link");
        let l = Link::from_pairs(&pairs("nummer=x&maat=44'2–47'2&snelheid=72,5%"))
            .unwrap()
            .unwrap();
        assert_eq!((l.bars.as_deref(), l.speed), (Some("44'2-47'2"), Some(73)));
    }

    #[test]
    fn bad_links_say_why() {
        let err = |q: &str| Link::from_pairs(&pairs(q)).unwrap().unwrap_err();
        assert!(err("nummer=").contains("geen nummer"));
        assert!(err("nummer=x&maat=refrein").contains("geen maat"));
        assert!(err("nummer=x&maat=63-").contains("geen maat"));
        assert!(err("nummer=x&maat=-3").contains("geen maat"));
        assert!(err("nummer=x&snelheid=snel").contains("geen snelheid"));
        assert!(err("nummer=x&snelheid=500").contains("kan niet"));
    }

    #[test]
    fn roles_by_their_dutch_or_project_names() {
        assert!(names_role("zang", &TrackRole::Vocals));
        assert!(names_role("Vocals", &TrackRole::Vocals));
        assert!(names_role("bas", &TrackRole::Bass));
        assert!(!names_role("bas", &TrackRole::Drums));
        assert!(names_role("piano", &TrackRole::Extra("Piano".into())));
        assert_eq!(role_name(&TrackRole::Vocals), "zang");
        assert_eq!(role_name(&TrackRole::Other), "rest");
        // 0.7.0's six stems: guitar and piano in Dutch too.
        assert_eq!(role_name(&TrackRole::Guitar), "gitaar");
        assert_eq!(role_name(&TrackRole::Piano), "piano");
        assert!(names_role("gitaar", &TrackRole::Guitar));
        assert!(names_role("Guitar", &TrackRole::Guitar));
        assert!(names_role("piano", &TrackRole::Piano));
        assert!(!names_role("gitaar", &TrackRole::Other));
        assert_eq!(
            role_name(&TrackRole::Extra("Electric Guitar".into())),
            "electric guitar"
        );
        assert_eq!(encode("electric guitar"), "electric%20guitar");
        assert_eq!(encode("44'2-47'2"), "44'2-47'2");
    }
}
