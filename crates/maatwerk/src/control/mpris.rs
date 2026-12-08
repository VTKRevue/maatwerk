//! Media keys (DESIGN §8, SPEC B3): Maatwerk as an MPRIS player (`org.mpris.MediaPlayer2` and `.Player`) on the
//! session bus, so the laptop's media keys reach it while MuseScore has the focus (phase 0b: GNOME sends them to
//! the player that was active last).
//!
//! | MPRIS | Maatwerk |
//! |---|---|
//! | `PlayPause` | `transport.play_pause` (Space) |
//! | `Play` / `Pause`, `Stop` | play when paused / pause |
//! | `Next` | `loop.shift_next`: the loop one bar forward |
//! | `Previous` | `transport.restart`: back to the start of the loop (Enter) |
//!
//! Properties: `CanPlay`, `CanPause`, `CanGoNext`, `CanGoPrevious`, `CanControl` (GNOME ignores the keys
//! without them), a live `PlaybackStatus`, and `Metadata` (`xesam:title` = the song; the bar at the playhead
//! as `xesam:comment` and as `xesam:artist`, which GNOME's media control shows under the title).
//!
//! The D-Bus side runs on its own thread (`maatwerk-mpris`, zbus on its own executor). Method calls become
//! [`Request`]s in the UI thread's queue ([`Requests`]); the UI publishes a [`PlayerStatus`] every frame
//! ([`Mpris::publish`]: a compare under a mutex, nothing else), and the thread sends `PropertiesChanged` only
//! when it changed. Without a session bus, [`Mpris::state`] says why and nothing else happens.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mw_core::command::TransportCmd;
use mw_core::{Action, Command};
use zbus::object_server::SignalEmitter;
use zbus::{ObjectPath, OwnedVariant, Variant};

use super::{Bus, Request, Requests};

/// Our well-known name; a second one (should another instance hold it) gets `.instance<pid>`, as MPRIS asks.
pub const BUS_NAME: &str = "org.mpris.MediaPlayer2.maatwerk";
/// The MPRIS object path.
pub const PATH: &str = "/org/mpris/MediaPlayer2";
/// `mpris:trackid` of the open song.
const TRACK_ID: &str = "/be/revue/Maatwerk/track/1";
/// `mpris:trackid` without a song (MPRIS' "no track" path).
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// What the media widget shows; built by the UI thread every frame.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerStatus {
    /// Playback runs.
    pub playing: bool,
    /// The song's title; `None` = nothing open.
    pub title: Option<String>,
    /// The bar at the playhead ("maat 63"); `None` outside the grid.
    pub bar: Option<String>,
}

/// How the player is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum MprisState {
    /// Connecting.
    Starting,
    /// Registered under this name.
    Active(String),
    /// No session bus or no name: the media keys do nothing (Dutch reason).
    Unavailable(String),
}

#[derive(Debug)]
struct Shared {
    status: Mutex<PlayerStatus>,
    state: Mutex<MprisState>,
}

impl Shared {
    fn set_state(&self, s: MprisState) {
        if let Ok(mut g) = self.state.lock() {
            *g = s;
        }
    }
}

/// The MPRIS player of the main window. Dropping it ends the thread and leaves the bus.
#[derive(Debug)]
pub struct Mpris {
    shared: Arc<Shared>,
    /// "The status changed" (capacity 1: one pending wake is enough). Dropped = stop.
    wake: async_channel::Sender<()>,
}

impl Mpris {
    /// Starts the player thread on `bus` under `name`; never blocks.
    pub fn start(bus: Bus, name: &str, tx: Requests) -> Mpris {
        let shared = Arc::new(Shared {
            status: Mutex::new(PlayerStatus::default()),
            state: Mutex::new(MprisState::Starting),
        });
        let (wake, woken) = async_channel::bounded(1);
        let (sh, name) = (shared.clone(), name.to_owned());
        let spawned = std::thread::Builder::new()
            .name("maatwerk-mpris".into())
            .spawn(move || zbus::block_on(serve(bus, name, tx, sh, woken)));
        if let Err(e) = spawned {
            shared.set_state(MprisState::Unavailable(format!("geen thread: {e}")));
        }
        Mpris { shared, wake }
    }

    /// Publishes the status (UI thread, every frame): the thread is woken only when it changed.
    pub fn publish(&self, status: PlayerStatus) {
        let Ok(mut g) = self.shared.status.lock() else {
            return;
        };
        if *g != status {
            *g = status;
            let _ = self.wake.try_send(());
        }
    }

    /// How the player is doing.
    pub fn state(&self) -> MprisState {
        self.shared
            .state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(MprisState::Starting)
    }
}

