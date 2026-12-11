// mw_bungee.cpp: implementation of mw_bungee.h on top of Bungee's C++ API (Bungee::Stretcher<Basic>).
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Exception safety: every entry point is noexcept and wraps its body in guard(), which maps exceptions to error
// codes. Bungee itself never throws on valid input; the realistic case is std::bad_alloc from create().
// Call order: Bungee std::abort()s when specifyGrain/analyseGrain/synthesiseGrain are called out of order, even in
// release builds. The shim mirrors that state (mw_bungee::phase), refuses out-of-order calls with
// MW_BUNGEE_ERR_STATE, and reset() first completes a grain left half-done by an error, so no call sequence through
// this API can reach the abort.
#include "mw_bungee.h"

#include <bungee/Bungee.h>

#include <cmath>
#include <limits>
#include <new>

struct mw_bungee
{
	Bungee::Stretcher<Bungee::Basic> stretcher;
	Bungee::Request request{};
	// Largest |position| a grain may have: Bungee converts positions with int(round(position)) and adds half a
	// chunk, so anything near 2^31 overflows (UB, garbage chunk bounds).
	double maxPosition;
	// Grains processed since the last reset. The output chunk of grain n spans the positions of grains n-2..n-1
	// and its overlap-add sum still holds grain n-3, so chunks are only reported valid from n = 3 on (before that
	// they contain pipeline fill from the previous run).
	long processed = 0;
	// Mirror of Bungee's call-order state (Instrumentation::expected): the Bungee call expected next,
	// 0 = specifyGrain, 1 = analyseGrain, 2 = synthesiseGrain. Bungee std::abort()s (also in release builds) on
	// any other call, so it is updated right before each call (Bungee advances its own counter on entry, before
	// anything can throw) and reset() completes a pending grain first.
	int phase = 0;
	// reset() succeeded and no error has happened since: specify/process may be called.
	bool running = false;

	mw_bungee(int32_t sampleRate, int32_t channels) :
		stretcher(Bungee::SampleRates{sampleRate, sampleRate}, channels, 0),
		maxPosition(double(std::numeric_limits<int32_t>::max()) - 2.0 * stretcher.maxInputFrameCount())
	{
	}

	// Brings Bungee back to "expecting specifyGrain" after an interrupted grain: a grain that was specified but
	// not analysed is analysed with all input muted (data == nullptr: Bungee mutes the whole chunk), and an
	// analysed grain is synthesised into a discarded chunk. Positions are always within maxPosition here
	// (specify checks before calling Bungee), so this is an ordinary silent grain.
	void completePendingGrain()
	{
		if (phase == 1)
		{
			phase = 2;
			stretcher.analyseGrain(nullptr, 0, 0, 0);
		}
		if (phase == 2)
		{
			phase = 0;
			Bungee::OutputChunk discarded{};
			stretcher.synthesiseGrain(discarded);
		}
	}
};

namespace {

constexpr long firstValidGrain = 3;

template <class F>
int guard(F &&f) noexcept
{
#if !defined(__cpp_exceptions)
	// Built without exceptions (WebAssembly, WEB-CONCEPT.md): Bungee itself never throws; an allocation failure traps.
	return f();
#else
	try
	{
		return f();
	}
	catch (const std::bad_alloc &)
	{
		return MW_BUNGEE_ERR_ALLOC;
	}
	catch (...)
	{
		return MW_BUNGEE_ERR_EXCEPTION;
	}
#endif
}

} // namespace

