//! IPC protocol v1 (DESIGN §8): JSON lines over a unix socket, one message per line, externally tagged
//! snake_case like [`Command`].
//!
//! Client → server ([`ClientMsg`]); `hello` must come first:
//!
//! | Line | Meaning |
//! |---|---|
//! | `{"hello":{"version":1,"role":"mini"}}` | handshake; role `mini` (the mini window: gets [`MiniStatus`] lines) or `ctl` (anything else) |
//! | `{"action":"loop.shift_next"}` | run an action exactly like its key (Appendix A ids) |
//! | `{"cmd":{"loop":{"set":{"start":1.0,"end":5.0}}}}` | run a [`Command`]; `loop.set` and `transport.seek` are snapped with the snap setting, like a timeline drag/click |
//! | `{"open":"/pad/nummer.mp3"}` | open a song (single instance: a second `maatwerk <file>`) |
//!
//! Server → client ([`ServerMsg`]): `{"status":{…}}` (to a `mini` client: at most 30 Hz, only when changed, else
//! once a second; its `seq` moves with every frame of the main window, so a standing `seq` means no frames) and `{"error":"…"}` (bad line, unknown action, a request the main window did not take within
//! 0.5 s, …; the connection stays open except after a failed handshake). When the main window quits, the
//! connection just ends. Commands and actions get no reply; their effect shows in the next status.

use mw_core::time::Snap;
use mw_core::{Action, Command};
use serde::{Deserialize, Serialize};

/// Protocol version; a mismatch in `hello` is refused with an error and the connection closed.
pub const VERSION: u32 = 1;
/// Longest accepted line (bytes); a longer one closes the connection.
pub const MAX_LINE: usize = 64 * 1024;

/// Who is talking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// `maatwerk --mini`: receives [`MiniStatus`] lines.
    Mini,
    /// Anything else (a second `maatwerk <file>`, scripts).
    Ctl,
}

/// Client → server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientMsg {
    /// Handshake.
    Hello {
        /// [`VERSION`].
        version: u32,
        /// Role.
        role: Role,
    },
    /// Run an action.
    Action(Action),
    /// Run a command (boxed: a command can be large, a whole grid).
    Cmd(Box<Command>),
    /// Open a song or project.
    Open(std::path::PathBuf),
}

/// Server → client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMsg {
    /// Current state for the mini window.
    Status(Box<MiniStatus>),
    /// Something was refused (Dutch).
    Error(String),
}

/// Everything the mini window shows; built by the main window (`ui::remote`). Times in seconds.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MiniStatus {
    /// Title of the open song; `None` = nothing open.
    pub song: Option<String>,
    /// Playback runs.
    pub playing: bool,
    /// Heard position.
    pub time: f64,
    /// Bar label at the playhead ("63", "44 · 2e keer"); `None` outside the grid or gridless.
    pub bar: Option<String>,
    /// 1-based beat at the playhead.
    pub beat: Option<u16>,
    /// Section at the playhead.
    pub section: Option<MiniSection>,
    /// Span of the mini timeline: the current section plus one bar before and after it (with a grid), else
    /// the 8-bar group (20 s gridless) at the playhead.
    pub range: (f64, f64),
    /// Bar lines inside `range` (and at its end).
    pub bars: Vec<MiniBar>,
    /// Other beats inside `range`.
    pub beats: Vec<f64>,
    /// The project's snap setting (the mini window previews a loop drag with it).
    pub snap: Snap,
    /// The active loop.
    pub active_loop: Option<MiniLoop>,
    /// Speed factor (1.0 = original).
    pub speed: f64,
    /// Metronome click on.
    pub click: bool,
    /// The song has a grid (bars known).
    pub grid: bool,
    /// Mixer strips in slot order.
    pub tracks: Vec<MiniTrack>,
    /// Latest message of the main window (toast), so a refused button press is explained.
    pub message: Option<String>,
    /// Publish counter of the main window's UI thread: +1 every frame it publishes (every frame while playing,
    /// at least once a second otherwise). It stands still while the main window draws no frames (minimised),
    /// so the mini window can say so.
    #[serde(default)]
    pub seq: u64,
}

/// A section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MiniSection {
    /// Name.
    pub name: String,
    /// Start.
    pub start: f64,
    /// End (next section or song end).
    pub end: f64,
    /// Colour `#rrggbb`.
    pub color: String,
}

/// A bar line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MiniBar {
    /// Time.
    pub at: f64,
    /// Display number ("63"); empty for unnumbered bars.
    pub label: String,
}

