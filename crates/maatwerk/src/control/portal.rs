//! Global shortcuts (DESIGN §8, SPEC B3) over the XDG GlobalShortcuts portal: a few actions that also work while
//! MuseScore has the focus. GNOME asks the user once, in its own dialog, to confirm or change the keys
//! ([`SHORTCUTS`] are only proposals); later starts bind silently. Phase 0b proved it on the laptop with app id
//! `be.revue.Maatwerk` and its installed `.desktop` file.
//!
//! The portal runs on its own thread (`maatwerk-portal`, ashpd). An activation becomes a [`Request::Action`] in
//! the UI thread's queue ([`Requests`]), exactly like the key in the main window. The UI reads the status
//! ([`GlobalKeys::status`]) and asks for things ([`GlobalKeys::bind`], [`GlobalKeys::change`],
//! [`GlobalKeys::release`]); nothing here ever blocks it. Without a portal (X11 without it, no session bus, an
//! old GNOME) the status says so and nothing else happens. A failed request leaves the status as it was; its
//! reason waits in [`GlobalKeys::take_failure`].

use std::pin::pin;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use futures_util::future::{Either, select};
use mw_core::Action;

use super::{Bus, Request, Requests};

/// One global shortcut: portal id, action, proposed trigger (XDG shortcut syntax: modifiers + keysym name).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobalShortcut {
    /// Portal id (stable: GNOME remembers the user's keys under it).
    pub id: &'static str,
    /// What it does (the same action as the key in the main window).
    pub action: Action,
    /// The proposed trigger, e.g. `CTRL+ALT+P`.
    pub preferred: &'static str,
}

/// The global shortcuts with their proposed keys, all Ctrl+Alt: P play, Enter back to the loop start, [ ] the
/// loop a bar back/forward, comma/period 5 % slower/faster (the `<` `>` keys), J the loop on/off, K the click.
/// None of them is a GNOME default (its Ctrl+Alt keys are the arrows, Delete, T and Tab) or a MuseScore 4.7
/// shortcut (Ctrl+Alt with digits, B, L, −, arrows, Shift+[ ]).
pub const SHORTCUTS: [GlobalShortcut; 8] = [
    GlobalShortcut {
        id: "play-pause",
        action: Action::PlayPause,
        preferred: "CTRL+ALT+P",
    },
    GlobalShortcut {
        id: "loop-restart",
        action: Action::Restart,
        preferred: "CTRL+ALT+Return",
    },
    GlobalShortcut {
        id: "loop-shift-prev",
        action: Action::LoopShiftPrev,
        preferred: "CTRL+ALT+bracketleft",
    },
    GlobalShortcut {
        id: "loop-shift-next",
        action: Action::LoopShiftNext,
        preferred: "CTRL+ALT+bracketright",
    },
    GlobalShortcut {
        id: "speed-down",
        action: Action::SpeedDown,
        preferred: "CTRL+ALT+comma",
    },
    GlobalShortcut {
        id: "speed-up",
        action: Action::SpeedUp,
        preferred: "CTRL+ALT+period",
    },
    GlobalShortcut {
        id: "loop-toggle",
        action: Action::LoopToggle,
        preferred: "CTRL+ALT+J",
    },
    GlobalShortcut {
        id: "click-toggle",
        action: Action::ClickToggle,
        preferred: "CTRL+ALT+K",
    },
];

impl GlobalShortcut {
    /// The description GNOME shows in its dialog: "Maatwerk: Afspelen / pauze".
    pub fn description(&self) -> String {
        format!("Maatwerk: {}", self.action.label())
    }
}

/// The request of an activated shortcut (`None` for an id we do not know).
pub fn request_of(id: &str) -> Option<Request> {
    SHORTCUTS
        .iter()
        .find(|s| s.id == id)
        .map(|s| Request::Action(s.action))
}

