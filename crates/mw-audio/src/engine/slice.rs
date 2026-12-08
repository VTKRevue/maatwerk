//! `AudioSlice` and its pre-allocated pool (DESIGN §4.1).
//!
//! # Ownership protocol (the safety argument for [`SlicePool`])
//!
//! Every slot index is owned by exactly one party at a time:
//!
//! 1. the conductor's free list → the conductor writes the slot (assembler);
//! 2. pushed on the slice SPSC → owned by the queue; nobody touches the slot;
//! 3. popped by RT → RT reads the slot (only reads);
//! 4. pushed on the return SPSC → owned by the queue; popped by the conductor → back to 1.
//!
//! The SPSC push/pop pairs (`rtrb`, release/acquire) give the happens-before edges between the writer and the next
//! owner, so no slot is ever accessed concurrently. When the RT side is torn down (device reopen), the conductor
//! reclaims every slot only after the old RT owner is dropped (the cpal stream drop joins its thread).

use std::cell::UnsafeCell;
use std::sync::Arc;

use crate::facade::{ClickLevel, MAX_TRACKS};

/// Nominal slice length in frames. Slices may be shorter (the assembler ends a slice early so that a loop seam or
/// fade never straddles two slices).
pub const SLICE_FRAMES: usize = 1024;
/// Linear source maps per slice (a slice can contain loop seams and gaps).
pub const MAX_SEGMENTS: usize = 8;
/// Click events per slice; more are dropped (a slice is ~21 ms).
pub const MAX_CLICKS: usize = 16;

/// Slice flags.
pub mod flags {
    /// First slice of an epoch: RT fades in over 5 ms.
    pub const EPOCH_START: u8 = 1;
    /// Contains a loop seam (crossfade done by the assembler).
    pub const LOOP_SEAM: u8 = 2;
    /// Contains loop-gap silence.
    pub const GAP: u8 = 4;
    /// Last slice of the epoch (song end): RT goes idle afterwards without counting underruns.
    pub const END: u8 = 8;
}

/// Linear source-time map of a run of frames inside a slice: frame `offset + k` ↔ source frame
/// `src_start + k·src_per_frame` (until the next segment).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Segment {
    pub offset: u16,
    pub src_start: f64,
    /// Source frames per output frame (0 in a loop gap).
    pub src_per_frame: f64,
    /// 1-based loop pass (0 = no loop engaged).
    pub pass: u32,
    /// Stretcher run id within the epoch (increments at every reset). Positions are monotonic per run.
    pub run: u32,
}

/// A metronome click at a frame of the slice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClickEvent {
    pub offset: u16,
    pub level: ClickLevel,
    /// A count-in click (L5): heard at the count-in level, also while the metronome is off.
    pub count_in: bool,
}

/// One slice of post-stretch, pre-mixer audio for all tracks (DESIGN §4.1). Plain old data: the all-zero bit
/// pattern is a valid (empty) slice.
#[derive(Debug)]
pub struct AudioSlice {
    pub epoch: u64,
    /// First output frame of this slice within its epoch.
    pub out_frame: u64,
    /// Frames in this slice (≤ `SLICE_FRAMES`).
    pub frames: u16,
    pub flags: u8,
    pub n_tracks: u8,
    /// Bit `i` set: track `i` was rendered (otherwise its buffer is stale and RT treats it as silence).
    pub rendered: u16,
    pub n_segments: u8,
    pub segments: [Segment; MAX_SEGMENTS],
    pub n_clicks: u8,
    pub clicks: [ClickEvent; MAX_CLICKS],
    pub tracks: [[f32; 2 * SLICE_FRAMES]; MAX_TRACKS],
    /// The MIDI play-along was synthesized into [`midi`](Self::midi) (otherwise it is stale: silence).
    pub midi_on: bool,
    /// MIDI play-along audio (MS1), interleaved stereo, before its strip level.
    pub midi: [f32; 2 * SLICE_FRAMES],
}

impl AudioSlice {
    /// The valid segments.
    pub fn segments(&self) -> &[Segment] {
        &self.segments[..self.n_segments as usize]
    }

    /// The valid clicks.
    pub fn clicks(&self) -> &[ClickEvent] {
        &self.clicks[..self.n_clicks as usize]
    }

    /// Segment index containing frame `f` (segments are sorted by offset; the first starts at 0).
    pub fn segment_at(&self, f: usize) -> Option<&Segment> {
        self.segments().iter().rev().find(|s| s.offset as usize <= f)
    }
}

/// Fixed pool of slices shared by the conductor and RT; see the module docs for the ownership protocol.
pub struct SlicePool {
    slots: Box<[UnsafeCell<AudioSlice>]>,
}

// SAFETY: slots are only accessed by their current owner (module docs); ownership moves through SPSC queues with
// release/acquire ordering.
unsafe impl Sync for SlicePool {}
// SAFETY: as above; the pool is plain data.
unsafe impl Send for SlicePool {}

impl std::fmt::Debug for SlicePool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlicePool")
            .field("slots", &self.slots.len())
            .finish()
    }
}

impl SlicePool {
    /// `n` zeroed slices (≤ 65535).
    pub fn new(n: usize) -> Arc<Self> {
        assert!(n > 0 && n <= u16::MAX as usize);
        let zeroed = Box::<[UnsafeCell<AudioSlice>]>::new_zeroed_slice(n);
        // SAFETY: `AudioSlice` (and `UnsafeCell` of it) consists only of integers, floats, bools and arrays of
        // them; all-zero bytes are a valid value for each (bool false).
        let slots = unsafe { zeroed.assume_init() };
        Arc::new(Self { slots })
    }

    /// Number of slots.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Always false (pools are never empty).
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Shared access to slot `i`.
    ///
    /// # Safety
    /// The caller must own slot `i` (module docs) and no `&mut` to it may exist.
    #[inline]
    pub unsafe fn get(&self, i: u16) -> &AudioSlice {
        // SAFETY: guaranteed by the caller.
        unsafe { &*self.slots[i as usize].get() }
    }

    /// Exclusive access to slot `i`.
    ///
    /// # Safety
    /// The caller must own slot `i` (module docs) and hold no other reference to it.
    #[inline]
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn get_mut(&self, i: u16) -> &mut AudioSlice {
        // SAFETY: guaranteed by the caller.
        unsafe { &mut *self.slots[i as usize].get() }
    }
}

/// A `Copy` fixed-capacity vector (for plans and job descriptions that cross threads without allocating).
#[derive(Debug, Clone, Copy)]
pub struct FixedVec<T: Copy + Default, const N: usize> {
    len: usize,
    items: [T; N],
}

impl<T: Copy + Default, const N: usize> Default for FixedVec<T, N> {
    fn default() -> Self {
        Self {
            len: 0,
            items: [T::default(); N],
        }
    }
}

impl<T: Copy + Default, const N: usize> FixedVec<T, N> {
    /// Appends; returns false (and drops `v`) when full.
    pub fn push(&mut self, v: T) -> bool {
        if self.len < N {
            self.items[self.len] = v;
            self.len += 1;
            true
        } else {
            false
        }
    }

    /// Remaining capacity.
    pub fn room(&self) -> usize {
        N - self.len
    }

    /// The elements.
    pub fn as_slice(&self) -> &[T] {
        &self.items[..self.len]
    }

    /// Number of elements.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The last element, mutably.
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.items[..self.len].last_mut()
    }
}
