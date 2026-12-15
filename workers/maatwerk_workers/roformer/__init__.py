"""BS-Roformer and MelBand-Roformer for stem separation (DESIGN.md §6.3 "Roformer worker").

The model code (``attend.py``, ``bs_roformer.py``, ``mel_band_roformer.py``) is vendored from audio-separator 0.49.1
(``audio_separator/separator/uvr_lib_v5/roformer/``, https://github.com/nomadkaraoke/python-audio-separator), which
took it from lucidrains/BS-RoFormer and ZFTurbo/Music-Source-Separation-Training; all three are MIT-licensed
(audio-separator's notice below). Kept: the inference path on
the CPU, with the parameter names of the checkpoints. Removed: the training loss, DirectML/MPS/CUDA branches,
torch.compile hooks, beartype, linear attention (no model here uses it). Ours: the rotary embedding (the same
maths as rotary-embedding-torch, without its internals), the mel filter bank (librosa's, in numpy), the configs as
Python data (``configs.py``), the download (``download.py``) and the chunked inference (``demix.py``).

MIT License

Copyright (c) 2023 karaokenerds

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of
the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS
OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

The upstream projects carry the same MIT licence (the text above) with these copyright notices:

- lucidrains/BS-RoFormer (https://github.com/lucidrains/BS-RoFormer): Copyright (c) 2023 Phil Wang
- ZFTurbo/Music-Source-Separation-Training (https://github.com/ZFTurbo/Music-Source-Separation-Training):
  Copyright (c) 2024 Roman Solovyev (ZFTurbo)
"""

from .configs import MODELS, ModelSpec  # noqa: F401
