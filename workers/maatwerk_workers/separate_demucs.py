"""Stem separation with Demucs (DESIGN.md §6.3, method ``separate``).

Params: ``input`` (audio file at the model rate, 44.1 kHz: the app's canonical.flac), ``out_dir`` (existing,
empty folder), optional ``model`` (``htdemucs_ft`` default, ``htdemucs``, …), ``shifts`` (default 1),
``overlap`` (default 0.25). Audio is read and written with soundfile (never torchaudio); stems are 16-bit FLAC
(like canonical.flac; ±30 MB per stem for a 5-minute song), clipped to full scale (the same normalisation as
``demucs.api``; no rescaling, so the stems still sum to the mix).
Progress is reported per segment; the cancel check runs between segments. The random generators are seeded
before ``apply_model`` (``shifts`` shifts the input by a random offset), so the same input gives the same stems.
Result: ``{"files": {"vocals": "vocals.flac", …}, "sample_rate": 44100, "provider_version": "demucs <v> <model>"}``.
"""

import math
import os
import random
from importlib.metadata import PackageNotFoundError, version

from . import proto


def _version(dist: str) -> str:
    try:
        return version(dist)
    except PackageNotFoundError:
        return "?"


def seed(value: int) -> None:
    """Seeds every random generator ``apply_model`` may use (``random`` picks the shift offsets)."""
    import numpy as np
    import torch

    random.seed(value)
    np.random.seed(value)
    torch.manual_seed(value)


def separate(params: dict, job: proto.Job) -> dict:
    path, out_dir = params.get("input"), params.get("out_dir")
    if not path or not out_dir:
        raise proto.BadRequest("parameters 'input' en 'out_dir' zijn verplicht")
    if not os.path.isdir(out_dir):
        raise proto.BadRequest(f"uitvoermap {out_dir} bestaat niet")
    name = str(params.get("model", "htdemucs_ft"))
    shifts = int(params.get("shifts", 1))
    overlap = float(params.get("overlap", 0.25))

    job.progress(0.0, "model laden")
    import numpy as np
    import soundfile as sf
    import torch

    torch.set_num_threads(proto.threads())
    from demucs.apply import BagOfModels, apply_model
    from demucs.pretrained import get_model

    model = get_model(name)
    model.eval()
    job.check()
    job.progress(0.01, "audio lezen")
    wav, sr = sf.read(path, dtype="float32", always_2d=True)  # (frames, channels)
    if sr != model.samplerate:
        raise proto.BadRequest(f"{path}: {sr} Hz, het model verwacht {model.samplerate} Hz")
    mix = torch.from_numpy(np.ascontiguousarray(wav.T))
    if mix.shape[0] == 1:
        mix = mix.repeat(2, 1)
    elif mix.shape[0] > 2:
        mix = mix[:2]
    length = mix.shape[1]

    n_models = len(model.models) if isinstance(model, BagOfModels) else 1
    sub = model.models[0] if isinstance(model, BagOfModels) else model
    stride = max(1, int((1 - overlap) * float(sub.segment) * model.samplerate))
    # Segments per model and shift (demucs pads by up to half a second for the random shift).
    per_pass = math.ceil((length + model.samplerate // 2) / stride)
    total = max(1, n_models * max(1, shifts) * per_pass)
    done = [0]

    def callback(d: dict) -> None:
        if job.cancelled():
            raise proto.Cancelled()
        if d.get("state") == "end":
            done[0] += 1
            k = min(done[0], total)
            job.progress(0.02 + 0.93 * k / total, f"segment {k}/{total}")

    seed(0)
    ref = mix.mean(0)
    mean, std = ref.mean(), ref.std() + 1e-8
    with torch.inference_mode():
        out = apply_model(
            model,
            ((mix - mean) / std)[None],
            shifts=shifts,
            split=True,
            overlap=overlap,
            progress=False,
            device="cpu",
            num_workers=0,
            callback=callback,
        )[0]
    out = out * std + mean
    job.check()
    files = {}
    for i, source in enumerate(model.sources):
        job.progress(0.95 + 0.05 * i / len(model.sources), f"{source} schrijven")
        data = np.clip(out[i].numpy().T, -1.0, 1.0 - 2.0**-15)
        fname = f"{source}.flac"
        sf.write(os.path.join(out_dir, fname), data, sr, format="FLAC", subtype="PCM_16")
        files[source] = fname
    job.progress(1.0, "klaar")
    return {
        "files": files,
        "sample_rate": sr,
        "provider_version": f"demucs {_version('demucs')} {name}",
    }


if __name__ == "__main__":
    proto.serve({"separate": separate})
