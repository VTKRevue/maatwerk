//! Raw bindings to `shim/mw_bungee.h`. Only `bungee.rs` uses these.

use std::ffi::{c_char, c_int};

pub const MW_BUNGEE_OK: c_int = 0;

/// Opaque handle (`struct mw_bungee`).
#[repr(C)]
pub struct MwBungee {
    _private: [u8; 0],
    _not_send_sync: std::marker::PhantomData<*mut u8>,
}

/// `mw_bungee_chunk`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MwBungeeChunk {
    pub data: *const f32,
    pub frames: i32,
    pub channel_stride: isize,
    pub pos_begin: f64,
    pub pos_end: f64,
}

impl Default for MwBungeeChunk {
    fn default() -> Self {
        Self {
            data: std::ptr::null(),
            frames: 0,
            channel_stride: 0,
            pos_begin: f64::NAN,
            pos_end: f64::NAN,
        }
    }
}

unsafe extern "C" {
    pub fn mw_bungee_edition() -> *const c_char;
    pub fn mw_bungee_version() -> *const c_char;
    pub fn mw_bungee_create(sample_rate: i32, channels: i32, out: *mut *mut MwBungee) -> c_int;
    pub fn mw_bungee_destroy(b: *mut MwBungee);
    pub fn mw_bungee_max_input_frames(b: *const MwBungee) -> i32;
    pub fn mw_bungee_reset(b: *mut MwBungee, position: f64, speed: f64, pitch: f64) -> c_int;
    pub fn mw_bungee_specify(b: *mut MwBungee, begin: *mut i32, end: *mut i32) -> c_int;
    pub fn mw_bungee_process(
        b: *mut MwBungee,
        data: *const f32,
        channel_stride: isize,
        mute_head: i32,
        mute_tail: i32,
        out: *mut MwBungeeChunk,
    ) -> c_int;
    pub fn mw_bungee_seek_grain(b: *mut MwBungee, position: f64, speed: f64) -> c_int;
}
