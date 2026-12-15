"""MelBand-Roformer (mel-band RoPE transformer), inference only.

Vendored from audio-separator 0.49.1 (``uvr_lib_v5/roformer/mel_band_roformer.py``; MIT, see ``__init__.py``;
origin lucidrains/BS-RoFormer). The parameter names match the checkpoints (FV4, dereverb). The mel filter bank is
librosa's ``filters.mel`` (Slaney scale and norm) in numpy, so librosa is not needed.
"""

from functools import partial

import numpy as np
import torch
from einops import pack, rearrange, reduce, repeat, unpack
from torch import nn

from .attend import BandSplit, MaskEstimator, RotaryEmbedding, Transformer

_F_SP = 200.0 / 3  # Slaney: linear below 1 kHz, logarithmic above
_MIN_LOG_HZ = 1000.0
_MIN_LOG_MEL = _MIN_LOG_HZ / _F_SP
_LOGSTEP = np.log(6.4) / 27.0


def _hz_to_mel(f):
    f = np.asanyarray(f, dtype=np.float64)
    mels = f / _F_SP
    log = f >= _MIN_LOG_HZ
    return np.where(log, _MIN_LOG_MEL + np.log(np.maximum(f, 1e-300) / _MIN_LOG_HZ) / _LOGSTEP, mels)


def _mel_to_hz(m):
    m = np.asanyarray(m, dtype=np.float64)
    freqs = _F_SP * m
    log = m >= _MIN_LOG_MEL
    return np.where(log, _MIN_LOG_HZ * np.exp(_LOGSTEP * (m - _MIN_LOG_MEL)), freqs)


