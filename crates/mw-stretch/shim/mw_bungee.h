// mw_bungee.h: narrow C API over Bungee's grain stretcher for mw-stretch (DESIGN.md §4.5).
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Rules: every function is noexcept; no C++ exception ever crosses this boundary (they are caught and turned into
// MW_BUNGEE_ERR_* codes); no callbacks into the caller; all buffers are owned by whoever allocated them.
// A handle is used by one thread at a time (it may move between threads); different handles are independent.
#pragma once
#include <stdint.h>

#ifdef __cplusplus
#	define MW_NOEXCEPT noexcept
extern "C" {
#else
#	define MW_NOEXCEPT
#endif

typedef struct mw_bungee mw_bungee;

enum {
	MW_BUNGEE_OK = 0,
	MW_BUNGEE_ERR_ARG = -1,       // invalid argument (null handle, bad rate/channels, non-finite speed/pitch, ...)
	MW_BUNGEE_ERR_ALLOC = -2,     // std::bad_alloc
	MW_BUNGEE_ERR_EXCEPTION = -3, // any other C++ exception
	MW_BUNGEE_ERR_STATE = -4,     // call sequence violated (process without specify, specify without reset)
};

// One output chunk of synthesised audio. `data` points into the handle and stays valid until the next call on
// the same handle. Channel c, frame i is data[c * channel_stride + i]. `pos_begin` is the source position (input
// frames) of frame 0, `pos_end` the source position of the frame after the last one; NaN marks a chunk that does
// not belong to the current run (pipeline fill after reset).
typedef struct mw_bungee_chunk {
	const float *data;
	int32_t frames;
	intptr_t channel_stride;
	double pos_begin;
	double pos_end;
} mw_bungee_chunk;

// "Basic" / "2.4.39": static strings inside the library.
const char *mw_bungee_edition(void) MW_NOEXCEPT;
const char *mw_bungee_version(void) MW_NOEXCEPT;

// Creates a stretcher with equal input and output rate. Returns MW_BUNGEE_OK and sets *out, or an error code.
int mw_bungee_create(int32_t sample_rate, int32_t channels, mw_bungee **out) MW_NOEXCEPT;
void mw_bungee_destroy(mw_bungee *b) MW_NOEXCEPT;

// Largest input chunk (frames) that mw_bungee_specify can ask for.
int32_t mw_bungee_max_input_frames(const mw_bungee *b) MW_NOEXCEPT;

// Starts a new run whose grains sit at position + k·hop·speed (k ≥ -1: Bungee's one-grain preroll). Forgets all
// previous grains. pitch is a frequency ratio (1 = unchanged). Valid after any error: a grain left half-done
// (specify without process, or an exception inside process) is completed silently first. |position| must not
// exceed INT32_MAX − 2·max_input_frames (Bungee rounds positions to int); larger values give MW_BUNGEE_ERR_ARG.
// After any error code from specify/process, only reset is accepted (others return MW_BUNGEE_ERR_STATE).
int mw_bungee_reset(mw_bungee *b, double position, double speed, double pitch) MW_NOEXCEPT;

// Step 1 of a grain: the input frames [*begin, *end) the next grain needs. MW_BUNGEE_ERR_ARG (without calling
// Bungee) once the run has walked past the position limit of reset.
int mw_bungee_specify(mw_bungee *b, int32_t *begin, int32_t *end) MW_NOEXCEPT;

// Step 2 of a grain: analyse the input (planar: channel c frame i at data[c * channel_stride + i], frame 0 =
// *begin of step 1; mute_head/mute_tail frames at either end are treated as silence and not read), synthesise,
// and advance to the next grain. Fills *out.
int mw_bungee_process(mw_bungee *b, const float *data, intptr_t channel_stride, int32_t mute_head,
	int32_t mute_tail, mw_bungee_chunk *out) MW_NOEXCEPT;

// Scrubbing (random access): sets the source position of the next grain, and the speed hint Bungee uses when it
// cannot derive the speed from the previous grain's position, without forgetting the previous grains. Only
// between grains (after reset or process). Any finite speed (0 = hold, negative = backwards); |position| as for
// reset, else MW_BUNGEE_ERR_ARG (the run stays usable).
int mw_bungee_seek_grain(mw_bungee *b, double position, double speed) MW_NOEXCEPT;

#ifdef __cplusplus
}
#endif
