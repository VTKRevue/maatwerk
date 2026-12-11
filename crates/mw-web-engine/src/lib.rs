//! Maatwerk's audio engine for the browser (W3a, DESIGN "W3a"; contract in `docs/agents/web-3a.md`): a
//! `wasm32-wasip1` module driven by `web/site/engine-worker.js` in a Web Worker. It runs
//! `mw_audio::step::StepEngine` (conductor, render and RT mixer on one thread) and writes the mix into the
//! SharedArrayBuffer ring the AudioWorklet (`output-worklet.js`) plays.
//!
//! `worker` (the state and the message logic) builds and is tested on every target; `abi` (the exports for JS)
//! only on wasm32-wasip1.

#[cfg(target_os = "wasi")]
mod abi;
pub mod worker;
