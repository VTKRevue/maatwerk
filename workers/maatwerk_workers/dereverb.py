""""Reverb uit", method ``dereverb`` (DESIGN.md §6.3 "Roformer worker"): the vocals without reverb, per song.

Params: ``vocals`` (the vocals stem), optional ``vocals_lead`` and ``vocals_backing`` (its parts, both or
neither), ``out_dir`` (existing, empty folder); all of the same length (another rate than 44.1 kHz is resampled
first). The dereverb model (MelBand-Roformer, anvuew, "noreverb") runs on the vocals → ``vocals_dry``; with the
parts, their dry versions are lead and backing multiplied per STFT cell by min(1, |dry| / |vocals|)
(``spectral.ratio_masked``, as ``split_vocals`` does when it gets ``vocals_dry``). Same scale as the input (no new
gain); a sample that would clip is clipped and logged. The model (±0,9 GB) is downloaded on the first use.
Result: ``{"files": {"vocals_dry": "vocals_dry.flac"[, "vocals_lead_dry": …, "vocals_backing_dry": …]},
"sample_rate": 44100, "provider_version": "roformer dereverb <workers version>"}``.
Run as ``python -I -m maatwerk_workers.dereverb``.
"""

import time

from . import __version__, proto
from .separate_roformer import SR, check_out_dir, log, prepare, read_stereo, run_model, write_parts


def dereverb(params: dict, job: proto.Job) -> dict:
    out_dir = check_out_dir(params, "vocals")
    lead_path, backing_path = params.get("vocals_lead"), params.get("vocals_backing")
    if bool(lead_path) != bool(backing_path):
        raise proto.BadRequest("'vocals_lead' en 'vocals_backing' horen samen")
    job.progress(0.0, "model controleren")
    from .roformer.spectral import ratio_masked

    t0 = time.monotonic()
    vocals = read_stereo(params["vocals"])
    parts = [read_stereo(p, like=vocals) for p in (lead_path, backing_path)] if lead_path else []
    paths, progress = prepare(job, ("dereverb",), {"dereverb": 0.97, "parts": 0.03})
    log(f"{params['vocals']}: {vocals.shape[1] / SR:.1f} s")
    dry = run_model("dereverb", paths["dereverb"], vocals, progress)[0]
    out = {"vocals_dry": dry}
    if parts:
        progress.stage("parts", 0.0, "lead en backing zonder galm")
        out["vocals_lead_dry"], out["vocals_backing_dry"] = ratio_masked(dry, vocals, parts)
    files = write_parts(job, out_dir, out)
    log(f"klaar in {time.monotonic() - t0:.1f} s")
    job.progress(1.0, "klaar")
    return {"files": files, "sample_rate": SR, "provider_version": f"roformer dereverb {__version__}"}


if __name__ == "__main__":
    proto.serve({"dereverb": dereverb})