/// `CTRL+ALT+bracketleft` → `Ctrl + Alt + [` (how the overlay writes keys).
pub fn trigger_text(trigger: &str) -> String {
    trigger
        .split('+')
        .map(|p| match p.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" => "Ctrl".to_owned(),
            "ALT" => "Alt".to_owned(),
            "SHIFT" => "Shift".to_owned(),
            "LOGO" | "SUPER" => "Super".to_owned(),
            _ => match p {
                "bracketleft" => "[".to_owned(),
                "bracketright" => "]".to_owned(),
                "comma" => ",".to_owned(),
                "period" => ".".to_owned(),
                "minus" => "−".to_owned(),
                "equal" => "=".to_owned(),
                "Return" => "Enter".to_owned(),
                k if k.chars().count() == 1 => k.to_uppercase(),
                k => k.to_owned(),
            },
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// A shortcut as the portal bound it.
#[derive(Debug, Clone, PartialEq)]
pub struct Bound {
    /// Portal id ([`GlobalShortcut::id`]).
    pub id: String,
    /// The key as GNOME describes it (the user may have chosen another one); empty = no key.
    pub trigger: String,
}

/// Where the global shortcuts stand.
#[derive(Debug, Clone, PartialEq)]
pub enum KeysStatus {
    /// No portal (or no GlobalShortcuts in it): nothing happens (reason, for the log and the diagnostics).
    Unavailable(String),
    /// Not bound (not asked, released, or the portal is still being looked for): the keys are proposals.
    Ready,
    /// Bound, as the user confirmed or changed them: they work everywhere.
    Active(Vec<Bound>),
    /// The user cancelled GNOME's dialog.
    Refused,
}

impl KeysStatus {
    /// The key of `s` as shown, and whether it is bound: as bound ("—" for none), else the proposal.
    pub fn key_of(&self, s: &GlobalShortcut) -> (String, bool) {
        let bound = match self {
            KeysStatus::Active(b) => b.iter().find(|b| b.id == s.id),
            _ => None,
        };
        match bound {
            Some(b) if !b.trigger.is_empty() => (b.trigger.clone(), true),
            Some(_) => ("—".to_owned(), true),
            None => (trigger_text(s.preferred), false),
        }
    }

    /// One Dutch line on where things stand.
    pub fn status_text(&self) -> String {
        match self {
            KeysStatus::Unavailable(_) => {
                "Niet beschikbaar op dit bureaublad (geen GlobalShortcuts-portal).".to_owned()
            }
            KeysStatus::Ready => "Niet actief: de toetsen hieronder zijn een voorstel.".to_owned(),
            KeysStatus::Active(_) => {
                "Actief: deze toetsen werken ook als MuseScore de focus heeft.".to_owned()
            }
            KeysStatus::Refused => {
                "Geweigerd in het venster van het bureaublad. Opnieuw aanvinken vraagt het opnieuw."
                    .to_owned()
            }
        }
    }
}

/// What the UI asks of the portal thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmd {
    /// Bind the shortcuts (GNOME shows its dialog the first time).
    Bind,
    /// Open GNOME's dialog to change bound keys (bind again on a portal without one).
    Change,
    /// Release them (close the portal session).
    Release,
}

#[derive(Debug)]
struct Shared {
    status: Mutex<KeysStatus>,
    failure: Mutex<Option<String>>,
}

impl Shared {
    fn set(&self, s: KeysStatus) {
        if let Ok(mut g) = self.status.lock() {
            *g = s;
        }
    }

    fn fail(&self, e: String) {
        tracing::warn!("globale sneltoetsen: {e}");
        if let Ok(mut g) = self.failure.lock() {
            *g = Some(e);
        }
    }
}

/// The global shortcuts of the main window. Dropping it ends the thread (and the portal session).
#[derive(Debug)]
pub struct GlobalKeys {
    shared: Arc<Shared>,
    cmds: async_channel::Sender<Cmd>,
}

impl GlobalKeys {
    fn with_status(status: KeysStatus) -> (GlobalKeys, async_channel::Receiver<Cmd>) {
        let shared = Arc::new(Shared {
            status: Mutex::new(status),
            failure: Mutex::new(None),
        });
        let (cmds, rx) = async_channel::bounded(4);
        (GlobalKeys { shared, cmds }, rx)
    }

    /// Starts the portal thread on `bus`; `bind` = ask for the shortcuts at once. Never blocks.
    pub fn start(bus: Bus, requests: Requests, bind: bool) -> GlobalKeys {
        let (keys, rx) = GlobalKeys::with_status(KeysStatus::Ready);
        let sh = keys.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("maatwerk-portal".into())
            .spawn(move || zbus::block_on(run(bus, requests, sh, rx, bind)));
        if let Err(e) = spawned {
            keys.shared
                .set(KeysStatus::Unavailable(format!("geen thread: {e}")));
        }
        keys
    }

    /// Without a thread (UI tests): the status is set by hand ([`GlobalKeys::set`]), the commands come out of the
    /// returned receiver.
    #[cfg(test)]
    pub fn detached(status: KeysStatus) -> (GlobalKeys, async_channel::Receiver<Cmd>) {
        GlobalKeys::with_status(status)
    }

    /// Sets the status (UI tests, with [`GlobalKeys::detached`]).
    #[cfg(test)]
    pub fn set(&self, s: KeysStatus) {
        self.shared.set(s);
    }

    /// Reports a failed request (UI tests, with [`GlobalKeys::detached`]).
    #[cfg(test)]
    pub fn fail(&self, e: &str) {
        self.shared.fail(e.to_owned());
    }

    fn send(&self, c: Cmd) {
        let _ = self.cmds.try_send(c);
    }

    /// Asks the portal for the shortcuts (GNOME shows its dialog the first time).
    pub fn bind(&self) {
        self.send(Cmd::Bind);
    }

    /// Opens GNOME's dialog to change the bound keys.
    pub fn change(&self) {
        self.send(Cmd::Change);
    }

    /// Releases the shortcuts: they do nothing any more (until [`GlobalKeys::bind`]).
    pub fn release(&self) {
        self.send(Cmd::Release);
    }

    /// Where things stand.
    pub fn status(&self) -> KeysStatus {
        self.shared
            .status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| KeysStatus::Unavailable("vergrendeld".into()))
    }

    /// The reason of the last failed request, once.
    pub fn take_failure(&self) -> Option<String> {
        self.shared.failure.lock().ok()?.take()
    }
}

