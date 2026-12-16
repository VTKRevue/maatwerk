"""Beheer → Versie: bijwerken to a newer release from Beheer (beheerders), as Shiften's Beheer → Versie.

The app never touches git or Docker: it can only ask, by dropping a file in DATA_DIR/update/. On the server, a systemd
path unit (deploy/install-updater.sh) then runs `deploy/update.sh --if-asked`, which installs that release exactly as
by hand (backup, rollback) and writes back how it went. The files are described at the top of that script.

Which releases there are, and their text, comes from GitHub's API (unauthenticated, cached, with a timeout): a release
counts once its browser version is attached, the same rule as update.sh's `published`. When GitHub cannot be asked,
the page says so and the rest of Beheer works as before."""

import datetime as dt
import os
import re
import tempfile
import time
from dataclasses import dataclass

import requests
from django.conf import settings
from django.utils import timezone

from core import version
from core.models import audit

REPO = "VTKRevue/maatwerk"
API = f"https://api.github.com/repos/{REPO}/releases"
#: A release's tag, the same rule as update.sh's (`^v[0-9]+\.[0-9]+\.[0-9]+$`); fullmatch, so no trailing newline.
TAG = re.compile(r"v([0-9]+)\.([0-9]+)\.([0-9]+)")
TIMEOUT_S = 4
#: GitHub is asked at most once in this many seconds (per process); after a failure, once in FAILED_CACHE_S, but
#: after "too many requests" (403, 429: the unauthenticated limit) only once in CACHE_S again.
CACHE_S = 600
FAILED_CACHE_S = 120
LIMITED = (403, 429)
#: An update asked for and still lying there after this long: nothing on the server picks it up.
NO_ANSWER = dt.timedelta(seconds=30)
#: Busy for longer than an update can take: it was stopped (a reboot, say). The service has no time limit of its own;
#: update.sh's steps have one: about an hour together (published 1 min, fetch 5, build 30, the worker 15, up and
#: back 2 × 5, plus their seconds), twice when an update by hand runs first (tests/test_update_sh.py checks it).
STOPPED = dt.timedelta(hours=2, minutes=30)
LOG_LINES = 80
MAX_TEXT = 5000


@dataclass(frozen=True)
class Release:
    tag: str
    number: tuple[int, int, int]
    name: str
    text: str  # the release text (the release commit's message without its first line)
    published: dt.datetime | None
    url: str


@dataclass
class Run:
    """The last update on the server (update.sh's status and log)."""

    state: str  # busy, done, failed, stopped
    tag: str
    started: dt.datetime | None
    finished: dt.datetime | None
    log: str

    @property
    def took(self) -> dt.timedelta | None:
        return self.finished - self.started if self.started and self.finished else None

    @property
    def took_text(self) -> str:
        if self.took is None:
            return ""
        s = max(0, int(self.took.total_seconds()))
        return f"{s // 60} min {s % 60} s" if s >= 60 else f"{s} s"


