// arm_neon.h for wasm32 (W0 spike): the NEON intrinsics pffft uses, on wasm SIMD128.
// pffft picks its NEON path when __wasm_simd128__ is defined (Emscripten ships an arm_neon.h; wasi-sdk does not).
#pragma once
#include <wasm_simd128.h>

typedef v128_t float32x4_t;
typedef struct { float32x4_t val[2]; } float32x4x2_t;
typedef v128_t float32x2_t; // only the low 64 bits are meaningful

static inline float32x4_t vdupq_n_f32(float x) { return wasm_f32x4_splat(x); }
static inline float32x4_t vmulq_f32(float32x4_t a, float32x4_t b) { return wasm_f32x4_mul(a, b); }
static inline float32x4_t vaddq_f32(float32x4_t a, float32x4_t b) { return wasm_f32x4_add(a, b); }
static inline float32x4_t vsubq_f32(float32x4_t a, float32x4_t b) { return wasm_f32x4_sub(a, b); }
// c + a·b, not fused (as NEON vmla)
static inline float32x4_t vmlaq_f32(float32x4_t c, float32x4_t a, float32x4_t b) { return wasm_f32x4_add(c, wasm_f32x4_mul(a, b)); }
static inline float32x4_t vld1q_dup_f32(const float *p) { return wasm_v128_load32_splat(p); }
static inline float32x4x2_t vzipq_f32(float32x4_t a, float32x4_t b)
{
	float32x4x2_t r;
	r.val[0] = wasm_i32x4_shuffle(a, b, 0, 4, 1, 5);
	r.val[1] = wasm_i32x4_shuffle(a, b, 2, 6, 3, 7);
	return r;
}
static inline float32x4x2_t vuzpq_f32(float32x4_t a, float32x4_t b)
{
	float32x4x2_t r;
	r.val[0] = wasm_i32x4_shuffle(a, b, 0, 2, 4, 6);
	r.val[1] = wasm_i32x4_shuffle(a, b, 1, 3, 5, 7);
	return r;
}
static inline float32x2_t vget_low_f32(float32x4_t a) { return a; }
static inline float32x2_t vget_high_f32(float32x4_t a) { return wasm_i32x4_shuffle(a, a, 2, 3, 2, 3); }
static inline float32x4_t vcombine_f32(float32x2_t lo, float32x2_t hi) { return wasm_i32x4_shuffle(lo, hi, 0, 1, 4, 5); }