/// The `org.mpris.MediaPlayer2` interface.
struct Root;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {}
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> String {
        "Maatwerk".into()
    }
    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        crate::ui::APP_ID.into()
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

/// The `org.mpris.MediaPlayer2.Player` interface.
struct Player {
    tx: Requests,
    /// The status as last published (what the properties say).
    status: PlayerStatus,
}

impl Player {
    fn send(&self, req: Request) {
        if !self.tx.send(req) {
            tracing::debug!("MPRIS: het hoofdvenster is weg");
        }
    }
}

fn variant<'a>(v: impl Into<Variant<'a>>) -> Option<OwnedVariant> {
    OwnedVariant::try_from(v.into()).ok()
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn play_pause(&self) {
        self.send(Request::Action(Action::PlayPause));
    }
    fn play(&self) {
        // Like Space from a pause (the start point is set), and nothing while playing.
        if !self.status.playing {
            self.send(Request::Action(Action::PlayPause));
        }
    }
    fn pause(&self) {
        self.send(Request::Cmd(Box::new(Command::Transport(TransportCmd::Pause))));
    }
    fn stop(&self) {
        self.pause();
    }
    fn next(&self) {
        self.send(Request::Action(Action::LoopShiftNext));
    }
    fn previous(&self) {
        self.send(Request::Action(Action::Restart));
    }
    fn seek(&self, _offset: i64) {}
    fn set_position(&self, _track: ObjectPath<'_>, _position: i64) {}
    fn open_uri(&self, _uri: String) {}

    #[zbus(property)]
    fn playback_status(&self) -> String {
        match (&self.status.title, self.status.playing) {
            (None, _) => "Stopped",
            (Some(_), true) => "Playing",
            (Some(_), false) => "Paused",
        }
        .into()
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn position(&self) -> i64 {
        0
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedVariant> {
        let mut m = HashMap::new();
        let track = if self.status.title.is_some() {
            TRACK_ID
        } else {
            NO_TRACK
        };
        let mut put = |k: &str, v: Option<OwnedVariant>| {
            if let Some(v) = v {
                m.insert(k.to_owned(), v);
            }
        };
        put(
            "mpris:trackid",
            variant(ObjectPath::from_static_str_unchecked(track)),
        );
        if let Some(t) = &self.status.title {
            put("xesam:title", variant(t.clone()));
        }
        if let Some(b) = &self.status.bar {
            put("xesam:comment", variant(vec![b.clone()]));
            put("xesam:artist", variant(vec![b.clone()]));
        }
        m
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

async fn connect(bus: &Bus, name: &str, tx: &Requests) -> zbus::Result<zbus::Connection> {
    // Never take the name from another player, nor let one take it from us (zbus' default does both).
    bus.builder()
        .name(name.to_owned())
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .serve_at(PATH, Root)
        .serve_at(
            PATH,
            Player {
                tx: tx.clone(),
                status: PlayerStatus::default(),
            },
        )
        .build()
        .await
}

/// The player thread: connect, then pass status changes on until the [`Mpris`] is dropped.
async fn serve(
    bus: Bus,
    name: String,
    tx: Requests,
    shared: Arc<Shared>,
    woken: async_channel::Receiver<()>,
) {
    let second = format!("{name}.instance{}", std::process::id());
    let conn = match connect(&bus, &name, &tx).await {
        Ok(c) => Ok((c, name)),
        Err(zbus::Error::NameTaken) => connect(&bus, &second, &tx).await.map(|c| (c, second)),
        Err(e) => Err(e),
    };
    let (conn, name) = match conn {
        Ok(c) => c,
        Err(e) => {
            tracing::info!("MPRIS niet beschikbaar (mediatoetsen werken niet): {e}");
            shared.set_state(MprisState::Unavailable(format!("geen sessiebus of naam: {e}")));
            return;
        }
    };
    let iface = match conn.object_server().interface::<_, Player>(PATH).await {
        Ok(i) => i,
        Err(e) => {
            shared.set_state(MprisState::Unavailable(e.to_string()));
            return;
        }
    };
    tracing::info!("MPRIS-speler {name} actief");
    shared.set_state(MprisState::Active(name));
    while woken.recv().await.is_ok() {
        let Ok(now) = shared.status.lock().map(|g| g.clone()) else {
            break;
        };
        let mut p = iface.get_mut().await;
        let old = std::mem::replace(&mut p.status, now);
        let em: &SignalEmitter<'_> = iface.signal_emitter();
        if old.playing != p.status.playing || old.title.is_some() != p.status.title.is_some() {
            let _ = p.playback_status_changed(em).await;
        }
        if old.title != p.status.title || old.bar != p.status.bar {
            let _ = p.metadata_changed(em).await;
        }
    }
    drop(conn);
}

#[cfg(test)]
mod tests;