/// The active loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MiniLoop {
    /// Start.
    pub start: f64,
    /// End (exclusive).
    pub end: f64,
    /// Engaged.
    pub on: bool,
    /// The main window's loop label (`ui::topbar::loop_label`): "63–66", "63.3 → 66.2", or times.
    pub label: String,
}

/// A mixer strip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MiniTrack {
    /// Keyboard slot (1…9).
    pub slot: u8,
    /// Display name.
    pub name: String,
    /// Heard right now (after mute/solo).
    pub audible: bool,
    /// Muted.
    pub mute: bool,
    /// Soloed.
    pub solo: bool,
}

/// One line (with `\n`) for a message.
pub fn line<T: Serialize>(msg: &T) -> String {
    let mut s = serde_json::to_string(msg).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
    s.push('\n');
    s
}

/// Parses one line (without the newline).
pub fn parse<'a, T: Deserialize<'a>>(line: &'a str) -> Result<T, String> {
    serde_json::from_str(line.trim()).map_err(|e| format!("Ongeldig bericht: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mw_core::command::{LoopCmd, TransportCmd};
    use mw_core::time::SourceTime;

    fn round_trip<T>(msg: T, json: &str)
    where
        T: Serialize + for<'a> Deserialize<'a> + PartialEq + std::fmt::Debug,
    {
        let l = line(&msg);
        assert_eq!(l, format!("{json}\n"));
        assert_eq!(parse::<T>(&l).unwrap(), msg);
    }

    #[test]
    fn client_messages_have_the_documented_form() {
        round_trip(
            ClientMsg::Hello {
                version: VERSION,
                role: Role::Mini,
            },
            r#"{"hello":{"version":1,"role":"mini"}}"#,
        );
        round_trip(
            ClientMsg::Action(Action::LoopShiftNext),
            r#"{"action":"loop.shift_next"}"#,
        );
        round_trip(
            ClientMsg::Action(Action::MuteSlot(3)),
            r#"{"action":"mix.mute_slot.3"}"#,
        );
        round_trip(
            ClientMsg::Cmd(Box::new(Command::Loop(LoopCmd::Set {
                start: SourceTime(1.0),
                end: SourceTime(5.5),
            }))),
            r#"{"cmd":{"loop":{"set":{"start":1.0,"end":5.5}}}}"#,
        );
        round_trip(
            ClientMsg::Cmd(Box::new(Command::Transport(TransportCmd::Pause))),
            r#"{"cmd":{"transport":"pause"}}"#,
        );
        round_trip(ClientMsg::Open("/a/b.mp3".into()), r#"{"open":"/a/b.mp3"}"#);
    }

    #[test]
    fn server_messages_have_the_documented_form() {
        round_trip(ServerMsg::Error("nee".into()), r#"{"error":"nee"}"#);
        let st = MiniStatus {
            song: Some("Rosanna".into()),
            bar: Some("63".into()),
            beat: Some(2),
            active_loop: Some(MiniLoop {
                start: 1.0,
                end: 2.0,
                on: true,
                label: "1".into(),
            }),
            tracks: vec![MiniTrack {
                slot: 1,
                name: "Zang".into(),
                audible: true,
                mute: false,
                solo: false,
            }],
            ..MiniStatus::default()
        };
        let l = line(&ServerMsg::Status(Box::new(st.clone())));
        assert!(
            l.starts_with(r#"{"status":{"song":"Rosanna","playing":false"#),
            "{l}"
        );
        assert_eq!(parse::<ServerMsg>(&l).unwrap(), ServerMsg::Status(Box::new(st)));
    }

    #[test]
    fn garbage_is_a_dutch_error() {
        for bad in [
            "",
            "{",
            "hallo",
            r#"{"action":"bestaat.niet"}"#,
            r#"{"action":"mix.mute_slot.10"}"#,
            r#"{"cmd":{"loop":{"warp":1}}}"#,
            r#"{"hello":{"version":"1"}}"#,
            r#"{"subscribe":"status"}"#,
            "\u{0}\u{1}",
        ] {
            let e = parse::<ClientMsg>(bad).unwrap_err();
            assert!(e.starts_with("Ongeldig bericht"), "{bad:?}: {e}");
        }
    }

    #[test]
    fn a_future_version_still_parses_its_hello() {
        // The version check happens in the server, so a newer client gets a clear error, not a parse error.
        let m: ClientMsg = parse(r#"{"hello":{"version":2,"role":"ctl"}}"#).unwrap();
        assert_eq!(
            m,
            ClientMsg::Hello {
                version: 2,
                role: Role::Ctl
            }
        );
    }
}