extern "C" {

const char *mw_bungee_edition(void) noexcept
{
	return Bungee::Stretcher<Bungee::Basic>::edition();
}

const char *mw_bungee_version(void) noexcept
{
	return Bungee::Stretcher<Bungee::Basic>::version();
}

int mw_bungee_create(int32_t sample_rate, int32_t channels, mw_bungee **out) noexcept
{
	if (!out)
		return MW_BUNGEE_ERR_ARG;
	*out = nullptr;
	// Bungee's own CLI accepts 8 kHz..384 kHz; the engine only ever uses 1 or 2 channels.
	if (sample_rate < 8000 || sample_rate > 384000 || channels < 1 || channels > 2)
		return MW_BUNGEE_ERR_ARG;
	return guard([&] {
		*out = new mw_bungee(sample_rate, channels);
		return MW_BUNGEE_OK;
	});
}

void mw_bungee_destroy(mw_bungee *b) noexcept
{
	delete b; // ~Stretcher is noexcept (destructor) and only frees memory
}

int32_t mw_bungee_max_input_frames(const mw_bungee *b) noexcept
{
	return b ? b->stretcher.maxInputFrameCount() : 0;
}

int mw_bungee_reset(mw_bungee *b, double position, double speed, double pitch) noexcept
{
	if (!b)
		return MW_BUNGEE_ERR_ARG;
	b->running = false;
	// Whatever happened before (error after specify, exception inside process), Bungee must expect specifyGrain.
	if (const int rc = guard([&] {
			b->completePendingGrain();
			return MW_BUNGEE_OK;
		});
		rc != MW_BUNGEE_OK)
		return rc;
	if (!std::isfinite(position) || !std::isfinite(speed) || !std::isfinite(pitch) || speed <= 0. || pitch <= 0. ||
		std::abs(position) > b->maxPosition)
		return MW_BUNGEE_ERR_ARG;
	return guard([&] {
		b->request = Bungee::Request{};
		b->request.position = position;
		b->request.speed = speed;
		b->request.pitch = pitch;
		b->request.reset = true;
		b->request.resampleMode = ::resampleMode_autoOut;
		b->stretcher.preroll(b->request); // position -= one input hop; reset = true
		b->processed = 0;
		b->running = true;
		return MW_BUNGEE_OK;
	});
}

int mw_bungee_specify(mw_bungee *b, int32_t *begin, int32_t *end) noexcept
{
	if (!b || !begin || !end)
		return MW_BUNGEE_ERR_ARG;
	if (!b->running || b->phase != 0)
		return MW_BUNGEE_ERR_STATE;
	// A long run can walk the position out of Bungee's int range; stop before calling it (no state change).
	if (!(std::abs(b->request.position) <= b->maxPosition))
	{
		b->running = false;
		return MW_BUNGEE_ERR_ARG;
	}
	return guard([&] {
		b->running = false; // until this call has succeeded
		b->phase = 1;
		const auto chunk = b->stretcher.specifyGrain(b->request);
		*begin = chunk.begin;
		*end = chunk.end;
		b->running = true;
		return MW_BUNGEE_OK;
	});
}

int mw_bungee_process(mw_bungee *b, const float *data, intptr_t channel_stride, int32_t mute_head, int32_t mute_tail,
	mw_bungee_chunk *out) noexcept
{
	if (!b || !data || !out || mute_head < 0 || mute_tail < 0)
		return MW_BUNGEE_ERR_ARG;
	if (!b->running || b->phase != 1)
		return MW_BUNGEE_ERR_STATE;
	return guard([&] {
		b->running = false; // until this call has succeeded
		b->phase = 2;
		b->stretcher.analyseGrain(data, channel_stride, mute_head, mute_tail);
		Bungee::OutputChunk chunk{};
		b->phase = 0;
		b->stretcher.synthesiseGrain(chunk);
		const bool valid = b->processed >= firstValidGrain;
		++b->processed;
		out->data = chunk.data;
		out->frames = chunk.frameCount;
		out->channel_stride = chunk.channelStride;
		out->pos_begin = valid ? chunk.request[Bungee::OutputChunk::begin]->position : std::numeric_limits<double>::quiet_NaN();
		out->pos_end = valid ? chunk.request[Bungee::OutputChunk::end]->position : std::numeric_limits<double>::quiet_NaN();
		b->stretcher.next(b->request);
		b->running = true;
		return MW_BUNGEE_OK;
	});
}

int mw_bungee_seek_grain(mw_bungee *b, double position, double speed) noexcept
{
	if (!b)
		return MW_BUNGEE_ERR_ARG;
	if (!b->running || b->phase != 0)
		return MW_BUNGEE_ERR_STATE;
	if (!std::isfinite(position) || !std::isfinite(speed) || std::abs(position) > b->maxPosition)
		return MW_BUNGEE_ERR_ARG;
	b->request.position = position;
	b->request.speed = speed;
	return MW_BUNGEE_OK;
}

} // extern "C"
