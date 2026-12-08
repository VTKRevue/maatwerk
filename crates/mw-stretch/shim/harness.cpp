// harness.cpp: drives the shim (mw_bungee.h) the way mw-stretch does, for sanitizer and allocation checks.
// SPDX-License-Identifier: GPL-2.0-or-later
//
// Built and run by crates/mw-stretch/asan.sh in two variants:
//   asan  : -fsanitize=address,leak (+ UBSan); any memory error or leak aborts / fails the run.
//   count : replaces global operator new and builds Bungee with BUNGEE_SELF_TEST=1 and EIGEN_RUNTIME_NO_MALLOC, so
//           an Eigen heap allocation inside a grain call trips Bungee's assertion and every operator new is counted;
//           steady-state grains must not allocate.
#include "mw_bungee.h"

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <csignal>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <new>
#include <vector>

#ifdef MW_COUNT_NEW
static std::atomic<long> newCount{0};
void *operator new(std::size_t n)
{
	newCount.fetch_add(1, std::memory_order_relaxed);
	if (void *p = std::malloc(n ? n : 1))
		return p;
	throw std::bad_alloc();
}
void operator delete(void *p) noexcept { std::free(p); }
void operator delete(void *p, std::size_t) noexcept { std::free(p); }
static long news() { return newCount.load(); }
#else
static long news() { return 0; }
#endif

static int failures = 0;

