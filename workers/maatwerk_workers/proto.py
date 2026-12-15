"""Worker protocol v1 (DESIGN.md §6.3): JSON lines on a private protocol fd.

One process per job: the app spawns the worker, sends exactly one request, and the worker exits after answering
it (with ``os._exit``: see :func:`serve`). Messages (one JSON object per line)::

    → {"v":1,"id":"j1","method":"beats","params":{"input":"/…/canonical.flac"}}
    ← {"v":1,"id":"j1","progress":0.4,"message":"tellen"}
    ← {"v":1,"id":"j1","result":{…}}            or   {"v":1,"id":"j1","error":{"code":"…","message":"…"}}
    → {"v":1,"id":"j1","method":"cancel"}         (or EOF on stdin): stop at the next check

The protocol fd: at startup the worker keeps a private duplicate of fd 1 for the protocol and points fd 1 at
stderr, so everything else that prints (Python, PyTorch, OpenMP, tqdm, C libraries) lands in the job log.
A daemon thread reads stdin; ``cancel`` or EOF sets the cancel event, which handlers check between segments.
EOF also means the app is gone (or is stopping this job): a handler inside a long chunk does not check in time, so
the process ends :data:`EOF_EXIT_S` after EOF whatever it is doing.
"""

import errno
import json
import os
import queue
import sys
import threading
import traceback

VERSION = 1

# Seconds from stdin EOF to the end of the process (a handler that stops by itself in time answers first).
EOF_EXIT_S = 5.0


class Cancelled(Exception):
    """Raised by :meth:`Job.check` once the app asked to stop."""


class BadRequest(Exception):
    """The request cannot be served (missing or invalid parameters)."""


def threads() -> int:
    """Threads for the ML libraries: ``OMP_NUM_THREADS`` (the app sets 2), at least 1."""
    try:
        return max(1, int(os.environ.get("OMP_NUM_THREADS", "2")))
    except ValueError:
        return 2


class Job:
    """What a handler gets besides its params: progress reporting and the cancel check."""

    def __init__(self, channel, rid, cancel_event):
        self._channel = channel
        self._id = rid
        self._cancel = cancel_event

    def progress(self, fraction: float, message: str = "") -> None:
        fraction = min(1.0, max(0.0, float(fraction)))
        self._channel.send({"id": self._id, "progress": round(fraction, 4), "message": message})

    def cancelled(self) -> bool:
        return self._cancel.is_set()

    def check(self) -> None:
        if self._cancel.is_set():
            raise Cancelled()


class Channel:
    """The private protocol fd (a duplicate of the original stdout); fd 1 then points at stderr."""

    def __init__(self):
        self._out = os.fdopen(os.dup(1), "w", buffering=1, encoding="utf-8")
        os.dup2(2, 1)
        self._lock = threading.Lock()

    def send(self, msg: dict) -> None:
        line = json.dumps({"v": VERSION, **msg}, ensure_ascii=False, allow_nan=False)
        with self._lock:
            self._out.write(line + "\n")
            self._out.flush()


def _reader(requests: "queue.Queue", cancel_event: threading.Event) -> None:
    """Reads stdin: requests go to the queue; ``cancel`` or EOF sets the cancel event."""
    for raw in sys.stdin.buffer:
        try:
            msg = json.loads(raw.decode("utf-8"))
        except (ValueError, UnicodeDecodeError):
            print("maatwerk_workers: onleesbare regel op stdin genegeerd", file=sys.stderr)
            continue
        if isinstance(msg, dict) and msg.get("method") == "cancel":
            cancel_event.set()
            continue
        requests.put(msg)
    cancel_event.set()
    requests.put(None)
    timer = threading.Timer(EOF_EXIT_S, _exit_after_eof)
    timer.daemon = True
    timer.start()