def mel_filter_bank(sr, n_fft, n_mels):
    """``librosa.filters.mel(sr=sr, n_fft=n_fft, n_mels=n_mels)`` (fmin 0, fmax sr/2, Slaney), float32."""
    weights = np.zeros((n_mels, 1 + n_fft // 2), dtype=np.float32)
    fftfreqs = np.fft.rfftfreq(n=n_fft, d=1.0 / sr)
    mel_f = _mel_to_hz(np.linspace(_hz_to_mel(0.0), _hz_to_mel(sr / 2.0), n_mels + 2))
    fdiff = np.diff(mel_f)
    ramps = np.subtract.outer(mel_f, fftfreqs)
    for i in range(n_mels):
        lower = -ramps[i] / fdiff[i]
        upper = ramps[i + 2] / fdiff[i + 1]
        weights[i] = np.maximum(0, np.minimum(lower, upper))
    enorm = 2.0 / (mel_f[2: n_mels + 2] - mel_f[:n_mels])
    weights *= enorm[:, np.newaxis]
    return weights


class MelBandRoformer(nn.Module):
    def __init__(self, dim, *, depth, stereo=False, num_stems=1, time_transformer_depth=2, freq_transformer_depth=2,
                 num_bands=60, dim_head=64, heads=8, attn_dropout=0.1, ff_dropout=0.1, flash_attn=True,
                 sample_rate=44100, stft_n_fft=2048, stft_hop_length=512, stft_win_length=2048,
                 stft_normalized=False, mask_estimator_depth=1):
        super().__init__()
        self.stereo = stereo
        self.audio_channels = 2 if stereo else 1
        self.num_stems = num_stems
        self.stft_hop_length = stft_hop_length
        transformer_kwargs = dict(dim=dim, heads=heads, dim_head=dim_head, attn_dropout=attn_dropout,
                                  ff_dropout=ff_dropout, flash_attn=flash_attn)
        time_rotary_embed = RotaryEmbedding(dim=dim_head)
        freq_rotary_embed = RotaryEmbedding(dim=dim_head)
        self.layers = nn.ModuleList([
            nn.ModuleList([
                Transformer(depth=time_transformer_depth, rotary_embed=time_rotary_embed, **transformer_kwargs),
                Transformer(depth=freq_transformer_depth, rotary_embed=freq_rotary_embed, **transformer_kwargs),
            ])
            for _ in range(depth)
        ])
        self.stft_window_fn = partial(torch.hann_window, stft_win_length)
        self.stft_kwargs = dict(n_fft=stft_n_fft, hop_length=stft_hop_length, win_length=stft_win_length,
                                normalized=stft_normalized)
        freqs = stft_n_fft // 2 + 1

        bank = torch.from_numpy(mel_filter_bank(sample_rate, stft_n_fft, num_bands))
        bank[0][0] = 1.0
        bank[-1, -1] = 1.0
        freqs_per_band = bank > 0
        if not freqs_per_band.any(dim=0).all():
            raise ValueError("niet elke frequentie valt in een band")
        freq_indices = repeat(torch.arange(freqs), "f -> b f", b=num_bands)[freqs_per_band]
        if stereo:
            freq_indices = repeat(freq_indices, "f -> f s", s=2)
            freq_indices = rearrange(freq_indices * 2 + torch.arange(2), "f s -> (f s)")
        self.register_buffer("freq_indices", freq_indices, persistent=False)
        self.register_buffer("freqs_per_band", freqs_per_band, persistent=False)
        num_freqs_per_band = reduce(freqs_per_band, "b f -> b", "sum")
        num_bands_per_freq = reduce(freqs_per_band, "b f -> f", "sum")
        self.register_buffer("num_freqs_per_band", num_freqs_per_band, persistent=False)
        self.register_buffer("num_bands_per_freq", num_bands_per_freq, persistent=False)

        dims = tuple(2 * f * self.audio_channels for f in num_freqs_per_band.tolist())
        self.band_split = BandSplit(dim=dim, dim_inputs=dims)
        self.mask_estimators = nn.ModuleList([
            MaskEstimator(dim=dim, dim_inputs=dims, hidden_layers=mask_estimator_depth) for _ in range(num_stems)
        ])

    def forward(self, raw_audio):
        """``raw_audio`` (b, s, t) → (b, s, t') for one stem, (b, n, s, t') for more (t' = hop · ⌊t / hop⌋)."""
        device = raw_audio.device
        if raw_audio.ndim == 2:
            raw_audio = rearrange(raw_audio, "b t -> b 1 t")
        batch, channels, _ = raw_audio.shape
        if channels != self.audio_channels:
            raise ValueError(f"het model verwacht {self.audio_channels} kanalen, niet {channels}")

        raw_audio, packed_shape = pack([raw_audio], "* t")
        stft_window = self.stft_window_fn(device=device)
        stft_repr = torch.stft(raw_audio, **self.stft_kwargs, window=stft_window, return_complex=True)
        stft_repr = torch.view_as_real(stft_repr)
        stft_repr = unpack(stft_repr, packed_shape, "* f t c")[0]
        # Stereo merged into the frequency axis (frequency leading) for the band split.
        stft_repr = rearrange(stft_repr, "b s f t c -> b (f s) t c")
        batch_arange = torch.arange(batch, device=device)[..., None]
        x = stft_repr[batch_arange, self.freq_indices]
        x = rearrange(x, "b f t c -> b t (f c)")
        x = self.band_split(x)

        for time_transformer, freq_transformer in self.layers:
            x = rearrange(x, "b t f d -> b f t d")
            x, ps = pack([x], "* t d")
            x = time_transformer(x)
            (x,) = unpack(x, ps, "* t d")
            x = rearrange(x, "b f t d -> b t f d")
            x, ps = pack([x], "* f d")
            x = freq_transformer(x)
            (x,) = unpack(x, ps, "* f d")

        masks = torch.stack([fn(x) for fn in self.mask_estimators], dim=1)
        masks = rearrange(masks, "b n t (f c) -> b n f t c", c=2)
        stft_repr = rearrange(stft_repr, "b f t c -> b 1 f t c")
        stft_repr = torch.view_as_complex(stft_repr)
        masks = torch.view_as_complex(masks).type(stft_repr.dtype)
        # Bands overlap: every frequency gets the mean of the masks of its bands.
        scatter_indices = repeat(self.freq_indices, "f -> b n f t", b=batch, n=self.num_stems, t=stft_repr.shape[-1])
        stft_repr_expanded = repeat(stft_repr, "b 1 ... -> b n ...", n=self.num_stems)
        masks_summed = torch.zeros_like(stft_repr_expanded).scatter_add_(2, scatter_indices, masks)
        denom = repeat(self.num_bands_per_freq, "f -> (f r) 1", r=channels)
        stft_repr = stft_repr * (masks_summed / denom.clamp(min=1e-8))
        stft_repr = rearrange(stft_repr, "b n (f s) t -> (b n s) f t", s=self.audio_channels)
        recon_audio = torch.istft(stft_repr, **self.stft_kwargs, window=stft_window, return_complex=False)
        recon_audio = rearrange(recon_audio, "(b n s) t -> b n s t", b=batch, s=self.audio_channels,
                                n=self.num_stems)
        if self.num_stems == 1:
            recon_audio = rearrange(recon_audio, "b 1 s t -> b s t")
        return recon_audio
