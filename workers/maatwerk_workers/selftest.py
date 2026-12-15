"""Self-test of ``maatwerk setup-analysis`` (DESIGN.md §6.5).

Imports everything the workers use and loads the models once, so they are downloaded during the installation and
the first analysis works offline: the beat_this checkpoint ``final0`` and the separation model of the setting:
``fv4_sw`` = the Roformer models FV4 and SW (±1,6 GB; dereverb comes with the first "reverb uit", karaoke with the
first split), else the Demucs model of that name. Run with the worker environment (the app sets ``HF_HOME``/``TORCH_HOME``)::

    python -I -m maatwerk_workers.selftest <model>

Download progress goes to stderr as lines ``voortgang <0…1> <text>``. Prints one line with the versions; any
failure is a traceback on stderr and exit code 1.
"""

import sys


def roformer_models(log=print) -> list:
    """Downloads (when missing) and loads FV4 and SW one after the other; returns their names."""
    import gc

    from .roformer import MODELS, download
    from .roformer.configs import SEPARATE_MODELS
    from .roformer.demix import load

    missing = [n for n in SEPARATE_MODELS if not download.present(MODELS[n])]
    total = sum(MODELS[n].size for n in missing) or 1
    done_before = 0
    for name in SEPARATE_MODELS:
        spec = MODELS[name]
        last = [-1]

        def progress(done, size, base=done_before, spec=spec, last=last):
            frac = (base + done) / total
            if int(frac * 100) != last[0]:
                last[0] = int(frac * 100)
                log(f"voortgang {frac:.2f} Model downloaden: {spec.label} {done // 1_000_000} van "
                    f"{size // 1_000_000} MB")

        path = download.ensure(spec, progress=progress)
        if name in missing:
            done_before += spec.size
        load(spec, path)  # a broken file or config fails here, not in the first analysis
        gc.collect()
    return [MODELS[n].file for n in SEPARATE_MODELS]


def main(argv: list) -> int:
    model = argv[1] if len(argv) > 1 else "htdemucs_ft"
    import beat_this  # noqa: F401
    import demucs
    import einops  # noqa: F401
    import numpy
    import soundfile  # noqa: F401
    import torch

    from . import dereverb, proto, separate, split_vocals  # noqa: F401

    torch.set_num_threads(proto.threads())
    from beat_this.inference import Audio2Beats

    Audio2Beats(checkpoint_path="final0", device="cpu", dbn=False)
    if model == separate.ROFORMER:
        models = ", ".join(roformer_models(lambda text: print(text, file=sys.stderr, flush=True)))
    else:
        from demucs.pretrained import get_model

        get_model(model)
        models = model
    print("torch", torch.__version__, "· demucs", demucs.__version__, "· numpy", numpy.__version__,
          "· modellen: final0,", models)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