/// The portal's signals.
enum Event {
    Activated(String),
    Changed(Vec<Bound>),
}

fn bound(list: &[ashpd::desktop::global_shortcuts::Shortcut]) -> Vec<Bound> {
    list.iter()
        .map(|s| Bound {
            id: s.id().to_owned(),
            trigger: s.trigger_description().to_owned(),
        })
        .collect()
}

type Portal = ashpd::desktop::global_shortcuts::GlobalShortcuts;
type Session = ashpd::desktop::Session<Portal>;

/// Finds the GlobalShortcuts portal on `bus`, as `be.revue.Maatwerk` (its `.desktop` file is installed by the
/// installer), with its signals.
async fn connect(bus: &Bus) -> Result<(Portal, impl futures_util::Stream<Item = Event> + use<>), String> {
    let conn = bus
        .builder()
        .build()
        .await
        .map_err(|e| format!("geen sessiebus: {e}"))?;
    // A host (not sandboxed) app tells the portal who it is; older portals lack this (GNOME < 46): go on.
    match crate::ui::APP_ID.parse::<ashpd::AppID>() {
        Ok(id) => {
            if let Err(e) = ashpd::register_host_app_with_connection(conn.clone(), id).await {
                tracing::info!("portal: app-id niet geregistreerd: {e}");
            }
        }
        Err(e) => tracing::warn!("portal: ongeldige app-id: {e}"),
    }
    let gs = Portal::with_connection(conn)
        .await
        .map_err(|e| format!("GlobalShortcuts: {e}"))?;
    let activated = gs
        .receive_activated()
        .await
        .map_err(|e| format!("signaal: {e}"))?
        .map(|a| Event::Activated(a.shortcut_id().to_owned()));
    let changed = gs
        .receive_shortcuts_changed()
        .await
        .map_err(|e| format!("signaal: {e}"))?
        .map(|c| Event::Changed(bound(c.shortcuts())));
    Ok((gs, futures_util::stream::select(activated, changed)))
}

