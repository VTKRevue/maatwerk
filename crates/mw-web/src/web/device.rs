//! What kind of device the page runs on (after 0.7.0, DESIGN "The web on phones, and memory"). `main.js` decides it
//! once (`window.mwDevice`, the only definition of the thresholds); this reads it. Missing (an older page, the
//! self-test): a computer with enough memory.

use js_sys::Reflect;
use wasm_bindgen::JsValue;

fn flag(name: &str) -> bool {
    let Some(w) = web_sys::window() else {
        return false;
    };
    Reflect::get(&w, &JsValue::from_str("mwDevice"))
        .ok()
        .filter(|d| d.is_object())
        .and_then(|d| Reflect::get(&d, &JsValue::from_str(name)).ok())
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// A phone (`mwDevice.phone`: a touch screen whose short side is under 600 CSS px; a tablet is not one): the phone
/// layout (after 0.7.0, part 2).
pub(crate) fn phone() -> bool {
    flag("phone")
}

/// The default of "RAM-gebruik beperken" (after 0.7.0 R2): `mwDevice.limitRam`, a phone or a device with little
/// memory.
pub(crate) fn limits_ram() -> bool {
    flag("limitRam")
}
