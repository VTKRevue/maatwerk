"""Beat and downbeat tracking with beat_this (DESIGN.md §6.3, method ``beats``).

Params: ``input`` (audio file, read with soundfile), optional ``checkpoint`` (default ``final0``, the model the
workstation pipeline uses), ``dbn`` (default false, as ``pipeline/scripts/beats.py``).
Result: ``{"beats": [s, …], "downbeats": [s, …], "provider_version": "beat_this <version>"}``.
"""

from importlib.metadata import PackageNotFoundError, version

from . import proto


def _version(dist: str) -> str:
    try:
        return version(dist)
    except PackageNotFoundError:
        return "?"


def beats(params: dict, job: proto.Job) -> dict:
    path = params.get("input")
    if not path:
        raise proto.BadRequest("parameter 'input' ontbreekt")
    job.progress(0.02, "model laden")
    import numpy as np
    import soundfile as sf
    import torch

    torch.set_num_threads(proto.threads())
    from beat_this.inference import Audio2Beats

    tracker = Audio2Beats(
        checkpoint_path=params.get("checkpoint", "final0"), device="cpu", dbn=bool(params.get("dbn", False))
    )
    job.check()
    job.progress(0.15, "audio lezen")
    signal, sr = sf.read(path, dtype="float32", always_2d=True)
    job.check()
    job.progress(0.25, "tellen")
    with torch.inference_mode():
        b, d = tracker(signal, sr)
    job.progress(1.0, "klaar")
    return {
        "beats": [round(float(t), 6) for t in np.asarray(b)],
        "downbeats": [round(float(t), 6) for t in np.asarray(d)],
        "provider_version": f"beat_this {_version('beat_this')}",
    }


if __name__ == "__main__":
    proto.serve({"beats": beats})
