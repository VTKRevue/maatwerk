//! Maatwerk in the browser (W3a, DESIGN "W3a"; contract in `docs/agents/web-3a.md`): the main-thread module for
//! `wasm32-unknown-unknown` (wasm-bindgen). It starts the maatwerk UI with eframe's `WebRunner` on the page's
//! canvas, gives it a [`web::engine::WebEngine`] (an `EngineHandle` that talks to the engine worker) and a
//! `WebHost` whose song loader fetches and decodes a song's audio in parallel and hands the PCM to the worker.
//! Owner: agent C.
//!
//! The pure parts build on every target and are tested on the host: [`data`] (the test data's layout, which
//! file feeds which track, the alignment shift), [`playhead`] (the smooth playhead between the worker's
//! reports), [`keys`] (browser shortcuts to keep away from the browser), [`ring`] (the audio ring's adaptive
//! target fill) and [`gate`] (the loader's decode gate).

pub mod client;
pub mod data;
pub mod gate;
pub mod keys;
pub mod playhead;
pub mod resume;
pub mod ring;

#[cfg(target_arch = "wasm32")]
mod web;
