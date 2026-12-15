"""Stem separation FV4 → SW (DESIGN.md §6.3 "Roformer worker", method ``separate``, model ``fv4_sw``), and the
helpers the other Roformer workers (``dereverb``, ``split_vocals``) share.

Params: ``input`` (the app's canonical.flac; another rate than 44.1 kHz is resampled), ``out_dir`` (existing,
empty folder).
Pipeline (``docs/scheiden-onderzoek.md`` §5):

1. FV4 (MelBand-Roformer, Gabox) on the mix → vocals; instrumental = mix − vocals (exact).
2. SW (BS-Roformer, 6 stems) on the instrumental → vocals rest, drums, bass, guitar, piano, other.
3. Mixture consistency: the SW stems made to sum to the instrumental exactly (``spectral.consistent``).
4. vocals = FV4 vocals + SW's vocals rest; the stems sum to the mix.
5. One gain g = min(1, 0.98 / peak of the six), 16-bit FLAC. Whoever plays or sums the stems undoes g.

"Reverb uit" is a separate job per song (:mod:`maatwerk_workers.dereverb`), like the lead/backing split.
Models are downloaded first when missing (``roformer.download``); only one is in memory at a time.
Result: ``{"files": {"vocals": "vocals.flac", "drums": …, "bass": …, "guitar": …, "piano": …, "other": …},
"sample_rate": 44100, "gain": g, "provider_version": "roformer fv4+sw <workers version>"}``.
"""

import os
import sys
import time

from . import __version__, proto

SR = 44100
ROLES = ("vocals", "drums", "bass", "guitar", "piano", "other")
PEAK = 0.98
# Share of the progress bar per stage (measured on a full song, 4 threads: FV4 577 s, SW 789 s, the sum 4 s); downloads,
# when needed, get DOWNLOAD_SHARE in front of them.
STAGE_WEIGHTS = {"fv4": 0.42, "sw": 0.57, "sum": 0.01}
DOWNLOAD_SHARE = 0.2
WRITE_BLOCK = 1 << 18  # frames per block when writing a FLAC (±6 s)


def set_threads() -> None:
    """torch's threads: ``proto.threads()`` (the app sets ``OMP_NUM_THREADS``), one inter-op thread; and glibc's
    heap set to give large blocks back (see :func:`release_memory`)."""
    import torch

    torch.set_num_threads(proto.threads())
    try:
        torch.set_num_interop_threads(1)
    except RuntimeError:  # already set (a second call in the same process)
        pass
    libc = _glibc()
    if libc is not None:
        # Blocks of 1 MB and more (every tensor that matters) straight from mmap, returned on free: glibc's
        # dynamic threshold would otherwise move them onto the heap, which keeps a stage's activations after it.
        libc.mallopt(-3, 1 << 20)  # M_MMAP_THRESHOLD


def _glibc():
    if not sys.platform.startswith("linux"):
        return None
    import ctypes

    try:
        libc = ctypes.CDLL("libc.so.6")
        libc.mallopt, libc.malloc_trim  # noqa: B018 - glibc only (not musl)
        return libc
    except (OSError, AttributeError):
        return None


def release_memory() -> None:
    """Frees what a finished stage left: Python garbage, then glibc's free heap pages (``malloc_trim``)."""
    import gc

    gc.collect()
    libc = _glibc()
    if libc is not None:
        libc.malloc_trim(0)


def log(text: str) -> None:
    print(f"maatwerk_workers: {text}", file=sys.stderr, flush=True)


def memory() -> str:
    """Resident and peak memory of this process (Linux; empty elsewhere), for the job log."""
    try:
        with open("/proc/self/status") as status:
            f = {k: int(v.split()[0]) // 1024 for k, v in (line.split(":", 1) for line in status)
                 if k in ("VmRSS", "VmHWM", "RssAnon", "RssFile")}
        return (f"RSS {f['VmRSS']} MB (anoniem {f['RssAnon']}, bestanden {f['RssFile']}), "
                f"piek {f['VmHWM']} MB")
    except (OSError, KeyError, ValueError):
        return ""


