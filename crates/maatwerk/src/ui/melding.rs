//! "Probleem melden…" and "Idee voorstellen…" in the browser version (web extras phase C, `docs/agents/web-c.md`;
//! the desktop keeps its diagnostics report, [`super::support`]). A window as the app's other dialogs: the user's
//! text, a plain-Dutch list of what goes along ("Toon alles": the exact JSON), for a problem an optional
//! screenshot of the app as it was before the window opened, then "Versturen" / "Annuleren"; afterwards "Bedankt"
//! and the number. Nothing is sent before "Versturen"; never the notes, never the song beyond its key, title and
//! where you were.
//!
//! The flow: the menu row makes a [`MeldingView`] (a problem first takes the screenshot: one frame without the
//! menu, `ViewportCommand::Screenshot`, at most [`CAPTURE_S`]); [`crate::web::WebApp`] fills in what the page
//! knows ([`MeldingView::host`], `WebHost::environment`) before the window is drawn; the window snapshots the
//! environment ([`environment`]) once; "Versturen" leaves the request in [`MeldingView::outgoing`], which the
//! `WebApp` hands to `WebHost::send_melding`; the answer comes back as `WebEvent::Melding` ([`MeldingView::sent`]).

use std::sync::{Arc, Mutex};

use egui::{ColorImage, Id, RichText, TextureHandle};
use serde_json::{Value, json};

use super::app::MaatwerkApp;
use super::controller::Controller;
use super::theme;

/// The ☰ rows (web only).
pub const PROBLEM_ROW: &str = "Probleem melden…";
pub const IDEA_ROW: &str = "Idee voorstellen…";
/// The buttons and the checkbox.
pub const SEND: &str = "Versturen";
pub const CANCEL: &str = "Annuleren";
pub const CLOSE: &str = "Sluiten";
pub const SHOW_ALL: &str = "Toon alles";
pub const SCREENSHOT: &str = "Schermafbeelding meesturen";
/// The fields' labels.
pub const WHAT: &str = "Wat liep er mis?";
pub const DOING: &str = "Wat deed je net?";
pub const TITLE: &str = "Titel";
pub const IDEA: &str = "Je idee";
/// The texts' limits (the server takes at most 10 000 characters, the title is cut at 200).
pub const WHAT_MAX: usize = 6000;
pub const DOING_MAX: usize = 3500;
pub const IDEA_MAX: usize = 10_000;
pub const TITLE_MAX: usize = 200;
/// The screenshot waits at most this long (s); then the window opens without one.
pub const CAPTURE_S: f64 = 1.5;
/// The log lines sent along (the newest).
pub const LOG_SENT: usize = 200;

/// Which form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Probleem,
    Idee,
}

impl Kind {
    /// The contract's `soort`.
    pub fn soort(self) -> &'static str {
        match self {
            Kind::Probleem => "probleem",
            Kind::Idee => "idee",
        }
    }

    /// The kind a link or the server's bar names (`?melden=probleem|idee`, [`crate::web::link::MELDEN`]).
    pub fn from_soort(soort: &str) -> Option<Kind> {
        match soort.trim() {
            "probleem" => Some(Kind::Probleem),
            "idee" => Some(Kind::Idee),
            _ => None,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Kind::Probleem => "Probleem melden",
            Kind::Idee => "Idee voorstellen",
        }
    }
}

/// Where the window is.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    /// Taking the screenshot (the window is not drawn yet): since [`crate::usage::clock`], asked or not.
    Capturing {
        since: f64,
        asked: bool,
    },
    Editing,
    Sending,
    /// The server's number.
    Sent(u64),
    /// Why it failed (Dutch); the texts stay, "Versturen" tries again.
    Failed(String),
}

/// What "Versturen" hands to the host: the JSON body without the screenshot, and the screenshot to add.
#[derive(Debug, Clone)]
pub struct Outgoing {
    pub body: Value,
    pub shot: Option<Arc<ColorImage>>,
}

/// The window's state (`MaatwerkApp::melding`).
pub struct MeldingView {
    pub kind: Kind,
    pub phase: Phase,
    /// Probleem: what went wrong (required) and what you were doing; idee: [`MeldingView::text`] and a title.
    pub what: String,
    pub doing: String,
    pub title: String,
    pub text: String,
    pub include_shot: bool,
    pub show_all: bool,
    /// The app as it was before the window opened (a problem only).
    pub shot: Option<Arc<ColorImage>>,
    slot: Arc<Mutex<Option<Arc<ColorImage>>>>,
    texture: Option<TextureHandle>,
    /// What the page knows (browser, screen, audio, load times; `WebHost::environment`); filled by the `WebApp`.
    pub host: Option<Value>,
    /// The environment as sent ([`environment`]), taken once when the window opens, and its JSON text.
    pub env: Option<Value>,
    env_text: String,
    /// The request "Versturen" made, for the `WebApp`.
    pub outgoing: Option<Outgoing>,
    /// How long the screenshot took (ms) and the frames drawn meanwhile (the self-test's measurement).
    pub capture_ms: Option<f64>,
    pub capture_frames: u32,
    focus: bool,
}

