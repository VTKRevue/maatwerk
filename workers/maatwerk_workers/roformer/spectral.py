"""Time-frequency post-processing of separated stems (DESIGN.md §6.3 "Roformer worker").

STFT 4096 / hop 1024, periodic Hann window, zero padding at the edges (scipy's ``stft`` defaults as used by
``pipeline/septest/assemble.py``), perfect reconstruction (the same maths as ``torch.stft``/``torch.istft`` with
``center=True``). Every operation here is per time-frequency cell, so the song is processed one channel and one
block of STFT frames at a time (:func:`_blockwise`): the working memory is a few blocks of spectra (tens of MB),
not whole-song spectra. A 6-minute song's consistency stage adds ±0,1 GB; it added ±1,5 GB with whole-channel
spectra (measured, DESIGN §6.3).
"""

import torch

NFFT, HOP = 4096, 1024
OVERLAPS = NFFT // HOP
BLOCK_FRAMES = 512  # ±12 s of audio per block


def _window() -> torch.Tensor:
    return torch.hann_window(NFFT, periodic=True)


def _envelope(start: int, count: int, frames: int, window_sq: torch.Tensor) -> torch.Tensor:
    """Σ window² of every frame (of ``frames``) at the padded positions ``start … start + count``: what the
    overlap-add of the windowed frames is divided by (``torch.istft``'s window envelope)."""
    pos = torch.arange(start, start + count)
    env = torch.zeros(count)
    for r in range(OVERLAPS):
        j = pos // HOP - r
        ok = (j >= 0) & (j < frames)
        env[ok] += window_sq[(pos - j * HOP)[ok]]
    return env


def _blockwise(inputs: list, outputs: list, fn) -> None:
    """For one channel: ``outputs[i] = istft(fn(stft(inputs))[i])``, one block of frames at a time.

    ``inputs`` and ``outputs`` are 1-D tensors of the same length; an output may be one of the inputs (written in
    place): block b reads the samples from the first padded position of its frames on, and only samples before
    that position are written by then (finished, no later frame touches them). ``fn(specs)`` gets the inputs'
    spectra (frames × bins, complex64) of a block and returns one spectrum per output.
    """
    length = inputs[0].shape[0]
    frames = 1 + length // HOP
    pad = NFFT // 2
    win = _window()
    window_sq = win * win
    tails = [torch.zeros(NFFT - HOP) for _ in outputs]  # overlap-add carried into the next block
    for f0 in range(0, frames, BLOCK_FRAMES):
        f1 = min(frames, f0 + BLOCK_FRAMES)
        n = f1 - f0
        span = (n - 1) * HOP + NFFT  # padded positions f0·HOP … f0·HOP + span
        lo = f0 * HOP - pad  # sample index of the first padded position
        a, b = max(0, lo), min(length, lo + span)
        specs = []
        for x in inputs:
            seg = torch.zeros(span)
            seg[a - lo:b - lo] = x[a:b]
            specs.append(torch.fft.rfft(seg.unfold(0, NFFT, HOP) * win, dim=-1))
            del seg
        results = fn(specs)
        del specs
        # Finished after this block: padded positions f0·HOP … f1·HOP (the last block: all of them).
        done = span if f1 == frames else n * HOP
        env = _envelope(f0 * HOP, done, frames, window_sq)
        for k, (spec, out) in enumerate(zip(results, outputs)):
            acc = torch.zeros(span)
            acc[:NFFT - HOP] = tails[k]
            y = torch.fft.irfft(spec, n=NFFT, dim=-1) * win
            for r in range(OVERLAPS):
                acc[r * HOP:r * HOP + n * HOP].view(n, HOP).add_(y[:, r * HOP:(r + 1) * HOP])
            del y
            ca, cb = max(0, lo), min(length, lo + done)
            if cb > ca:
                out[ca:cb] = acc[ca - lo:cb - lo] / env[ca - lo:cb - lo]
            if f1 < frames:
                tails[k] = acc[n * HOP:].clone()
        del results


def consistent(target: torch.Tensor, stems: dict, rest: str = "other") -> dict:
    """Stems (name → channels × samples) that sum to ``target`` exactly (mixture consistency).

    Per channel and time-frequency cell the difference between ``target`` and the sum of the stems is shared over
    the stems by their power in that cell; what is left after the inverse STFT (rounding) goes to ``rest``.
    The stems are changed in place and returned.
    """
    names = list(stems)

    def share(specs):
        residual, parts = specs[0], specs[1:]
        power = torch.zeros(residual.shape, dtype=torch.float32)
        for s in parts:
            residual -= s
            power.addcmul_(s.real, s.real).addcmul_(s.imag, s.imag)
        power = torch.where(power > 0, power, torch.ones_like(power))
        p_k = torch.empty_like(power)
        for s in parts:
            # share = P_k / P ≤ 1 first: residual / P can overflow where P is tiny (a denormal), and inf × 0 = NaN.
            torch.mul(s.real, s.real, out=p_k).addcmul_(s.imag, s.imag).div_(power)
            s.real.addcmul_(residual.real, p_k)
            s.imag.addcmul_(residual.imag, p_k)
        return parts

    for ch in range(target.shape[0]):
        _blockwise([target[ch]] + [stems[k][ch] for k in names], [stems[k][ch] for k in names], share)
        left = target[ch].clone()
        for k in names:
            left -= stems[k][ch]
        stems[rest][ch] += left
        del left
    return stems


def ratio_masked(dry: torch.Tensor, wet: torch.Tensor, parts: list) -> list:
    """Each of ``parts`` (channels × samples) multiplied per STFT cell by min(1, |dry| / |wet|) (0 where the wet
    signal is silent): the dry versions of parts of ``wet``."""
    out = [torch.zeros_like(p) for p in parts]

    def mask(specs):
        d, v = specs[0].abs(), specs[1].abs()
        m = torch.where(v > 0, torch.clamp(d / torch.where(v > 0, v, torch.ones_like(v)), max=1.0),
                        torch.zeros_like(v))
        return [s * m for s in specs[2:]]

    for ch in range(wet.shape[0]):
        _blockwise([dry[ch], wet[ch]] + [p[ch] for p in parts], [o[ch] for o in out], mask)
    return out