class Progress:
    """Maps stage-local progress onto the job's 0…1 (``Job.progress``) and checks the cancel flag."""

    def __init__(self, job: proto.Job, stages: dict, start: float = 0.0, end: float = 1.0):
        self.job, self.start, self.end = job, start, end
        total = sum(stages.values())
        self.offsets, acc = {}, 0.0
        for name, weight in stages.items():
            self.offsets[name] = (acc / total, weight / total)
            acc += weight

    def stage(self, name: str, fraction: float, message: str) -> None:
        self.job.check()
        offset, width = self.offsets[name]
        self.job.progress(self.start + (self.end - self.start) * (offset + width * fraction), message)


def check_out_dir(params: dict, *required: str) -> str:
    """The params ``required`` and ``out_dir`` must be there, ``out_dir`` an existing folder; returns it."""
    missing = [k for k in (*required, "out_dir") if not params.get(k)]
    if missing:
        raise proto.BadRequest(f"parameters {', '.join(repr(k) for k in missing)} zijn verplicht")
    out_dir = params["out_dir"]
    if not os.path.isdir(out_dir):
        raise proto.BadRequest(f"uitvoermap {out_dir} bestaat niet")
    return out_dir


def read_stereo(path: str, like=None):
    """``path`` as float32 torch tensor (2 × samples) at 44.1 kHz: mono doubled, extra channels dropped, another
    rate resampled (soxr, e.g. an old imported stem at 48 kHz). With ``like`` (a tensor read before) the length
    must match. A missing or unreadable file is a bad request."""
    import numpy as np
    import soundfile as sf
    import torch

    if not os.path.isfile(path):
        raise proto.BadRequest(f"{path} bestaat niet")
    try:
        data, sr = sf.read(path, dtype="float32", always_2d=True)
    except (sf.SoundFileError, OSError) as exc:
        raise proto.BadRequest(f"{path} is niet te lezen: {exc}") from exc
    if data.shape[0] == 0:
        raise proto.BadRequest(f"{path}: geen audio")
    if not np.isfinite(data).all():
        raise proto.BadRequest(f"{path}: bevat ongeldige samples (NaN/Inf)")
    data = data[:, :2]
    if sr != SR:
        import soxr

        log(f"{os.path.basename(path)}: {sr} Hz → {SR} Hz")
        data = soxr.resample(data, sr, SR)
    mix = torch.from_numpy(np.ascontiguousarray(data.T))
    if mix.shape[0] == 1:
        mix = mix.repeat(2, 1)
    if like is not None and mix.shape != like.shape:
        raise proto.BadRequest(f"{path} is niet even lang als de zang")
    return mix


def write_flac(path: str, audio) -> None:
    """16-bit FLAC of ``audio`` (2 × samples); samples beyond full scale are clipped (and counted in the log).
    Written in blocks: no whole-song copy (``audio`` is left as it is)."""
    import numpy as np
    import soundfile as sf
    import torch

    if not bool(torch.isfinite(audio).all()):  # libsndfile would write garbage (or fail halfway)
        raise RuntimeError(f"{os.path.basename(path)}: ongeldige samples (NaN/Inf) na het scheiden")
    data = audio.numpy().T
    top = 1.0 - 2.0**-15
    over = 0
    with sf.SoundFile(path, "w", SR, data.shape[1], format="FLAC", subtype="PCM_16") as out:
        for i in range(0, data.shape[0], WRITE_BLOCK):
            block = np.clip(data[i:i + WRITE_BLOCK], -1.0, top)  # a (C-ordered) copy of the block
            over += int(np.count_nonzero(block != data[i:i + WRITE_BLOCK]))
            out.write(block)
    if over:
        log(f"{os.path.basename(path)}: {over} samples begrensd (clipping)")


def scale_stems(stems: dict) -> float:
    """One gain g = min(1, 0.98 / peak of all ``stems``), applied in place; returns g."""
    import torch

    peak = 0.0
    for audio in stems.values():
        lo, hi = torch.aminmax(audio)
        peak = max(peak, -float(lo), float(hi))
    gain = min(1.0, PEAK / peak) if peak > 0 else 1.0
    if gain < 1.0:
        for audio in stems.values():
            audio.mul_(gain)
    return gain


def write_parts(job: proto.Job, out_dir: str, parts: dict) -> dict:
    """Writes ``parts`` (role → audio) as ``<role>.flac`` (progress 0.98 → 1); returns the result's ``files``."""
    files = {}
    for i, (role, audio) in enumerate(parts.items()):
        job.progress(0.98 + 0.02 * i / len(parts), f"{role} schrijven")
        fname = f"{role}.flac"
        write_flac(os.path.join(out_dir, fname), audio)
        files[role] = fname
    return files


