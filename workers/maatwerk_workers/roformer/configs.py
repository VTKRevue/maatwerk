"""The four Roformer models as Python data (no yaml at runtime).

From the yaml files audio-separator 0.49.1 downloads next to each checkpoint (``config_mel_band_roformer_vocals_
gabox.yaml``, ``BS-Roformer-SW.yaml``, ``dereverb_mel_band_roformer_anvuew.yaml``, ``config_bs_roformer_karaoke_
frazer_becruily.yaml``): ``kwargs`` are exactly the constructor arguments audio-separator's ``RoformerLoader``
passes (the training-only ones left out), ``chunk`` is the yaml's ``audio.chunk_size`` (the length the model was
trained on), ``stems`` the order of the model's outputs. sha256 and size from audio-separator's
``model-checksums.json`` and the files themselves. URLs: audio-separator's mirror first, then the authors' Hugging
Face repository where it holds the same file (same sha256; SW has none). DESIGN.md §6.3 "Roformer worker".
"""

from dataclasses import dataclass

AUDIO_SEPARATOR = "https://github.com/nomadkaraoke/python-audio-separator/releases/download/model-configs/"
HUGGING_FACE = "https://huggingface.co/"

# BS-Roformer band split (SW and karaoke): 62 bands, 1025 frequencies.
_BS_BANDS = (2,) * 24 + (4,) * 12 + (12,) * 8 + (24,) * 8 + (48,) * 8 + (128, 129)


@dataclass(frozen=True)
class ModelSpec:
    name: str  # our key
    label: str  # Dutch, for progress messages
    arch: str  # "bs" or "mel"
    kwargs: dict
    chunk: int  # samples per chunk
    overlap: int  # chunks over each sample
    stems: tuple  # output order
    file: str
    sha256: str
    size: int
    urls: tuple

    @property
    def hop(self) -> int:
        return self.kwargs["stft_hop_length"]


_MEL = dict(dim=384, depth=6, stereo=True, num_stems=1, time_transformer_depth=1, freq_transformer_depth=1,
            num_bands=60, dim_head=64, heads=8, attn_dropout=0.0, ff_dropout=0.0, flash_attn=True, sample_rate=44100,
            mask_estimator_depth=2, stft_n_fft=2048, stft_hop_length=441, stft_win_length=2048, stft_normalized=False)

_BS = dict(dim=256, depth=12, stereo=True, time_transformer_depth=1, freq_transformer_depth=1,
           linear_transformer_depth=0, freqs_per_bands=_BS_BANDS, dim_head=64, heads=8, flash_attn=True,
           mlp_expansion_factor=4, stft_n_fft=2048, stft_hop_length=512, stft_win_length=2048)

MODELS = {
    "fv4": ModelSpec(
        name="fv4", label="zang", arch="mel", kwargs=_MEL, chunk=352_800, overlap=2, stems=("vocals",),
        file="mel_band_roformer_vocals_fv4_gabox.ckpt",
        sha256="1a9657de5fd3ed87ad4fd1a9d2069743ecb33424836973ad0f3288e2a64e90bc", size=913_026_650,
        urls=(AUDIO_SEPARATOR + "mel_band_roformer_vocals_fv4_gabox.ckpt",
              HUGGING_FACE + "GaboxR67/MelBandRoformers/resolve/main/melbandroformers/vocals/voc_fv4.ckpt"),
    ),
    "sw": ModelSpec(
        name="sw", label="instrumenten", arch="bs",
        kwargs=dict(_BS, num_stems=6, attn_dropout=0.1, ff_dropout=0.1), chunk=588_800, overlap=2,
        stems=("bass", "drums", "other", "vocals", "guitar", "piano"),
        file="BS-Roformer-SW.ckpt",
        sha256="24e7d35ee9c64415673d3fd33e06a67cac2c103c5df6267ba1576459c775916e", size=699_412_152,
        urls=(AUDIO_SEPARATOR + "BS-Roformer-SW.ckpt",),
    ),
    "dereverb": ModelSpec(
        name="dereverb", label="galm", arch="mel", kwargs=_MEL, chunk=352_800, overlap=2, stems=("noreverb",),
        file="dereverb_mel_band_roformer_anvuew_sdr_19.1729.ckpt",
        sha256="9262877b87e9ebb0fb808a456b0a411fa677f5df31c8383c1254af531c078970", size=913_107_578,
        urls=(AUDIO_SEPARATOR + "dereverb_mel_band_roformer_anvuew_sdr_19.1729.ckpt",
              HUGGING_FACE + "anvuew/dereverb_mel_band_roformer/resolve/main/"
                             "dereverb_mel_band_roformer_anvuew_sdr_19.1729.ckpt"),
    ),
    "karaoke": ModelSpec(
        name="karaoke", label="lead", arch="bs",
        kwargs=dict(_BS, num_stems=1, attn_dropout=0.0, ff_dropout=0.0), chunk=882_000, overlap=2,
        stems=("lead",),
        file="bs_roformer_karaoke_frazer_becruily.ckpt",
        sha256="eb90ee24c1154d83fbcfd27e96182f19e061557cc6e4746953125e08c29389f9", size=204_436_907,
        urls=(AUDIO_SEPARATOR + "bs_roformer_karaoke_frazer_becruily.ckpt",
              HUGGING_FACE + "becruily/bs-roformer-karaoke/resolve/main/bs_roformer_karaoke_frazer_becruily.ckpt"),
    ),
}

# What `separate` with model "fv4_sw" needs (the self-test fetches these); dereverb comes with the first "reverb
# uit" (`dereverb`), karaoke with the first split (`split_vocals`).
SEPARATE_MODELS = ("fv4", "sw")