def _exit_after_eof() -> None:
    """Ends the process from the timer thread, without flushing Python's streams (their locks may be held)."""
    try:
        os.write(2, b"maatwerk_workers: stdin gesloten, het proces stopt\n")
    except OSError:
        pass
    os._exit(3)


# How an allocation failure reads: Python's MemoryError aside, torch's CPU allocator raises a RuntimeError
# "[enforce fail at alloc_cpu.cpp:…] … DefaultCPUAllocator: can't allocate memory: you tried to allocate … bytes".
_OOM_TEXTS = ("out of memory", "not enough memory", "can't allocate memory", "cannot allocate memory",
              "defaultcpuallocator")

# A full disk: the code ``disk_full``. The workers' own Dutch text (the model download) starts with DISK_FULL_TEXT.
DISK_FULL_TEXT = "Niet genoeg schijfruimte"
_DISK_FULL_TEXTS = ("no space left on device", DISK_FULL_TEXT.lower())


def _error_code(exc: BaseException) -> str:
    if isinstance(exc, Cancelled):
        return "cancelled"
    if isinstance(exc, BadRequest):
        return "bad_request"
    text = str(exc).lower()
    if isinstance(exc, MemoryError) or any(t in text for t in _OOM_TEXTS):
        return "oom"
    if (isinstance(exc, OSError) and exc.errno == errno.ENOSPC) or any(t in text for t in _DISK_FULL_TEXTS):
        return "disk_full"
    return "internal"


def _error_message(exc: BaseException, code: str) -> str:
    """The error's ``message``: the worker's own Dutch text for a full disk (the app shows it), else the
    exception with its type."""
    if code == "cancelled":
        return "geannuleerd"
    if code == "disk_full" and DISK_FULL_TEXT.lower() in str(exc).lower():
        return str(exc)
    return f"{type(exc).__name__}: {exc}"


def serve(handlers: dict) -> None:
    """Answer exactly one request for a method in ``handlers``, then end the process.

    ``handlers[method](params, job)`` returns the result dict. The process ends with ``os._exit`` after flushing:
    a normal interpreter shutdown while the stdin reader thread still holds the stdin buffer (the app keeps stdin
    open until the answer arrived) can abort with "Fatal Python error: _enter_buffered_busy" and a core dump.
    """
    try:
        code = _serve(handlers)
    except BaseException:  # noqa: BLE001 - e.g. the app closed the protocol fd (EPIPE)
        traceback.print_exc(file=sys.stderr)
        code = 1
    _exit(code)


def _exit(code: int) -> None:
    for f in (sys.stdout, sys.stderr):
        try:
            f.flush()
        except (OSError, ValueError):
            pass
    os._exit(code)


def _serve(handlers: dict) -> int:
    channel = Channel()
    requests: "queue.Queue" = queue.Queue()
    cancel_event = threading.Event()
    threading.Thread(target=_reader, args=(requests, cancel_event), daemon=True).start()
    while True:
        msg = requests.get()
        if msg is None:
            return 0  # stdin closed before a request: nothing to do
        if not isinstance(msg, dict):
            continue
        rid = str(msg.get("id", ""))
        method = msg.get("method")
        params = msg.get("params") or {}
        if msg.get("v") != VERSION:
            channel.send({"id": rid, "error": {"code": "bad_request", "message": f"protocolversie {msg.get('v')!r} onbekend"}})
            return 2
        handler = handlers.get(method)
        if handler is None:
            channel.send({"id": rid, "error": {"code": "bad_request", "message": f"onbekende methode {method!r}"}})
            return 2
        try:
            result = handler(params, Job(channel, rid, cancel_event))
        except BaseException as exc:  # noqa: BLE001 - every failure becomes a protocol error
            code = _error_code(exc)
            if code != "cancelled":
                traceback.print_exc(file=sys.stderr)
            message = _error_message(exc, code)
            channel.send({"id": rid, "error": {"code": code, "message": message}})
            return 1 if code != "cancelled" else 0
        channel.send({"id": rid, "result": result})
        return 0