def ensure_models(names, job: proto.Job, start: float, end: float) -> dict:
    """The checkpoints of ``names``, downloading the missing ones; progress over [start, end] by bytes."""
    from .roformer import MODELS, download

    paths, missing = {}, [n for n in names if not download.present(MODELS[n])]
    total = sum(MODELS[n].size for n in missing) or 1
    done_before = 0
    for name in names:
        spec = MODELS[name]
        if name not in missing:
            paths[name] = download.models_dir() / spec.file
            continue

        def progress(done, size, spec=spec, base=done_before):
            frac = (base + done) / total
            job.progress(start + (end - start) * frac,
                         f"model downloaden: {spec.label} {done // 1_000_000} van {size // 1_000_000} MB")

        log(f"{spec.file} downloaden ({spec.size // 1_000_000} MB)")
        t = time.monotonic()
        paths[name] = download.ensure(spec, progress=progress, check=job.check)
        log(f"{spec.file} binnen in {time.monotonic() - t:.0f} s")
        done_before += spec.size
    return paths


def prepare(job: proto.Job, models: tuple, stages: dict):
    """Seeds, threads, downloads ``models`` when missing (the first 20 % of the bar); returns (paths, Progress)."""
    from .roformer import MODELS, download

    seed(0)
    set_threads()
    begin = DOWNLOAD_SHARE if any(not download.present(MODELS[n]) for n in models) else 0.0
    paths = ensure_models(models, job, 0.0, begin)
    return paths, Progress(job, stages, begin, 0.98)


def run_model(name: str, path, audio, progress: Progress):
    """Loads model ``name``, runs it over ``audio``, frees it; returns stems × channels × samples."""
    from .roformer import MODELS
    from .roformer.demix import demix, load

    spec = MODELS[name]
    t = time.monotonic()
    progress.stage(name, 0.0, f"{spec.label}: model laden")
    model = load(spec, path)

    def on_chunk(done, total):
        progress.stage(name, done / total, f"{spec.label} {done}/{total}")

    out = demix(model, spec, audio, on_chunk)
    log(f"{name}: {time.monotonic() - t:.1f} s ({audio.shape[1] / SR:.1f} s audio); {memory()}")
    del model
    release_memory()
    return out


def separate(params: dict, job: proto.Job) -> dict:
    out_dir = check_out_dir(params, "input")
    job.progress(0.0, "modellen controleren")
    import torch

    from .roformer import MODELS
    from .roformer.configs import SEPARATE_MODELS
    from .roformer.spectral import consistent

    t0 = time.monotonic()
    mix = read_stereo(params["input"])  # before any download: a bad input costs nothing
    paths, progress = prepare(job, SEPARATE_MODELS, STAGE_WEIGHTS)
    log(f"{params['input']}: {mix.shape[1] / SR:.1f} s, {torch.get_num_threads()} threads")
    vocals = run_model("fv4", paths["fv4"], mix, progress)[0]
    inst = mix - vocals
    del mix
    sw = run_model("sw", paths["sw"], inst, progress)
    stems = {name: sw[i] for i, name in enumerate(MODELS["sw"].stems)}
    del sw
    t = time.monotonic()
    progress.stage("sum", 0.0, "sporen optellen")
    stems = consistent(inst, stems)
    log(f"consistentie: {time.monotonic() - t:.1f} s")
    del inst
    release_memory()
    stems["vocals"] += vocals
    del vocals

    job.check()
    gain = scale_stems(stems)
    files = write_parts(job, out_dir, {r: stems[r] for r in ROLES})
    log(f"klaar in {time.monotonic() - t0:.1f} s; gain {gain:.4f}; {memory()}")
    job.progress(1.0, "klaar")
    return {"files": files, "sample_rate": SR, "gain": gain, "provider_version": f"roformer fv4+sw {__version__}"}


def seed(value: int) -> None:
    import random

    import numpy as np
    import torch

    random.seed(value)
    np.random.seed(value)
    torch.manual_seed(value)


if __name__ == "__main__":
    proto.serve({"separate": separate})
