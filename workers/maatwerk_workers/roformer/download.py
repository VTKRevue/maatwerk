"""Model download: pinned URLs, sha256-checked, ``<file>.part`` then rename (DESIGN.md §6.3 "Roformer worker").

Into ``{MAATWERK_MODELS or HF_HOME}/roformer/`` (the app sets ``HF_HOME`` to ``{data}/models``). A file that is
there with the right size counts as downloaded (it was only renamed into place after its sha256 matched). Left-over
``*.part`` files (a download killed halfway) are removed first. URLs are tried in order; an HTTP error, a broken
connection or a wrong checksum moves on to the next. Errors:

- every URL failed to connect (DNS, refused, unreachable: before any byte): the text names "could not connect",
  which the app's ``setup::looks_offline`` reads as "geen internetverbinding";
- a full disk: stops at once, "Niet genoeg schijfruimte om het model … te downloaden (±… GB nodig)";
- anything else (a timeout halfway, TLS, 404, a wrong checksum, or a mix with a failed connection): a neutral
  text that ``looks_offline`` does not match (no "urlopen error", no "connection refused").
"""

import errno
import hashlib
import http.client
import os
import shutil
import socket
import ssl
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

from .configs import ModelSpec

BLOCK = 1 << 20
TIMEOUT_S = 60

# errno values of a failed connect (Linux/macOS names; Windows sockets report the WSA codes).
_CONNECT_ERRNOS = {getattr(errno, n) for n in ("ECONNREFUSED", "ENETUNREACH", "EHOSTUNREACH", "ENETDOWN",
                                                "EHOSTDOWN", "WSAECONNREFUSED", "WSAENETUNREACH",
                                                "WSAEHOSTUNREACH", "WSAENETDOWN", "WSAEHOSTDOWN")
                   if hasattr(errno, n)}


class DownloadError(Exception):
    pass


class _NoConnection(Exception):
    """urlopen could not connect (before any byte)."""


def models_dir() -> Path:
    """``$MAATWERK_MODELS/roformer``, else ``$HF_HOME/roformer``, else ``~/.cache/huggingface/roformer``."""
    base = os.environ.get("MAATWERK_MODELS") or os.environ.get("HF_HOME")
    if not base:
        base = os.path.join(os.path.expanduser("~"), ".cache", "huggingface")
    return Path(base) / "roformer"


def present(spec: ModelSpec, directory: Path = None) -> bool:
    path = (directory or models_dir()) / spec.file
    try:
        return path.stat().st_size == spec.size
    except OSError:
        return False


def _connect_failure(reason) -> bool:
    """The reason of a URLError raised by urlopen: a failed connect (DNS, refused, unreachable, connect timeout)?
    TLS errors are not (the server answered)."""
    if isinstance(reason, ssl.SSLError):
        return False
    if isinstance(reason, (socket.gaierror, ConnectionRefusedError, socket.timeout, TimeoutError)):
        return True
    return isinstance(reason, OSError) and reason.errno in _CONNECT_ERRNOS


def _gb(size: int) -> str:
    return f"{max(size, 100_000_000) / 1e9:.1f}".replace(".", ",")


def _disk_full(spec: ModelSpec, directory: Path) -> DownloadError:
    return DownloadError(f"Niet genoeg schijfruimte om het model {spec.file} te downloaden (±{_gb(spec.size)} GB "
                         f"nodig in {directory})")


def remove_stale_parts(directory: Path) -> None:
    """Removes ``*.part`` files: a download that was killed (no ``finally``) leaves one behind."""
    try:
        parts = list(directory.glob("*.part"))
    except OSError:
        return
    for part in parts:
        try:
            part.unlink()
        except OSError:
            pass


def ensure(spec: ModelSpec, directory: Path = None, progress=None, check=None) -> Path:
    """The checkpoint of ``spec``, downloaded first when missing.

    ``progress(done_bytes, total_bytes)`` after every block; ``check()`` is called before every block and
    stops the download by raising (``Job.check``); the ``.part`` file is removed then too.
    """
    directory = directory or models_dir()
    path = directory / spec.file
    remove_stale_parts(directory)
    if present(spec, directory):
        return path
    directory.mkdir(parents=True, exist_ok=True)
    try:
        if shutil.disk_usage(directory).free < spec.size:
            raise _disk_full(spec, directory)
    except OSError:
        pass  # no figure: the download itself will tell
    part = path.with_name(path.name + ".part")
    errors = []  # (host, neutral text or None for a failed connect, connect failure)
    for url in spec.urls:
        host = urllib.parse.urlsplit(url).netloc
        try:
            _fetch(url, part, spec, progress, check)
            os.replace(part, path)
            return path
        except _NoConnection as exc:
            errors.append((host, None, str(exc)))
        except DownloadError as exc:  # wrong size or checksum
            errors.append((host, str(exc), None))
        except urllib.error.HTTPError as exc:
            errors.append((host, f"{url}: HTTP {exc.code} {exc.reason}", None))
        except urllib.error.URLError as exc:  # TLS and the like
            errors.append((host, f"{host}: {exc.reason}", None))
        except (OSError, http.client.HTTPException) as exc:  # a timeout or a broken connection halfway
            if isinstance(exc, OSError) and exc.errno == errno.ENOSPC:
                raise _disk_full(spec, directory) from exc
            errors.append((host, f"{host}: downloaden onderbroken ({type(exc).__name__}: {exc})", None))
        finally:
            _remove(part)
    if errors and all(text is None for _, text, _ in errors):
        reasons = "; ".join(f"{host}: {why}" for host, _, why in errors)
        raise DownloadError(f"kon het model {spec.file} niet downloaden (could not connect: {reasons})")
    # Neutral: a failed connect next to another failure is named without the words setup::looks_offline matches.
    reasons = "; ".join(text if text is not None else f"{host}: geen verbinding" for host, text, _ in errors)
    raise DownloadError(f"kon het model {spec.file} niet downloaden ({reasons})")


def _fetch(url: str, part: Path, spec: ModelSpec, progress, check) -> None:
    request = urllib.request.Request(url, headers={"User-Agent": "maatwerk-workers"})
    digest = hashlib.sha256()
    done = 0
    try:
        response = urllib.request.urlopen(request, timeout=TIMEOUT_S)
    except urllib.error.URLError as exc:
        if not isinstance(exc, urllib.error.HTTPError) and _connect_failure(exc.reason):
            raise _NoConnection(exc.reason) from exc
        raise
    with response, open(part, "wb") as out:
        while True:
            if check is not None:
                check()
            block = response.read(BLOCK)
            if not block:
                break
            out.write(block)
            digest.update(block)
            done += len(block)
            if done > spec.size:
                raise DownloadError(f"{url}: groter dan verwacht")
            if progress is not None:
                progress(done, spec.size)
        out.flush()
        os.fsync(out.fileno())
    if done != spec.size:
        raise DownloadError(f"{url}: {done} van {spec.size} bytes ontvangen")
    if digest.hexdigest() != spec.sha256:
        raise DownloadError(f"{url}: controlegetal (sha256) klopt niet")


def _remove(path: Path) -> None:
    try:
        path.unlink()
    except FileNotFoundError:
        pass
