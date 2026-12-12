//! Maatwerk library (DESIGN.md §2.1): the app's modules; `src/main.rs` is the thin desktop binary on top. W3a:
//! the library also builds for `wasm32-unknown-unknown` (the browser version, `mw-web`; DESIGN "W3a").
//!
//! Module ownership during phase 1 (one owner per module; cross-module contracts change only via the
//! orchestrator): `ui` (WP4: windows, app controller, input), `session` (contract; implemented by WP5),
//! `analysis` (WP5: import, cache, alignment), `project_io` (WP5: atomic save/load).

pub mod analysis;
#[cfg(unix)]
mod control;
pub mod diag;
pub mod greet;
mod midi;
pub mod oefenen;
mod package;
pub mod project_io;
mod score;
pub mod sessie;
pub mod session;
pub mod settings;
pub mod show;
pub mod store;
mod support;
pub mod sync;
pub mod ui;
pub mod usage;
pub mod web;

// Debug test builds: the RT audio callback runs under `assert_no_alloc`, which only bites with this allocator (the
// binary installs it too, in main.rs).
#[cfg(all(test, debug_assertions))]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