// Parameters of the run in progress, printed if Bungee's self test traps (count variant).
static volatile double curRate, curAt, curSpeed, curPitch;
static volatile int curGrain;
extern "C" void onTrap(int sig)
{
	std::fprintf(stderr, "harness: signal %d during run rate=%g at=%g speed=%g pitch=%g (ratio) grain=%d\n", sig, curRate,
		curAt, curSpeed, curPitch, curGrain);
	std::_Exit(2);
}
#define CHECK(cond) \
	do \
	{ \
		if (!(cond)) \
		{ \
			std::fprintf(stderr, "CHECK failed: %s (line %d)\n", #cond, __LINE__); \
			++failures; \
		} \
	} while (0)

struct Source
{
	int len;
	std::vector<float> planar; // channel c at [c * len, (c + 1) * len)
	explicit Source(int rate, double seconds) :
		len(int(rate * seconds)), planar(2 * size_t(len))
	{
		unsigned s = 12345;
		for (int i = 0; i < len; ++i)
			for (int c = 0; c < 2; ++c)
			{
				s = s * 1103515245u + 12345u;
				const float noise = float((s >> 9) & 0xffff) / 65536.f - 0.5f;
				planar[size_t(c) * len + i] = 0.3f * std::sin(6.2831853f * (220.f + 110.f * c) * i / rate) + 0.2f * noise;
			}
	}
};

// One run: reset + `grains` grains; reads every output sample (so ASan checks the chunk bounds).
static double run(mw_bungee *b, const Source &src, std::vector<float> &scratch, int stride, double at, double speed,
	double pitch, int grains, long *newsInSteadyState = nullptr)
{
	curAt = at;
	curSpeed = speed;
	curPitch = pitch;
	CHECK(mw_bungee_reset(b, at, speed, pitch) == MW_BUNGEE_OK);
	double sum = 0;
	long before = 0;
	for (int g = 0; g < grains; ++g)
	{
		curGrain = g;
		if (g == 8)
			before = news();
		int32_t begin = 0, end = 0;
		CHECK(mw_bungee_specify(b, &begin, &end) == MW_BUNGEE_OK);
		const int n = end - begin;
		CHECK(n >= 0 && n <= stride);
		for (int c = 0; c < 2; ++c)
			for (int i = 0; i < n; ++i)
			{
				const long idx = long(begin) + i;
				scratch[size_t(c) * stride + i] = idx >= 0 && idx < src.len ? src.planar[size_t(c) * src.len + idx] : 0.f;
			}
		const int muteHead = std::clamp(-begin, 0, n);
		const int muteTail = std::clamp(end - src.len, 0, n - muteHead);
		mw_bungee_chunk chunk{};
		CHECK(mw_bungee_process(b, scratch.data(), stride, muteHead, muteTail, &chunk) == MW_BUNGEE_OK);
		for (int c = 0; c < 2; ++c)
			for (int i = 0; i < chunk.frames; ++i)
				sum += chunk.data[c * chunk.channel_stride + i];
	}
	if (newsInSteadyState)
		*newsInSteadyState += news() - before;
	return sum;
}

int main()
{
	// Argument validation and call-sequence errors.
	mw_bungee *b = nullptr;
	CHECK(mw_bungee_create(1000, 2, &b) == MW_BUNGEE_ERR_ARG && !b);
	CHECK(mw_bungee_create(48000, 3, &b) == MW_BUNGEE_ERR_ARG && !b);
	CHECK(mw_bungee_create(48000, 2, nullptr) == MW_BUNGEE_ERR_ARG);
	CHECK(mw_bungee_create(48000, 2, &b) == MW_BUNGEE_OK && b);
	int32_t x, y;
	CHECK(mw_bungee_specify(b, &x, &y) == MW_BUNGEE_ERR_STATE);
	float dummy[4]{};
	mw_bungee_chunk chunk{};
	CHECK(mw_bungee_process(b, dummy, 2, 0, 0, &chunk) == MW_BUNGEE_ERR_STATE);
	CHECK(mw_bungee_reset(b, NAN, 1., 1.) == MW_BUNGEE_ERR_ARG);
	CHECK(mw_bungee_reset(b, 0., 0., 1.) == MW_BUNGEE_ERR_ARG);
	CHECK(mw_bungee_reset(b, 0., 1., -1.) == MW_BUNGEE_ERR_ARG);
	mw_bungee_destroy(b);
	mw_bungee_destroy(nullptr);

	double sink = 0;
	long steadyNews = 0, steadyRuns = 0;

	// Error-then-reset sequences. Bungee std::abort()s on out-of-order grain calls (also in release builds), so a
	// reset after an interrupted grain must complete it first; each case ends with a normal run on the same handle.
	{
		const Source src(48000, 2.0);
		CHECK(mw_bungee_create(48000, 2, &b) == MW_BUNGEE_OK);
		const int stride = mw_bungee_max_input_frames(b);
		std::vector<float> scratch(2 * size_t(stride));
		const double limit = double(INT32_MAX) - 2.0 * stride;
		// 1. specify succeeded, caller rejects the grain and never calls process (Rust's chunk-size check).
		for (double pitch : {1., 1.5, 0.7}) // pitch != 1 completes the grain through Bungee's resampler
		{
			CHECK(mw_bungee_reset(b, 1000., 1., pitch) == MW_BUNGEE_OK);
			CHECK(mw_bungee_specify(b, &x, &y) == MW_BUNGEE_OK);
			CHECK(mw_bungee_specify(b, &x, &y) == MW_BUNGEE_ERR_STATE);
			sink += run(b, src, scratch, stride, 2000., 0.5, pitch, 12);
		}
		// 2. process rejected before Bungee is called (bad mute count): the grain stays specified.
		CHECK(mw_bungee_reset(b, 500., 0.75, 1.) == MW_BUNGEE_OK);
		CHECK(mw_bungee_specify(b, &x, &y) == MW_BUNGEE_OK);
		CHECK(mw_bungee_process(b, scratch.data(), stride, -1, 0, &chunk) == MW_BUNGEE_ERR_ARG);
		sink += run(b, src, scratch, stride, 700., 1., 1., 12);
		// 3. positions Bungee cannot represent are refused by reset; the handle is idle until the next reset.
		for (double at : {2147483000., -2147483000., double(INT32_MAX), 9.2e18, limit + 1.})
		{
			CHECK(mw_bungee_reset(b, at, 1., 1.) == MW_BUNGEE_ERR_ARG);
			CHECK(mw_bungee_specify(b, &x, &y) == MW_BUNGEE_ERR_STATE);
		}
		sink += run(b, src, scratch, stride, 1000., 1., 1., 12);
		// 4. a run that walks past the limit: specify refuses (Bungee untouched), then only reset is accepted.
		CHECK(mw_bungee_reset(b, limit - 4. * stride, 2., 1.) == MW_BUNGEE_OK);
		int grains = 0;
		for (; grains < 1000; ++grains)
		{
			if (mw_bungee_specify(b, &x, &y) != MW_BUNGEE_OK)
				break;
			CHECK(y - x <= stride);
			CHECK(mw_bungee_process(b, scratch.data(), stride, y - x, 0, &chunk) == MW_BUNGEE_OK);
		}
		CHECK(grains > 0 && grains < 1000);
		CHECK(mw_bungee_specify(b, &x, &y) == MW_BUNGEE_ERR_STATE);
		CHECK(mw_bungee_process(b, scratch.data(), stride, 0, 0, &chunk) == MW_BUNGEE_ERR_STATE);
		sink += run(b, src, scratch, stride, 1000., 1., 1., 12);
		mw_bungee_destroy(b);
	}

	const double speeds[] = {0.05, 0.1, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0};
	const double pitches[] = {0., 0., 0., 2., -3., 12., -12., 7.};
	std::signal(SIGILL, onTrap);
	std::signal(SIGTRAP, onTrap);
	for (int rate : {44100, 48000, 96000})
	{
		curRate = rate;
		const Source src(rate, 6.0);
		CHECK(mw_bungee_create(rate, 2, &b) == MW_BUNGEE_OK);
		const int stride = mw_bungee_max_input_frames(b);
		std::vector<float> scratch(2 * size_t(stride));
		// 1000 resets on one instance: random-ish positions incl. before the start and past the end.
		for (int i = 0; i < 1000; ++i)
		{
			const double at = std::fmod(i * 7919.37, src.len + 20000.) - 10000.;
			const double speed = speeds[i % 8], pitch = std::pow(2., pitches[(i / 8) % 8] / 12.);
			sink += run(b, src, scratch, stride, at, speed, pitch, 24, &steadyNews);
			++steadyRuns;
		}
		mw_bungee_destroy(b);
	}
	// 1000 × create/destroy with a short run.
	{
		const Source src(48000, 1.0);
		curRate = 48000;
		for (int i = 0; i < 1000; ++i)
		{
			CHECK(mw_bungee_create(48000, 2, &b) == MW_BUNGEE_OK);
			const int stride = mw_bungee_max_input_frames(b);
			std::vector<float> scratch(2 * size_t(stride));
			sink += run(b, src, scratch, stride, i * 13.0 - 3000, speeds[i % 8], 1., 6);
			mw_bungee_destroy(b);
		}
	}
	std::printf("harness: %s %s, sink %.3f, %ld runs, operator new calls in steady-state grains: %ld%s\n",
		mw_bungee_edition(), mw_bungee_version(), sink, steadyRuns, steadyNews,
#ifdef MW_COUNT_NEW
		""
#else
		" (not counted in this build)"
#endif
	);
#ifdef MW_COUNT_NEW
	CHECK(steadyNews == 0);
#endif
	if (failures)
		std::fprintf(stderr, "harness: %d check(s) failed\n", failures);
	return failures ? 1 : 0;
}