impl std::fmt::Debug for MeldingView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeldingView")
            .field("kind", &self.kind)
            .field("phase", &self.phase)
            .finish_non_exhaustive()
    }
}

impl MeldingView {
    /// A new form; a problem first takes the screenshot.
    pub fn new(kind: Kind) -> Self {
        MeldingView {
            kind,
            phase: match kind {
                Kind::Probleem => Phase::Capturing {
                    since: crate::usage::clock(),
                    asked: false,
                },
                Kind::Idee => Phase::Editing,
            },
            what: String::new(),
            doing: String::new(),
            title: String::new(),
            text: String::new(),
            include_shot: false,
            show_all: false,
            shot: None,
            slot: Arc::default(),
            texture: None,
            host: None,
            env: None,
            env_text: String::new(),
            outgoing: None,
            capture_ms: None,
            capture_frames: 0,
            focus: true,
        }
    }

    /// The server's answer to the request.
    pub fn sent(&mut self, result: Result<u64, String>) {
        self.phase = match result {
            Ok(id) => Phase::Sent(id),
            Err(e) => Phase::Failed(e),
        };
    }

    /// The text sent as `tekst`: for a problem both answers, the second under its question.
    pub fn tekst(&self) -> String {
        match self.kind {
            Kind::Probleem => {
                let what = self.what.trim();
                match self.doing.trim() {
                    "" => what.to_owned(),
                    doing => format!("{what}\n\n{DOING}\n{doing}"),
                }
            }
            Kind::Idee => self.text.trim().to_owned(),
        }
    }

    /// "Versturen" can be pressed: the required text is there and nothing is on its way.
    pub fn can_send(&self) -> bool {
        let filled = match self.kind {
            Kind::Probleem => !self.what.trim().is_empty(),
            Kind::Idee => !self.text.trim().is_empty(),
        };
        filled && matches!(self.phase, Phase::Editing | Phase::Failed(_))
    }

    /// The JSON body of the contract (`api/melding`), without the screenshot (the host adds it as a PNG).
    pub fn body(&self) -> Value {
        let mut b = json!({
            "soort": self.kind.soort(),
            "tekst": self.tekst(),
            "omgeving": self.env.clone().unwrap_or_else(|| json!({})),
        });
        if self.kind == Kind::Idee && !self.title.trim().is_empty() {
            b["titel"] = json!(self.title.trim());
        }
        b
    }

    /// "Versturen": the request for the host.
    pub fn send(&mut self) {
        if !self.can_send() {
            return;
        }
        let shot = self
            .shot
            .clone()
            .filter(|_| self.include_shot && self.kind == Kind::Probleem);
        self.outgoing = Some(Outgoing {
            body: self.body(),
            shot,
        });
        self.phase = Phase::Sending;
    }
}

/// Opens the form (the menu rows).
pub fn open(app: &mut MaatwerkApp, kind: Kind) {
    app.melding = Some(MeldingView::new(kind));
}

/// Opens the form unless one is open that would lose something (asked from outside the app: the bar of a server
/// page or the help page, `WebEvent::Melden`): one being sent (its answer would land on the new one) or with text
/// typed in stays as it is. A sent one, or one without any text, makes way.
pub fn open_unless_busy(app: &mut MaatwerkApp, kind: Kind) {
    let keep = app.melding.as_ref().is_some_and(|m| match m.phase {
        Phase::Sending => true,
        Phase::Sent(_) => false,
        _ => [&m.what, &m.doing, &m.title, &m.text]
            .iter()
            .any(|t| !t.trim().is_empty()),
    });
    if !keep {
        open(app, kind);
    }
}

