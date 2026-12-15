//! Following a link to a song and a bar (web extras phase D, [`crate::web::link`]): the link skips the start
//! screen and opens its song at its bar (or loops its bars); its speed, mutes and solo are set **for now**
//! ([`LinkOverride`]): the top shows "Deze link zette: zang gedempt, 80 % — Terugzetten", and what is saved into
//! the user's copy keeps the user's own settings ([`Controller::to_save`]) until the user changes that setting
//! themselves (then it is theirs) or presses Terugzetten (back to their own). A bad link (no such song, a bar
//! that is not a number) opens the start screen with a short notice; a bar the song does not have opens the song
//! where the user was, with a notice.

use mw_core::cmdbar::{self, Resolved};
use mw_core::mixer::{Part, TrackId};
use mw_core::project::Project;
use mw_core::state::clamp_speed;

use super::Controller;
use crate::web::link::{Link, names_role, role_name};

/// A link's settings in force for now, with the user's own to put back.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkOverride {
    /// The user's own speed, while the link's is in force.
    pub own_speed: Option<f64>,
    /// The link's speed.
    pub link_speed: f64,
    /// The user's own mute and solo per track, while the link's are in force.
    pub own_mix: Option<Vec<MuteSolo>>,
    /// The link's mute and solo per track.
    pub link_mix: Vec<MuteSolo>,
}

/// Mute and solo of a track, and of its parts' sub-strips (0.7.0; a link clears those: it names strips only).
#[derive(Debug, Clone, PartialEq)]
pub struct MuteSolo {
    pub id: TrackId,
    pub mute: bool,
    pub solo: bool,
    /// `(mute, solo)` of lead and backing, when the track has a split.
    pub parts: Option<[(bool, bool); 2]>,
}

/// Mute and solo of every track.
fn mix_of(p: &Project) -> Vec<MuteSolo> {
    (p.tracks.iter())
        .map(|t| MuteSolo {
            id: t.id.clone(),
            mute: t.mute,
            solo: t.solo,
            parts: (t.parts.as_ref()).map(|p| Part::ALL.map(|x| (p.get(x).mute, p.get(x).solo))),
        })
        .collect()
}

/// Puts `mix` (from [`mix_of`]) back on the tracks of `p`.
fn set_mix(p: &mut Project, mix: &[MuteSolo]) {
    for t in &mut p.tracks {
        let Some(m) = mix.iter().find(|m| m.id == t.id) else {
            continue;
        };
        t.mute = m.mute;
        t.solo = m.solo;
        if let (Some(parts), Some(ms)) = (t.parts.as_mut(), m.parts) {
            for (x, (mute, solo)) in Part::ALL.into_iter().zip(ms) {
                let pm = parts.get_mut(x);
                (pm.mute, pm.solo) = (mute, solo);
            }
        }
    }
}

/// "zang", "zang en bas", "zang, bas en drums".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} en {last}", rest.join(", ")),
    }
}

impl Controller {
    /// The link read from the page when the app started (`Err`: what is wrong with it, Dutch).
    pub fn web_set_link(&mut self, link: Option<Result<Link, String>>) {
        if let Some(w) = self.web.as_mut() {
            w.link = link;
        }
    }

    /// The show arrived: a link waiting for it opens its song (no start screen); a bad one leaves a notice for the
    /// start screen. `true` when a song was asked for.
    pub(super) fn web_follow_link(&mut self) -> bool {
        let Some(link) = self.web.as_mut().and_then(|w| w.link.take()) else {
            return false;
        };
        let link = match link {
            Ok(l) => l,
            Err(e) => {
                self.info(format!("Deze link klopt niet: {e}."));
                return false;
            }
        };
        let known = self
            .show
            .as_ref()
            .is_some_and(|o| o.show.song(&link.song).is_some());
        let other_show =
            (link.show.as_ref()).is_some_and(|s| self.show.as_ref().is_some_and(|o| &o.show.id != s));
        if !known || other_show {
            self.info(if other_show {
                "Deze link wijst naar een show die hier niet staat.".to_owned()
            } else {
                format!(
                    "Deze link wijst naar een nummer dat niet in deze show staat ({}).",
                    link.song
                )
            });
            return false;
        }
        let key = link.song.clone();
        if let Some(w) = self.web.as_mut() {
            w.link_song = Some(link);
        }
        self.open_show_song(&key);
        true
    }

    /// After a song was installed: the link that asked for it is applied. A link waits for one song only: another
    /// song installed first drops it (review fix 1: it never comes back later).
    pub(super) fn web_link_installed(&mut self, song_key: &str) {
        let Some(w) = self.web.as_mut() else { return };
        w.link_override = None;
        if let Some(link) = w.link_song.take().filter(|l| l.song == song_key) {
            self.web_apply_link(&link);
        }
    }

