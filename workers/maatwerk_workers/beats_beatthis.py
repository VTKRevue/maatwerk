"""Beat and downbeat tracking with beat_this (DESIGN.md §6.3, method ``beats``).

Params: ``input`` (audio file, read with soundfile), optional ``checkpoint`` (default ``final0``, the model the
workstation pipeline uses), ``dbn`` (default false, as ``pipeline/scripts/beats.py``).
Result: ``{"beats": [s, …], "downbeats": [s, …], "beat_curve": {"fps": 50, "beat": [0–255, …]},
"provider_version": "beat_this <version>"}``.

One inference pass: ``Audio2Frames`` gives the frame-wise logits and the same ``Postprocessor`` as
``Audio2Beats`` turns them into beats and downbeats (so these are exactly ``Audio2Beats``'s); ``beat_curve`` is the
beat probability per frame (sigmoid of the beat logits) quantised to 0–255 (DESIGN "Changes in 0.4.2" A).
"""

from importlib.metadata import PackageNotFoundError, version

from . import proto


def _version(dist: str) -> str:
    try:
        return version(dist)
    except PackageNotFoundError:
        return "?"


def quantise(prob) -> list:
    """Probabilities 0–1 (a 1-D tensor or array) → ints 0–255, rounded."""
    import numpy as np

    p = np.clip(np.asarray(prob, dtype=np.float64), 0.0, 1.0)
    return [int(v) for v in np.rint(p * 255.0).astype(np.uint8)]


def beats(params: dict, job: proto.Job) -> dict:
    path = params.get("input")
    if not path:
        raise proto.BadRequest("parameter 'input' ontbreekt")
    job.progress(0.02, "model laden")
    import numpy as np
    import soundfile as sf
    import torch

    torch.set_num_threads(proto.threads())
    from beat_this.inference import Audio2Frames
    from beat_this.model.postprocessor import Postprocessor

    frames = Audio2Frames(checkpoint_path=params.get("checkpoint", "final0"), device="cpu")
    postprocess = Postprocessor(type="dbn" if params.get("dbn", False) else "minimal")
    job.check()
    job.progress(0.15, "audio lezen")
    signal, sr = sf.read(path, dtype="float32", always_2d=True)
    job.check()
    job.progress(0.25, "tellen")
    with torch.inference_mode():
        beat_logits, downbeat_logits = frames(signal, sr)
        b, d = postprocess(beat_logits, downbeat_logits)
        curve = quantise(torch.sigmoid(beat_logits).cpu().numpy())
    job.progress(1.0, "klaar")
    return {
        "beats": [round(float(t), 6) for t in np.asarray(b)],
        "downbeats": [round(float(t), 6) for t in np.asarray(d)],
        "beat_curve": {"fps": postprocess.fps, "beat": curve},
        "provider_version": f"beat_this {_version('beat_this')}",
    }


if __name__ == "__main__":
    proto.serve({"beats": beats})
