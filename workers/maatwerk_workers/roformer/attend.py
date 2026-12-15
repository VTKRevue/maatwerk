"""Attention, rotary embedding and the blocks both Roformers share.

Vendored from audio-separator 0.49.1 (``uvr_lib_v5/roformer/attend.py``, ``rotary.py`` and the common classes of
``bs_roformer.py``/``mel_band_roformer.py``; MIT, see ``__init__.py``), inference on the CPU only. The rotary
embedding is our own: the maths of rotary-embedding-torch (``RotaryEmbedding(dim)``, ``freqs_for="lang"``,
interleaved pairs, float32 angles), with the parameter ``freqs`` the checkpoints carry.
"""

import torch
import torch.nn.functional as F
from einops import rearrange
from torch import einsum, nn

# Tokens (sequences × length) a transformer handles at once (0 = all at once, as upstream); see Transformer.
TOKENS_PER_PASS = 16384


class Attend(nn.Module):
    """Scaled dot-product attention; ``flash`` uses PyTorch's fused kernel (on the CPU its flash kernel)."""

    def __init__(self, dropout=0.0, flash=False, scale=None):
        super().__init__()
        self.scale = scale
        self.flash = flash

    def forward(self, q, k, v):
        if self.flash:
            return F.scaled_dot_product_attention(q, k, v, dropout_p=0.0, scale=self.scale)
        scale = self.scale if self.scale is not None else q.shape[-1] ** -0.5
        sim = einsum("b h i d, b h j d -> b h i j", q, k) * scale
        return einsum("b h i j, b h j d -> b h i d", sim.softmax(dim=-1), v)


def rotate_half(x):
    x = rearrange(x, "... (d r) -> ... d r", r=2)
    x1, x2 = x.unbind(dim=-1)
    return rearrange(torch.stack((-x2, x1), dim=-1), "... d r -> ... (d r)")