/// Binds [`SHORTCUTS`] in `session` (opened first if needed): the new status, or why it failed.
async fn bind(gs: &Portal, session: &mut Option<Session>) -> Result<KeysStatus, String> {
    use ashpd::desktop::ResponseError;
    use ashpd::desktop::global_shortcuts::NewShortcut;
    if session.is_none() {
        let s = gs
            .create_session(Default::default())
            .await
            .map_err(|e| format!("sessie: {e}"))?;
        *session = Some(s);
    }
    let s = session.as_ref().expect("opened above");
    let list: Vec<NewShortcut> = SHORTCUTS
        .iter()
        .map(|s| NewShortcut::new(s.id, s.description()).preferred_trigger(s.preferred))
        .collect();
    let req = gs
        .bind_shortcuts(s, &list, None, Default::default())
        .await
        .map_err(|e| format!("aanvragen: {e}"))?;
    match req.response() {
        Ok(r) => Ok(KeysStatus::Active(bound(r.shortcuts()))),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(KeysStatus::Refused),
        Err(e) => Err(format!("aanvragen: {e}")),
    }
}

/// The portal thread: connect, then serve the UI's commands and the portal's signals until the [`GlobalKeys`]
/// is dropped.
async fn run(
    bus: Bus,
    requests: Requests,
    shared: Arc<Shared>,
    cmds: async_channel::Receiver<Cmd>,
    bind_at_start: bool,
) {
    let update = |s: KeysStatus| {
        shared.set(s);
        requests.wake();
    };
    let (gs, events) = match connect(&bus).await {
        Ok(p) => p,
        Err(e) => {
            tracing::info!("globale sneltoetsen niet beschikbaar: {e}");
            update(KeysStatus::Unavailable(e));
            return;
        }
    };
    let mut events = pin!(events);
    let mut session: Option<Session> = None;
    let mut cmd = bind_at_start.then_some(Cmd::Bind);
    loop {
        if let Some(c) = cmd.take() {
            let result = match c {
                Cmd::Bind => bind(&gs, &mut session).await,
                Cmd::Change if gs.version() >= 2 && session.is_some() => {
                    let s = session.as_ref().expect("checked");
                    // The keys come back through the "changed" signal.
                    match gs.configure_shortcuts(s, None, Default::default()).await {
                        Ok(()) => continue,
                        Err(e) => Err(format!("wijzigen: {e}")),
                    }
                }
                Cmd::Change => bind(&gs, &mut session).await,
                Cmd::Release => {
                    if let Some(s) = session.take()
                        && let Err(e) = s.close().await
                    {
                        tracing::info!("portal: sessie sluiten: {e}");
                    }
                    Ok(KeysStatus::Ready)
                }
            };
            match result {
                Ok(s) => update(s),
                Err(e) => {
                    shared.fail(e);
                    requests.wake();
                }
            }
            continue;
        }
        // The losing future is dropped before the portal is used again.
        let next = match select(pin!(cmds.recv()), events.next()).await {
            Either::Left((c, _)) => Either::Left(c),
            Either::Right((ev, _)) => Either::Right(ev),
        };
        match next {
            Either::Left(Err(_)) => break, // the UI dropped its handle
            Either::Left(Ok(c)) => cmd = Some(c),
            Either::Right(None) => {
                update(KeysStatus::Unavailable("de portal is weg".into()));
                break;
            }
            Either::Right(Some(Event::Activated(id))) => {
                let active = matches!(shared.status.lock().as_deref(), Ok(KeysStatus::Active(_)));
                match request_of(&id) {
                    Some(r) if active => {
                        requests.send(r);
                    }
                    Some(_) => {}
                    None => tracing::debug!("onbekende globale sneltoets {id}"),
                }
            }
            Either::Right(Some(Event::Changed(b))) => {
                if matches!(shared.status.lock().as_deref(), Ok(KeysStatus::Active(_))) {
                    update(KeysStatus::Active(b));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
