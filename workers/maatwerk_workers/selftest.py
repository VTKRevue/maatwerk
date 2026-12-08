"""Self-test of ``maatwerk setup-analysis`` (DESIGN.md §6.5).

Imports everything the workers use and loads the models once (the beat_this checkpoint ``final0`` and the given
Demucs model), so they are downloaded during the installation and the first analysis works offline. Run with the
worker environment (the app sets ``HF_HOME``/``TORCH_HOME``)::

    python -I -m maatwerk_workers.selftest <demucs model>

Prints one line with the versions; any failure is a traceback on stderr and exit code 1.
"""

import sys


def main(argv: list) -> int:
    model = argv[1] if len(argv) > 1 else "htdemucs_ft"
    import beat_this  # noqa: F401
    import demucs
    import numpy
    import soundfile  # noqa: F401
    import torch

    from . import proto

    torch.set_num_threads(proto.threads())
    from beat_this.inference import Audio2Beats
    from demucs.pretrained import get_model

    Audio2Beats(checkpoint_path="final0", device="cpu", dbn=False)
    get_model(model)
    print("torch", torch.__version__, "· demucs", demucs.__version__, "· numpy", numpy.__version__, "· modellen: final0,", model)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