    /// Applies `link` to the open song: its bar or loop (as the command field would), then its speed and mix for
    /// now.
    pub fn web_apply_link(&mut self, link: &Link) {
        if let Some(bars) = &link.bars {
            let resolved = cmdbar::parse(bars).map_err(|e| e.to_string()).and_then(|ast| {
                cmdbar::resolve(&ast, &self.state, self.playhead(), None)
                    .map(|(r, _)| r)
                    .map_err(|e| e.to_string())
            });
            match resolved {
                Ok(r @ (Resolved::Seek { .. } | Resolved::Loop { .. })) => {
                    for c in r.commands() {
                        if let Err(e) = self.execute(c) {
                            self.error(e);
                        }
                    }
                }
                Ok(_) | Err(_) => {
                    let title = self.session.as_ref().map(|s| s.title.clone()).unwrap_or_default();
                    self.info(format!(
                        "Deze link wijst naar maat {bars}, maar die heeft {title} niet; het nummer staat waar je was."
                    ));
                }
            }
        }
        let own_mix = mix_of(&self.state.project);
        let own_speed = self.state.project.playback.speed;
        let mut o = LinkOverride {
            own_speed: None,
            link_speed: own_speed,
            own_mix: None,
            link_mix: own_mix.clone(),
        };
        if let Some(p) = link.speed {
            let s = clamp_speed(f64::from(p) / 100.0);
            if (s - own_speed).abs() > 1e-9 {
                self.state.project.playback.speed = s;
                o.own_speed = Some(own_speed);
                o.link_speed = s;
            }
        }
        if link.sets_mix() {
            let names =
                |list: &[String], role: &mw_core::mixer::TrackRole| list.iter().any(|n| names_role(n, role));
            let solo: Vec<String> = link.solo.iter().cloned().collect();
            let matched = (self.state.project.tracks.iter())
                .any(|t| names(&link.mute, &t.role) || names(&solo, &t.role));
            if matched {
                // The link names strips: the parts' own mutes and solos are cleared (and put back with the rest).
                for t in &mut self.state.project.tracks {
                    t.mute = names(&link.mute, &t.role);
                    t.solo = names(&solo, &t.role);
                    if let Some(p) = t.parts.as_mut() {
                        for x in Part::ALL {
                            let pm = p.get_mut(x);
                            (pm.mute, pm.solo) = (false, false);
                        }
                    }
                }
                let link_mix = mix_of(&self.state.project);
                if link_mix != own_mix {
                    o.own_mix = Some(own_mix);
                    o.link_mix = link_mix;
                }
            }
        }
        if o.own_speed.is_none() && o.own_mix.is_none() {
            return;
        }
        if let Some(w) = self.web.as_mut() {
            w.link_override = Some(o);
        }
        // Not a change of the user's: the next comparison starts from here.
        self.prev_project = Some(self.state.project.clone());
        self.sync();
    }

    /// The link's settings in force now (Dutch, for the notice): "zang gedempt, drums solo, 80 %"; `None` when
    /// none (any more).
    pub fn web_link_notice(&self) -> Option<String> {
        let o = self.web.as_ref()?.link_override.as_ref()?;
        let mut parts = Vec::new();
        if o.own_mix.is_some() {
            let label = |id: &TrackId| {
                (self.state.project.tracks.iter())
                    .find(|t| &t.id == id)
                    .map(|t| role_name(&t.role))
                    .unwrap_or_default()
            };
            let muted: Vec<String> = (o.link_mix.iter())
                .filter(|m| m.mute)
                .map(|m| label(&m.id))
                .collect();
            let solo: Vec<String> = (o.link_mix.iter())
                .filter(|m| m.solo)
                .map(|m| label(&m.id))
                .collect();
            if !muted.is_empty() {
                parts.push(format!("{} gedempt", and_list(&muted)));
            }
            if !solo.is_empty() {
                parts.push(format!("{} solo", and_list(&solo)));
            }
            if muted.is_empty() && solo.is_empty() {
                parts.push("alle sporen aan".to_owned());
            }
        }
        if o.own_speed.is_some() {
            parts.push(format!("{:.0} %", o.link_speed * 100.0));
        }
        Some(parts.join(", "))
    }

    /// Terugzetten: the user's own speed and mix again; the notice goes.
    pub fn web_link_restore(&mut self) {
        let Some(o) = self.web.as_mut().and_then(|w| w.link_override.take()) else {
            return;
        };
        if let Some(s) = o.own_speed {
            self.state.project.playback.speed = s;
        }
        if let Some(mix) = &o.own_mix {
            set_mix(&mut self.state.project, mix);
        }
        self.prev_project = Some(self.state.project.clone());
        self.sync();
    }

    /// After a change: a setting the user changed themselves is theirs from now on (the link's part for it ends).
    pub(super) fn web_link_settle(&mut self) {
        let speed = self.state.project.playback.speed;
        let mix = mix_of(&self.state.project);
        let Some(w) = self.web.as_mut() else { return };
        let Some(o) = w.link_override.as_mut() else { return };
        if o.own_speed.is_some() && (speed - o.link_speed).abs() > 1e-9 {
            o.own_speed = None;
        }
        if o.own_mix.is_some() && mix != o.link_mix {
            o.own_mix = None;
        }
        if o.own_speed.is_none() && o.own_mix.is_none() {
            w.link_override = None;
        }
    }

    /// The project as it is saved: the open one, with the user's own speed and mix while a link's are in force.
    pub(super) fn to_save(&self) -> Project {
        let mut p = self.state.project.clone();
        let Some(o) = self.web.as_ref().and_then(|w| w.link_override.as_ref()) else {
            return p;
        };
        if let Some(s) = o.own_speed {
            p.playback.speed = s;
        }
        if let Some(mix) = &o.own_mix {
            set_mix(&mut p, mix);
        }
        p
    }

    /// The open song was replaced by another device's version ([`Controller::web_reload_due`]): that version is
    /// the user's own now; the link's settings stay in force over it.
    pub(super) fn web_link_rebase(&mut self, project: &mut Project) {
        let Some(o) = self.web.as_mut().and_then(|w| w.link_override.as_mut()) else {
            return;
        };
        if o.own_speed.is_some() {
            o.own_speed = Some(project.playback.speed);
            project.playback.speed = o.link_speed;
        }
        if o.own_mix.is_some() {
            o.own_mix = Some(mix_of(project));
            set_mix(project, &o.link_mix);
        }
    }
}
