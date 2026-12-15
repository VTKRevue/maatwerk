"""Loading a Roformer and running it over a whole song in chunks (DESIGN.md §6.3 "Roformer worker").

Chunks of the model's trained length (``spec.chunk``), ``spec.overlap`` of them over every sample (step = chunk //
overlap; the last chunk ends at the song's end), each weighted by a Hann window with a floor of 1e-4 and the sum
divided by the sum of the weights (normalized overlap-add): no seams at the chunk edges (audio-separator's Hamming
window does not go to 0 and left a soft tick at every edge), and the first and last samples of the song stay whole.
No peak normalization, float32 throughout: the outputs keep the scale of the input. A chunk shorter than the model's
length (a song shorter than one chunk) or a length that is no multiple of the STFT hop is zero-padded and the output
cropped. Same chunk schedule and weighting as ``pipeline/septest/separate.py`` (audio-separator with the Hann
window), so the result matches it.
"""

import contextlib
import math

import numpy as np
import torch
from torch import nn

from .bs_roformer import BSRoformer
from .configs import ModelSpec
from .mel_band_roformer import MelBandRoformer

WINDOW_FLOOR = 1e-4


@contextlib.contextmanager
def _no_init():
    """Skips the random initialisation of the Linear layers: their (untouched) memory is replaced by the
    checkpoint's right after, so it never becomes resident."""
    saved = nn.Linear.reset_parameters
    nn.Linear.reset_parameters = lambda self: None
    try:
        yield
    finally:
        nn.Linear.reset_parameters = saved


def load(spec: ModelSpec, path) -> nn.Module:
    """The model of ``spec`` with the weights of ``path``, in eval mode. The checkpoint is memory-mapped and its
    tensors become the parameters (no copy): the weights are file pages, read as the first chunk needs them."""
    with _no_init():
        model = (BSRoformer if spec.arch == "bs" else MelBandRoformer)(**spec.kwargs)
    state = torch.load(path, map_location="cpu", weights_only=True, mmap=True)
    if isinstance(state, dict) and "state_dict" in state:
        state = state["state_dict"]
    elif isinstance(state, dict) and "model" in state and isinstance(state["model"], dict):
        state = state["model"]
    model.load_state_dict(state, strict=True, assign=True)
    return model.eval()


def window(n: int) -> torch.Tensor:
    """Symmetric Hann window of ``n`` samples (scipy's ``hann(n, sym=True)``) with a floor of 1e-4, float32."""
    if n == 1:
        w = np.ones(1)
    else:
        w = 0.5 + 0.5 * np.cos(np.linspace(-np.pi, np.pi, n))
    return torch.tensor(np.maximum(w, WINDOW_FLOOR), dtype=torch.float32)


def chunk_starts(length: int, chunk: int, step: int) -> list:
    """Chunk start positions: every ``step`` samples, the last one ending at ``length`` (never repeated)."""
    starts = []
    for offset in range(0, length, step):
        if offset + chunk >= length:
            tail = max(length - chunk, 0)
            if not starts or starts[-1] != tail:
                starts.append(tail)
            break
        starts.append(offset)
    return starts


def demix(model: nn.Module, spec: ModelSpec, mix: torch.Tensor, on_chunk=None) -> torch.Tensor:
    """Runs ``model`` over ``mix`` (channels × samples, float32; stereo) → (stems × channels × samples).

    ``on_chunk(done, total)`` is called before every chunk (``done`` chunks finished) and after the last; it may
    raise to stop (the cancel check).
    """
    channels, length = mix.shape
    chunk, step = spec.chunk, spec.chunk // spec.overlap
    padded = math.ceil(chunk / spec.hop) * spec.hop
    w = window(chunk)
    starts = chunk_starts(length, chunk, step)
    result = torch.zeros((len(spec.stems), channels, length), dtype=torch.float32)
    counter = torch.zeros(length, dtype=torch.float32)
    with torch.inference_mode():
        for i, start in enumerate(starts):
            if on_chunk is not None:
                on_chunk(i, len(starts))
            part = mix[:, start:start + chunk]
            n = part.shape[-1]
            if n < padded:
                part = torch.nn.functional.pad(part, (0, padded - n))
            x = model(part[None])[0]
            if x.ndim == 2:
                x = x[None]
            result[..., start:start + n] += x[..., :n] * w[:n]
            counter[start:start + n] += w[:n]
            del x
    if on_chunk is not None:
        on_chunk(len(starts), len(starts))
    result.div_(counter.clamp_(min=1e-10))
    return result
