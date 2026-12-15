"""Stem separation, method ``separate`` (DESIGN.md §6.3): dispatches on ``params.model``.

``fv4_sw`` → :mod:`maatwerk_workers.separate_roformer` (the 6 stems, with ``gain``); every other
model (``htdemucs_ft``, the default for old settings, and ``htdemucs``) → :mod:`maatwerk_workers.separate_demucs`,
unchanged. Run as ``python -I -m maatwerk_workers.separate``.
"""

from . import proto

ROFORMER = "fv4_sw"


def separate(params: dict, job: proto.Job) -> dict:
    if str(params.get("model", "")) == ROFORMER:
        from .separate_roformer import separate as run
    else:
        from .separate_demucs import separate as run
    return run(params, job)


if __name__ == "__main__":
    proto.serve({"separate": separate})