/// What goes along (Dutch keys, as Beheer → Meldingen shows them): Maatwerk's version and from the page (`host`)
/// the browser and, for a problem, the system, the screen, the song and where you were (its key and title, the
/// position, the loop, speed and pitch: never its notes, markers or other content), the audio measurements of the
/// last 10 minutes, the load times and the log ring's last lines. An idea: only the version and the browser.
pub fn environment(ctrl: &Controller, host: &Value, kind: Kind) -> Value {
    let get = |k: &str| host.get(k).cloned().unwrap_or(Value::Null);
    let versie = env!("CARGO_PKG_VERSION");
    if kind == Kind::Idee {
        return json!({ "versie": versie, "browser": get("browser") });
    }
    let mut lines = crate::diag::global().recent_lines();
    let skip = lines.len().saturating_sub(LOG_SENT);
    lines.drain(..skip);
    json!({
        "versie": versie,
        "browser": get("browser"),
        "systeem": get("systeem"),
        "useragent": get("useragent"),
        "scherm": get("scherm"),
        "nummer": song(ctrl),
        "audio": get("audio"),
        "laadtijden": get("laadtijden"),
        "log": lines,
    })
}

/// The open song as a report gives it: which one and where (nothing of its content).
fn song(ctrl: &Controller) -> Value {
    if !ctrl.has_session() {
        return Value::Null;
    }
    let s = &ctrl.state;
    let pb = &s.project.playback;
    let at = ctrl.playhead();
    let pos = s.position_info(at);
    let section = pos
        .section
        .and_then(|i| s.project.sections.get(i))
        .map(|x| x.name.clone());
    let lp = s
        .active_loop
        .as_ref()
        .map(|l| json!({ "van_s": round1(l.start.0), "tot_s": round1(l.end.0), "aan": s.loop_enabled }));
    json!({
        "project": ctrl.show.as_ref().map(|o| o.show.id.clone()),
        "sleutel": ctrl.show.as_ref().and_then(|o| o.open_song.clone()),
        "titel": ctrl.song_label(),
        "positie_s": round1(at.0),
        "waar": pos.to_string(),
        "sectie": section,
        "speelt": ctrl.playing(),
        "loop": lp,
        "snelheid_pct": (pb.speed * 1000.0).round() / 10.0,
        "toonhoogte": { "halve_tonen": pb.pitch.semitones, "cent": pb.pitch.cents },
        "laden": ctrl.loading(),
    })
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// One line of the plain-Dutch list, from the environment.
fn bullets(env: &Value, kind: Kind) -> Vec<String> {
    let s = |v: &Value| v.as_str().map(str::to_owned);
    let browser = s(&env["browser"]).unwrap_or_else(|| "onbekend".into());
    let mut out = vec![format!(
        "de versie van Maatwerk ({})",
        env["versie"].as_str().unwrap_or("?")
    )];
    if kind == Kind::Idee {
        out.push(format!("je browser ({browser})"));
        return out;
    }
    let system = s(&env["systeem"]).map(|x| format!(" op {x}")).unwrap_or_default();
    let screen = s(&env["scherm"]["scherm"])
        .map(|x| format!(", scherm {x}"))
        .unwrap_or_default();
    out.push(format!("je browser en systeem ({browser}{system}{screen})"));
    let n = &env["nummer"];
    if n.is_object() {
        let title = s(&n["titel"]).unwrap_or_default();
        let at = s(&n["waar"]).unwrap_or_default();
        out.push(format!("het nummer en waar je was ({title}, {at})"));
        let speed = n["snelheid_pct"].as_f64().unwrap_or(100.0);
        let semis = n["toonhoogte"]["halve_tonen"].as_i64().unwrap_or(0);
        let cents = n["toonhoogte"]["cent"].as_i64().unwrap_or(0);
        // A true minus sign, as every number in the UI.
        let signed = |n: i64| format!("{n:+}").replace('-', "−");
        let pitch = match (semis, cents) {
            (0, 0) => "toonhoogte origineel".to_owned(),
            (s, 0) => format!(
                "toonhoogte {} halve {}",
                signed(s),
                if s.abs() == 1 { "toon" } else { "tonen" }
            ),
            (s, c) => format!("toonhoogte {} halve tonen {} cent", signed(s), signed(c)),
        };
        out.push(format!(
            "snelheid en toonhoogte ({} %, {pitch})",
            theme::comma(speed, 0)
        ));
    }
    if !env["audio"].is_null() {
        let under = env["audio"]["haperingen"].as_u64();
        out.push(match under {
            Some(n) => format!("metingen van het geluid van de laatste 10 minuten ({n} haperingen)"),
            None => "metingen van het geluid van de laatste 10 minuten".to_owned(),
        });
    }
    if let Some(loads) = env["laadtijden"].as_array().filter(|l| !l.is_empty()) {
        out.push(format!("hoe lang de nummers laadden ({})", loads.len()));
    }
    let log = env["log"].as_array().map_or(0, Vec::len);
    out.push(format!("de laatste regels van het logboek ({log})"));
    out
}

/// The window (modal): drawn from the frame after the screenshot.
pub fn window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let Some(m) = app.melding.as_mut() else {
        return;
    };
    // The screenshot: asked in the first frame after the menu closed, taken by the integration from the next one.
    if let Phase::Capturing { since, asked } = m.phase {
        let got = m.slot.lock().ok().and_then(|mut s| s.take());
        let waited = crate::usage::clock() - since;
        m.capture_frames += 1;
        if let Some(img) = got {
            m.shot = Some(img);
            m.phase = Phase::Editing;
            m.capture_ms = Some(waited * 1000.0);
        } else if waited > CAPTURE_S {
            tracing::info!("geen schermafbeelding na {:.0} ms", waited * 1000.0);
            m.phase = Phase::Editing;
        } else {
            if !asked {
                let slot = Arc::clone(&m.slot);
                let waker = ctx.clone();
                ctx.request_screenshot(move |img| {
                    if let Ok(mut s) = slot.lock() {
                        *s = Some(img);
                    }
                    waker.request_repaint();
                });
                m.phase = Phase::Capturing { since, asked: true };
            }
            ctx.request_repaint();
            return;
        }
    }
    // What the page knows arrives before the first frame of the window (WebApp); the tests set it.
    let Some(host) = m.host.clone() else {
        ctx.request_repaint();
        return;
    };
    if m.env.is_none() {
        let env = environment(&app.ctrl, &host, m.kind);
        m.env_text = serde_json::to_string_pretty(&env).unwrap_or_default();
        m.env = Some(env);
    }
    let mut close = false;
    let mut open = true;
    let kind = m.kind;
    egui::Modal::new(Id::unique("melding"))
        .frame(theme::window_frame())
        .show(ctx, |ui| {
            ui.set_width(theme::fit_w(ui.ctx(), 540.0));
            match m.phase.clone() {
                Phase::Sent(id) => {
                    ui.label(RichText::new(match kind {
                        Kind::Probleem => "Bedankt! Je melding is doorgestuurd.",
                        Kind::Idee => "Bedankt voor je idee! Het is doorgestuurd.",
                    }));
                    dim(ui, format!("Nummer {id}. De beheerders bekijken het."));
                    ui.add_space(12.0);
                    let enter =
                        ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Escape));
                    close = ui.button(CLOSE).clicked() || enter;
                }
                _ => close = form(ui, m),
            }
            // No × while it is being sent (review fix 14): the answer still has to come in.
            let sending = m.phase == Phase::Sending;
            theme::window_title(ui, kind.title(), (!sending).then_some(&mut open));
        });
    if close || !open {
        app.melding = None;
    }
}