@dataclass
class Status:
    version: str  # Cargo.toml's, as the browser version in the image says; "" when it does not say
    commit: str  # GIT_COMMIT, set by update.sh; "" when built another way
    releases: list[Release] | None  # published, newest first; None when GitHub could not be asked
    check_failed: str
    asked_at: dt.datetime | None  # an update asked for, not started yet
    asked_tag: str
    run: Run | None
    processing: int  # packages being processed or waiting for the worker
    now: dt.datetime

    @property
    def tag(self) -> str:
        return f"v{self.version}" if self.version else ""

    @property
    def number(self) -> tuple[int, int, int] | None:
        return number(self.version)

    @property
    def current(self) -> Release | None:
        return next((r for r in self.releases or [] if r.tag == self.tag), None)

    @property
    def newer(self) -> list[Release] | None:
        """The releases newer than what runs, newest first; None when that cannot be told."""
        if self.releases is None or self.number is None:
            return None
        return [r for r in self.releases if r.number > self.number]

    @property
    def latest(self) -> Release | None:
        return self.releases[0] if self.releases else None

    @property
    def target(self) -> Release | None:
        """What the button offers: the newest release, when it is newer than what runs (or that is unknown)."""
        newer = self.newer
        if newer is None:
            return self.latest if self.releases and self.number is None else None
        return newer[0] if newer else None

    @property
    def busy(self) -> bool:
        return bool(self.asked_at) or bool(self.run and self.run.state == "busy")

    @property
    def no_answer(self) -> bool:
        return bool(self.asked_at) and self.now - self.asked_at > NO_ANSWER

    @property
    def waiting(self) -> bool:
        """Something is on its way: the page asks again in a moment."""
        return self.busy and not self.no_answer

    @property
    def key(self) -> str:
        """Changes when the page would show something else (the page polls it while waiting)."""
        run = self.run
        return "|".join([self.version, self.commit, self.asked_tag if self.asked_at else "", str(self.no_answer),
                         run.state if run else "", run.started.isoformat() if run and run.started else ""])


def number(text: str) -> tuple[int, int, int] | None:
    m = re.match(r"([0-9]+)\.([0-9]+)\.([0-9]+)", text or "")
    return (int(m[1]), int(m[2]), int(m[3])) if m else None


def folder():
    return settings.DATA_DIR / "update"


# --- GitHub --------------------------------------------------------------------------------------------------------

_cache: dict = {"at": None, "releases": None, "error": "", "limited": False}


class _Limited(ValueError):
    """GitHub says: too many requests."""


def forget() -> None:
    """Drops the cached answer (tests)."""
    _cache.update(at=None, releases=None, error="", limited=False)


def _get():
    return requests.get(API, params={"per_page": 30}, timeout=TIMEOUT_S, allow_redirects=False,
                        headers={"Accept": "application/vnd.github+json", "User-Agent": "maatwerk-server"})


def releases(fetch: bool = True) -> tuple[list[Release] | None, str]:
    """(the published releases, newest first, or None; why not). Asks GitHub when the cached answer is too old
    (never with fetch=False)."""
    at = _cache["at"]
    age = CACHE_S if _cache["releases"] is not None or _cache["limited"] else FAILED_CACHE_S
    if fetch and (at is None or time.monotonic() - at >= age):
        limited = False
        try:
            found, error = _parse(_get()), ""
        except requests.RequestException as e:
            found, error = None, f"GitHub niet bereikbaar ({type(e).__name__})"
        except ValueError as e:
            found, error, limited = None, str(e) or "onverwacht antwoord van GitHub", isinstance(e, _Limited)
        _cache.update(at=time.monotonic(), releases=found, error=error, limited=limited)
    return _cache["releases"], _cache["error"]


def _parse(r) -> list[Release]:
    if r.status_code != 200:
        raise (_Limited if r.status_code in LIMITED else ValueError)(f"antwoord {r.status_code} van GitHub")
    try:
        data = r.json()
    except ValueError:
        raise ValueError("onverwacht antwoord van GitHub") from None
    if not isinstance(data, list):
        raise ValueError("onverwacht antwoord van GitHub")
    found = []
    for item in data:
        if not isinstance(item, dict) or item.get("draft"):
            continue
        tag = item.get("tag_name")
        m = TAG.fullmatch(tag) if isinstance(tag, str) else None
        if m is None:
            continue
        assets = item.get("assets")
        names = {a.get("name") for a in assets if isinstance(a, dict)} if isinstance(assets, list) else set()
        if f"maatwerk-web-{tag[1:]}.tar.gz" not in names:  # update.sh's `published`: the browser version is there
            continue
        name, text, url = item.get("name"), item.get("body"), item.get("html_url")
        found.append(Release(
            tag=tag, number=(int(m[1]), int(m[2]), int(m[3])),
            name=name[:200] if isinstance(name, str) and name.strip() else f"Maatwerk {tag}",
            text=text.strip()[:MAX_TEXT] if isinstance(text, str) else "",
            published=_moment(item.get("published_at")),
            url=url if isinstance(url, str) and url.startswith(f"https://github.com/{REPO}/") else "",
        ))
    found.sort(key=lambda r: r.number, reverse=True)
    return found


