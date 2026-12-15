"""Lead and backing vocals, method ``split_vocals`` (DESIGN.md §6.3 "Roformer worker").

Params: ``vocals`` (the vocals stem), optional ``vocals_dry`` (its "reverb uit" version), ``out_dir`` (existing,
empty folder); all of the same length (another rate than 44.1 kHz is resampled first). The karaoke model
(BS-Roformer, frazer & becruily) finds the lead vocals; backing = vocals − lead, so lead + backing = vocals
exactly. With ``vocals_dry``, the dry parts are lead and backing multiplied per STFT cell by
min(1, |dry| / |vocals|). Everything stays in the scale of the input (no new gain); a sample that would clip is
clipped and logged. The karaoke model (±0,2 GB) is downloaded on the first split.
Result: ``{"files": {"vocals_lead": "vocals_lead.flac", "vocals_backing": …[, "vocals_lead_dry": …,
"vocals_backing_dry": …]}, "sample_rate": 44100, "provider_version": "roformer karaoke <workers version>"}``.
Run as ``python -I -m maatwerk_workers.split_vocals``.
"""

import time

from . import __version__, proto
from .separate_roformer import SR, check_out_dir, log, prepare, read_stereo, run_model, write_parts


def split_vocals(params: dict, job: proto.Job) -> dict:
    out_dir = check_out_dir(params, "vocals")
    job.progress(0.0, "model controleren")
    from .roformer.spectral import ratio_masked

    t0 = time.monotonic()
    vocals = read_stereo(params["vocals"])
    dry = read_stereo(params["vocals_dry"], like=vocals) if params.get("vocals_dry") else None
    paths, progress = prepare(job, ("karaoke",), {"karaoke": 0.97, "dry": 0.03})
    log(f"{params['vocals']}: {vocals.shape[1] / SR:.1f} s")
    lead = run_model("karaoke", paths["karaoke"], vocals, progress)[0]
    parts = {"vocals_lead": lead, "vocals_backing": vocals - lead}
    if dry is not None:
        progress.stage("dry", 0.0, "zonder galm")
        parts["vocals_lead_dry"], parts["vocals_backing_dry"] = ratio_masked(
            dry, vocals, [parts["vocals_lead"], parts["vocals_backing"]])
    files = write_parts(job, out_dir, parts)
    log(f"klaar in {time.monotonic() - t0:.1f} s")
    job.progress(1.0, "klaar")
    return {"files": files, "sample_rate": SR, "provider_version": f"roformer karaoke {__version__}"}


if __name__ == "__main__":
    proto.serve({"split_vocals": split_vocals})