fn dim(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).size(12.0).color(theme::TEXT_DIM));
}

/// The form's contents; `true` = close.
fn form(ui: &mut egui::Ui, m: &mut MeldingView) -> bool {
    let busy = m.phase == Phase::Sending;
    // Esc in a field only leaves the field (the field drops its focus while it is drawn: ask before).
    let typing = ui.ctx().text_edit_focused();
    let focus = std::mem::take(&mut m.focus);
    // Everything above the buttons scrolls when the screen is low (1280×800 with the screenshot shown).
    let max_h = (ui.ctx().content_rect().height() - 200.0).max(160.0);
    egui::ScrollArea::vertical()
        .id_salt("melding-form")
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let field =
                |ui: &mut egui::Ui, label: &str, text: &mut String, max: usize, rows: usize, focus: bool| {
                    let l = ui.label(label);
                    let r = ui
                        .add_enabled(
                            !busy,
                            egui::TextEdit::multiline(text)
                                .char_limit(max)
                                .desired_rows(rows)
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(l.id);
                    if focus {
                        r.request_focus();
                    }
                };
            match m.kind {
                Kind::Probleem => {
                    field(ui, WHAT, &mut m.what, WHAT_MAX, 4, focus);
                    ui.add_space(6.0);
                    field(
                        ui,
                        &format!("{DOING} (mag leeg blijven)"),
                        &mut m.doing,
                        DOING_MAX,
                        2,
                        false,
                    );
                }
                Kind::Idee => {
                    let l = ui.label(format!("{TITLE} (mag leeg blijven)"));
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut m.title)
                            .char_limit(TITLE_MAX)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(l.id);
                    ui.add_space(6.0);
                    field(ui, IDEA, &mut m.text, IDEA_MAX, 6, focus);
                }
            }
            ui.add_space(10.0);
            let env = m.env.clone().unwrap_or_default();
            ui.label(RichText::new("Dit gaat mee:").color(theme::TEXT2));
            for b in bullets(&env, m.kind) {
                ui.label(RichText::new(format!("•  {b}")).size(13.0).color(theme::TEXT2));
            }
            ui.horizontal(|ui| {
                dim(
                    ui,
                    match m.kind {
                        Kind::Probleem => "Je notities en de rest van je nummer gaan niet mee.",
                        Kind::Idee => "Verder niets.",
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut m.show_all, SHOW_ALL);
                });
            });
            if m.show_all {
                egui::Frame::new()
                    .fill(theme::SURFACE)
                    .stroke(egui::Stroke::new(1.0, theme::BORDER))
                    .corner_radius(6)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        egui::ScrollArea::both()
                            .id_salt("melding-alles")
                            .max_height(220.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(&m.env_text).monospace().size(11.5))
                                        .extend(),
                                );
                            });
                    });
            }
            if m.kind == Kind::Probleem {
                ui.add_space(8.0);
                let have = m.shot.is_some();
                ui.add_enabled(
                    !busy && have,
                    egui::Checkbox::new(&mut m.include_shot, SCREENSHOT),
                )
                .on_disabled_hover_text("Geen schermafbeelding beschikbaar");
                dim(
                    ui,
                    if have {
                        "Hoe Maatwerk eruitzag vóór dit venster (ook je notities, als die open stonden)."
                    } else {
                        "De schermafbeelding lukte niet in deze browser."
                    },
                );
                if m.include_shot
                    && let Some(img) = &m.shot
                {
                    let tex = m.texture.get_or_insert_with(|| {
                        ui.ctx().load_texture(
                            "melding-schermafbeelding",
                            (**img).clone(),
                            egui::TextureOptions::LINEAR,
                        )
                    });
                    let w = 260.0;
                    let h = w * img.height() as f32 / img.width().max(1) as f32;
                    ui.add(egui::Image::new((tex.id(), egui::vec2(w, h))));
                }
            }
        });
    // Who sees it, and why sending failed: under the scrolling part, always in view.
    ui.add_space(6.0);
    dim(ui, "De beheerders zien je melding, met je naam.");
    if let Phase::Failed(e) = &m.phase {
        ui.label(RichText::new(e).color(theme::ERROR));
    }
    ui.add_space(10.0);
    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape)) && !typing;
    let mut close = false;
    ui.horizontal(|ui| {
        let label = if busy { "Versturen…" } else { SEND };
        // The main button in the accent colour, as in the other windows (review fix 13).
        let send = egui::Button::new(RichText::new(label).color(theme::BG).strong())
            .fill(theme::ACCENT)
            .min_size(egui::vec2(96.0, 30.0));
        if ui.add_enabled(m.can_send(), send).clicked() {
            m.send();
        }
        close = ui.add_enabled(!busy, egui::Button::new(CANCEL)).clicked() || (esc && !busy);
    });
    close
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_problem_text_puts_the_second_answer_under_its_question() {
        let mut m = MeldingView::new(Kind::Probleem);
        m.what = "  Het geluid hapert  ".into();
        assert_eq!(m.tekst(), "Het geluid hapert");
        m.doing = "Loop op 50 %".into();
        assert_eq!(m.tekst(), "Het geluid hapert\n\nWat deed je net?\nLoop op 50 %");
    }

    #[test]
    fn nothing_is_sent_without_the_required_text_or_twice() {
        let mut m = MeldingView::new(Kind::Idee);
        m.send();
        assert!(m.outgoing.is_none());
        m.text = "Een knop om te herhalen".into();
        m.title = "Herhalen".into();
        m.send();
        let out = m.outgoing.take().expect("sent");
        assert_eq!(out.body["soort"], "idee");
        assert_eq!(out.body["titel"], "Herhalen");
        assert!(out.shot.is_none());
        assert_eq!(m.phase, Phase::Sending);
        m.send();
        assert!(m.outgoing.is_none(), "not twice while on its way");
        m.sent(Err("Geen verbinding".into()));
        assert!(m.can_send(), "a failure can be tried again");
        m.sent(Ok(12));
        assert_eq!(m.phase, Phase::Sent(12));
    }

    #[test]
    fn the_screenshot_goes_only_when_ticked() {
        let mut m = MeldingView::new(Kind::Probleem);
        m.phase = Phase::Editing;
        m.what = "x".into();
        m.shot = Some(Arc::new(ColorImage::filled([4, 3], egui::Color32::RED)));
        m.send();
        assert!(m.outgoing.take().unwrap().shot.is_none(), "off by default");
        m.phase = Phase::Editing;
        m.include_shot = true;
        m.send();
        assert_eq!(m.outgoing.take().unwrap().shot.unwrap().resolution(), [4, 3]);
    }
}
