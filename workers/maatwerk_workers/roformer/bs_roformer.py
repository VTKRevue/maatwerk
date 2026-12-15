"""BS-Roformer (band-split RoPE transformer), inference only.

Vendored from audio-separator 0.49.1 (``uvr_lib_v5/roformer/bs_roformer.py``; MIT, see ``__init__.py``; origin
lucidrains/BS-RoFormer). The parameter names match the checkpoints (SW, karaoke).
"""

from functools import partial

import torch
from einops import pack, rearrange, unpack
from torch import nn

from .attend import BandSplit, MaskEstimator, RMSNorm, RotaryEmbedding, Transformer


class BSRoformer(nn.Module):
    def __init__(self, dim, *, depth, freqs_per_bands, stereo=False, num_stems=1, time_transformer_depth=2,
                 freq_transformer_depth=2, linear_transformer_depth=0, dim_head=64, heads=8, attn_dropout=0.0,
                 ff_dropout=0.0, flash_attn=True, mlp_expansion_factor=4, stft_n_fft=2048, stft_hop_length=512,
                 stft_win_length=2048, stft_normalized=False, mask_estimator_depth=2):
        super().__init__()
        if linear_transformer_depth:
            raise ValueError("linear attention wordt niet ondersteund")
        self.stereo = stereo
        self.audio_channels = 2 if stereo else 1
        self.num_stems = num_stems
        self.stft_hop_length = stft_hop_length
        transformer_kwargs = dict(dim=dim, heads=heads, dim_head=dim_head, attn_dropout=attn_dropout,
                                  ff_dropout=ff_dropout, flash_attn=flash_attn, norm_output=False)
        time_rotary_embed = RotaryEmbedding(dim=dim_head)
        freq_rotary_embed = RotaryEmbedding(dim=dim_head)
        self.layers = nn.ModuleList([
            nn.ModuleList([
                Transformer(depth=time_transformer_depth, rotary_embed=time_rotary_embed, **transformer_kwargs),
                Transformer(depth=freq_transformer_depth, rotary_embed=freq_rotary_embed, **transformer_kwargs),
            ])
            for _ in range(depth)
        ])
        self.final_norm = RMSNorm(dim)
        self.stft_kwargs = dict(n_fft=stft_n_fft, hop_length=stft_hop_length, win_length=stft_win_length,
                                normalized=stft_normalized)
        self.stft_window_fn = partial(torch.hann_window, stft_win_length)
        freqs = stft_n_fft // 2 + 1
        if len(freqs_per_bands) < 2 or sum(freqs_per_bands) != freqs:
            raise ValueError(f"de banden moeten samen {freqs} frequenties tellen")
        dims = tuple(2 * f * self.audio_channels for f in freqs_per_bands)
        self.band_split = BandSplit(dim=dim, dim_inputs=dims)
        self.mask_estimators = nn.ModuleList([
            MaskEstimator(dim=dim, dim_inputs=dims, hidden_layers=mask_estimator_depth - 1,
                          mlp_expansion_factor=mlp_expansion_factor)
            for _ in range(num_stems)
        ])

    def forward(self, raw_audio):
        """``raw_audio`` (b, s, t) → (b, s, t') for one stem, (b, n, s, t') for more (t' = hop · ⌊t / hop⌋)."""
        device = raw_audio.device
        if raw_audio.ndim == 2:
            raw_audio = rearrange(raw_audio, "b t -> b 1 t")
        channels = raw_audio.shape[1]
        if channels != self.audio_channels:
            raise ValueError(f"het model verwacht {self.audio_channels} kanalen, niet {channels}")

        raw_audio, packed_shape = pack([raw_audio], "* t")
        stft_window = self.stft_window_fn(device=device)
        stft_repr = torch.stft(raw_audio, **self.stft_kwargs, window=stft_window, return_complex=True)
        stft_repr = torch.view_as_real(stft_repr)
        stft_repr = unpack(stft_repr, packed_shape, "* f t c")[0]
        # Stereo merged into the frequency axis (frequency leading) for the band split.
        stft_repr = rearrange(stft_repr, "b s f t c -> b (f s) t c")
        x = rearrange(stft_repr, "b f t c -> b t (f c)")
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

        x = self.final_norm(x)
        mask = torch.stack([fn(x) for fn in self.mask_estimators], dim=1)
        mask = rearrange(mask, "b n t (f c) -> b n f t c", c=2)
        stft_repr = rearrange(stft_repr, "b f t c -> b 1 f t c")
        stft_repr = torch.view_as_complex(stft_repr) * torch.view_as_complex(mask)
        stft_repr = rearrange(stft_repr, "b n (f s) t -> (b n s) f t", s=self.audio_channels)
        recon_audio = torch.istft(stft_repr, **self.stft_kwargs, window=stft_window, return_complex=False)
        recon_audio = rearrange(recon_audio, "(b n s) t -> b n s t", s=self.audio_channels, n=self.num_stems)
        if self.num_stems == 1:
            recon_audio = rearrange(recon_audio, "b 1 s t -> b s t")
        return recon_audio