# --- The server's side ---------------------------------------------------------------------------------------------

def status(fetch: bool = True) -> Status:
    from library.models import Package

    now = timezone.now()
    path = folder()
    found, error = releases(fetch)
    asked = _read(path / "request").strip()
    return Status(
        version=version.web_version(), commit=settings.GIT_COMMIT, releases=found, check_failed=error,
        asked_at=_mtime(path / "request"), asked_tag=asked if TAG.fullmatch(asked) else "",
        run=_run(path, now),
        processing=Package.objects.filter(status__in=[Package.Status.WAITING, Package.Status.BUSY]).count(),
        now=now,
    )


def newer_release() -> Release | None:
    """For Beheer's start page: the newest release when it is newer than what runs (None when unknown)."""
    found, _ = releases()
    running = number(version.web_version())
    if not found or running is None:
        return None
    return found[0] if found[0].number > running else None


def ask_update(actor, tag: str) -> str:
    """Asks the server to update to `tag`: "" when asked, else why not. May raise OSError (the folder isn't ours,
    see deploy/install-updater.sh)."""
    now = status()
    if now.busy:
        return "Er loopt al een update."
    if now.processing:
        return "Er wordt nog een pakket verwerkt. Bijwerken kan zodra het klaar is."
    target = now.target
    if target is None or tag != target.tag:
        return "Die versie kan niet (meer). Kijk de lijst hieronder opnieuw na."
    folder().mkdir(exist_ok=True)
    # Whole or not at all: the server's path unit starts as soon as `request` exists, so it appears with its line
    # (written aside, then linked in; a link never replaces a request that is there).
    fd, aside = tempfile.mkstemp(dir=folder(), prefix=".request-")
    try:
        with os.fdopen(fd, "w") as file:
            file.write(f"{target.tag}\n")
        os.link(aside, folder() / "request")
    except FileExistsError:
        return "Er loopt al een update."
    finally:
        os.unlink(aside)
    audit(actor, "bijwerken", f"Bijwerken naar {target.tag} gevraagd.")
    return ""


def withdraw(actor) -> bool:
    """Takes back an update nothing on the server picked up (no answer)."""
    now = status(fetch=False)
    if not now.no_answer:
        return False
    (folder() / "request").unlink(missing_ok=True)
    audit(actor, "bijwerken", f"Bijwerken naar {now.asked_tag or '?'} ingetrokken: geen antwoord van de server.")
    return True


def _run(path, now) -> Run | None:
    fields = dict(line.partition("=")[::2] for line in _read(path / "status").splitlines())
    state = fields.get("state", "").strip()
    if state not in ("busy", "done", "failed"):
        return None
    started, finished = _moment(fields.get("started")), _moment(fields.get("finished"))
    if state == "busy" and (started is None or now - started > STOPPED):
        state = "stopped"
    tag = fields.get("tag", "").strip()
    log = "\n".join(_read(path / "update.log").splitlines()[-LOG_LINES:])
    return Run(state, tag if TAG.fullmatch(tag) else "", started, finished, log)


def _moment(text) -> dt.datetime | None:
    try:
        moment = dt.datetime.fromisoformat(text.strip()) if isinstance(text, str) and text.strip() else None
    except ValueError:
        return None
    if moment is not None and moment.tzinfo is None:
        return None
    return moment


def _mtime(path) -> dt.datetime | None:
    try:
        return dt.datetime.fromtimestamp(path.stat().st_mtime, tz=dt.UTC)
    except OSError:
        return None


def _read(path) -> str:
    try:
        return path.read_text(errors="replace")
    except OSError:
        return ""