class RotaryEmbedding(nn.Module):
    """Rotary position embedding over the sequence axis (-2) of ``b h n d`` tensors, the whole head rotated."""

    def __init__(self, dim, theta=10000):
        super().__init__()
        freqs = 1.0 / (theta ** (torch.arange(0, dim, 2)[: (dim // 2)].float() / dim))
        self.freqs = nn.Parameter(freqs, requires_grad=False)
        self._cache = {}

    def _angles(self, seq_len, device):
        key = (seq_len, device)
        angles = self._cache.get(key)
        if angles is None:
            positions = torch.arange(seq_len, device=device, dtype=torch.float32)
            angles = einsum("..., f -> ... f", positions, self.freqs.to(torch.float32))
            angles = torch.repeat_interleave(angles, 2, dim=-1)
            self._cache = {key: angles}
        return angles

    def rotate_queries_or_keys(self, t):
        angles = self._angles(t.shape[-2], t.device)
        return t * angles.cos() + rotate_half(t) * angles.sin()


class RMSNorm(nn.Module):
    def __init__(self, dim):
        super().__init__()
        self.scale = dim**0.5
        self.gamma = nn.Parameter(torch.ones(dim))

    def forward(self, x):
        return F.normalize(x, dim=-1) * self.scale * self.gamma


class FeedForward(nn.Module):
    def __init__(self, dim, mult=4, dropout=0.0):
        super().__init__()
        dim_inner = int(dim * mult)
        self.net = nn.Sequential(
            RMSNorm(dim), nn.Linear(dim, dim_inner), nn.GELU(), nn.Dropout(dropout), nn.Linear(dim_inner, dim),
            nn.Dropout(dropout),
        )

    def forward(self, x):
        return self.net(x)


class Attention(nn.Module):
    def __init__(self, dim, heads=8, dim_head=64, dropout=0.0, rotary_embed=None, flash=True):
        super().__init__()
        self.heads = heads
        dim_inner = heads * dim_head
        self.rotary_embed = rotary_embed
        self.attend = Attend(flash=flash, dropout=dropout)
        self.norm = RMSNorm(dim)
        self.to_qkv = nn.Linear(dim, dim_inner * 3, bias=False)
        self.to_gates = nn.Linear(dim, heads)
        self.to_out = nn.Sequential(nn.Linear(dim_inner, dim, bias=False), nn.Dropout(dropout))

    def forward(self, x):
        x = self.norm(x)
        q, k, v = rearrange(self.to_qkv(x), "b n (qkv h d) -> qkv b h n d", qkv=3, h=self.heads)
        if self.rotary_embed is not None:
            q = self.rotary_embed.rotate_queries_or_keys(q)
            k = self.rotary_embed.rotate_queries_or_keys(k)
        out = self.attend(q, k, v)
        gates = self.to_gates(x)
        out = out * rearrange(gates, "b n h -> b h n 1").sigmoid()
        return self.to_out(rearrange(out, "b h n d -> b n (h d)"))


class Transformer(nn.Module):
    def __init__(self, *, dim, depth, dim_head=64, heads=8, attn_dropout=0.0, ff_dropout=0.0, ff_mult=4,
                 norm_output=True, rotary_embed=None, flash_attn=True):
        super().__init__()
        self.layers = nn.ModuleList([
            nn.ModuleList([
                Attention(dim=dim, dim_head=dim_head, heads=heads, dropout=attn_dropout, rotary_embed=rotary_embed,
                          flash=flash_attn),
                FeedForward(dim=dim, mult=ff_mult, dropout=ff_dropout),
            ])
            for _ in range(depth)
        ])
        self.norm = RMSNorm(dim) if norm_output else nn.Identity()

    def forward(self, x):
        """``x``: sequences × length × dim. Every step works per sequence, so the sequences go through in groups
        of at most :data:`TOKENS_PER_PASS` tokens: the same result, a fraction of the memory (FV4's time
        transformer would otherwise hold several 300 MB tensors per chunk)."""
        rows = max(1, TOKENS_PER_PASS // max(1, x.shape[1])) if TOKENS_PER_PASS else x.shape[0]
        if x.shape[0] <= rows:
            return self._forward(x)
        return torch.cat([self._forward(part) for part in x.split(rows, dim=0)], dim=0)

    def _forward(self, x):
        for attn, ff in self.layers:
            x = attn(x) + x
            x = ff(x) + x
        return self.norm(x)


class BandSplit(nn.Module):
    def __init__(self, dim, dim_inputs):
        super().__init__()
        self.dim_inputs = tuple(dim_inputs)
        self.to_features = nn.ModuleList([nn.Sequential(RMSNorm(d), nn.Linear(d, dim)) for d in self.dim_inputs])

    def forward(self, x):
        x = x.split(self.dim_inputs, dim=-1)
        return torch.stack([to_feature(part) for part, to_feature in zip(x, self.to_features)], dim=-2)


def mlp(dim_in, dim_out, dim_hidden, hidden_layers, activation=nn.Tanh):
    """``hidden_layers`` hidden layers of ``dim_hidden`` (BS-Roformer passes depth − 1, MelBand-Roformer depth)."""
    dims = (dim_in, *((dim_hidden,) * hidden_layers), dim_out)
    net = []
    for i, (a, b) in enumerate(zip(dims[:-1], dims[1:])):
        net.append(nn.Linear(a, b))
        if i < len(dims) - 2:
            net.append(activation())
    return nn.Sequential(*net)


class MaskEstimator(nn.Module):
    def __init__(self, dim, dim_inputs, hidden_layers, mlp_expansion_factor=4):
        super().__init__()
        self.dim_inputs = tuple(dim_inputs)
        dim_hidden = dim * mlp_expansion_factor
        self.to_freqs = nn.ModuleList([
            nn.Sequential(mlp(dim, d * 2, dim_hidden, hidden_layers), nn.GLU(dim=-1)) for d in self.dim_inputs
        ])

    def forward(self, x):
        return torch.cat([net(band) for band, net in zip(x.unbind(dim=-2), self.to_freqs)], dim=-1)
