"""The browser version and what it loads: the app's own files (WEB_DIR, a release's maatwerk-web bundle), the
show list (data/index.json), the shows' files (data/p<pk>/…) and their audio (data/a/…), all behind the login."""

import json
import logging
import re
from datetime import date
from pathlib import Path
from urllib.parse import urlsplit

from django.conf import settings
from django.http import Http404, HttpResponse, JsonResponse
from django.utils import timezone
from django.views.decorators.csrf import csrf_exempt
from django.views.decorators.http import require_POST

from core import reports
from core.files import REVALIDATE, file_response
from meldingen import api as meldingen_api

from . import processing
from .models import Package, Show

#: Not served from the bundle (test pages of the build).
WEB_SKIP = {"engine-test.html", "engine-test.js", "index.html"}
INDEX_FORMAT = "maatwerk-web-index"
log = logging.getLogger(__name__)


def app(request):
    """The browser version's page. A <base> makes its relative URLs work at /maatwerk too (without the slash)."""
    index = settings.WEB_DIR / "index.html"
    if not index.is_file():
        return HttpResponse("De webversie is niet geïnstalleerd op deze server (WEB_DIR).", status=503,
                            content_type="text/plain; charset=utf-8")
    html = index.read_text()
    base = f'<base href="{settings.FORCE_SCRIPT_NAME or ""}/">'
    html = re.sub(r"<head>", f"<head>\n{base}", html, count=1)
    r = HttpResponse(html, content_type="text/html; charset=utf-8")
    r["Cache-Control"] = REVALIDATE
    return r


def web_file(request, name):
    """One file of the bundle (mw_web.js, the wasm modules, the worker and worklet scripts)."""
    path = settings.WEB_DIR / name
    if name in WEB_SKIP or name.startswith(".") or not path.is_file():
        raise Http404
    return file_response(request, path, cache=REVALIDATE)


def help_file(request, name="index.html"):
    """The help page and its pictures (web extras phase E): the bundle's help/ folder, flat. The URL pattern only
    lets through one name with an extension (no slashes, no leading dot)."""
    path = settings.WEB_DIR / "help" / name
    if not path.is_file():
        raise Http404
    return file_response(request, path, cache=REVALIDATE)


def packages_json(show: Show) -> tuple[list[dict], int | None]:
    """The show's last packages, newest first, each with what changed against the one before (web-d.md), and the
    id of the package before the oldest listed (None: the list goes back to the show's first package). A browser
    that last saw a package older than that one misses changes the list does not hold."""
    ready = list(show.packages.filter(status__in=[Package.Status.READY, Package.Status.OLD])
                 .exclude(finished_at=None).order_by("-finished_at")[:processing.PAKKETTEN + 1])
    listed = [{"id": p.pk, "klaar": p.finished_at.isoformat(), "wijzigingen": p.changes or []}
              for p in ready[:processing.PAKKETTEN]]
    return listed, (ready[processing.PAKKETTEN].pk if len(ready) > processing.PAKKETTEN else None)


def index_json(request):
    """The shows with a ready package, as the browser version reads them (crates/mw-web/src/data.rs)."""
    shows = []
    for show in Show.objects.select_related("current").filter(current__status=Package.Status.READY):
        p = show.current
        songs = [{"key": s.key, "number": s.number, "title": s.title, "artist": s.artist or None, "path": s.path}
                 for s in p.songs.all()]
        pakketten, vorige = packages_json(show)
        shows.append({"id": show.key, "title": show.title, "dir": p.dir,
                      "last_song": p.last_song or (songs[0]["key"] if songs else None), "songs": songs,
                      "pakketten": pakketten, "vorige": vorige,
                      "premiere": show.premiere.isoformat() if show.premiere else None})
    r = JsonResponse({"format": INDEX_FORMAT, "version": 1, "shows": shows}, json_dumps_params={"ensure_ascii": False})
    r["Cache-Control"] = REVALIDATE
    return r


def _package_dir(dir: str) -> Package:
    m = re.fullmatch(r"p(\d+)", dir)
    if not m:
        raise Http404
    p = Package.objects.filter(pk=int(m.group(1)), status__in=[Package.Status.READY, Package.Status.OLD]).first()
    if p is None or not p.root.is_dir():
        raise Http404
    return p


def data_file(request, dir, path):
    """A file of an unpacked package; the URL holds the package, so it is cached for good."""
    p = _package_dir(dir)
    root = p.root.resolve()
    target = (root / path).resolve()
    if root not in target.parents or not target.is_file():
        raise Http404
    return file_response(request, target, untrusted=True)


def content_file(request, name):
    """A content file (data/a/<sha256>-<bitrate>.opus: a transcoded source; data/a/<sha256>.mp3 and the like: audio
    a package carried compressed; shared by the packages that have it); the name holds its content, so it is cached
    for good."""
    path = processing.content_dir() / name
    if not processing.CONTENT_NAME.fullmatch(name) or not path.is_file():
        raise Http404
    return file_response(request, path, untrusted=True)


def download_package(request, pk):
    """The package as it was uploaded (for the desktop app)."""
    p = Package.objects.filter(pk=pk, status__in=[Package.Status.READY, Package.Status.OLD], no_audio=False).first()
    if p is None or not p.original.is_file():
        raise Http404
    title = p.show.title if p.show else Path(p.name).stem
    return file_response(request, p.original, filename=f"{title}.maatwerkpakket")


#: A crash report or a debug report from the browser version: at most this large.
REPORT_MAX = 1024 * 1024
#: What one user may send to `report` and `log` per day (per web process: two of them), then 429.
REPORT_DAY_MAX = 5 * 1024 * 1024
_sent: dict[tuple[int, date], int] = {}


def same_origin(request) -> bool:
    """Whether a POST without a CSRF token comes from Maatwerk's own pages. SameSite=Lax lets other *.vtk.be sites
    post with the session cookie (same site), so the browser's Sec-Fetch-Site must say same-origin; a browser
    without it is judged by its Origin (SITE_URL's); neither header: only locally (DEBUG, localhost)."""
    fetch_site = request.headers.get("Sec-Fetch-Site")
    if fetch_site is not None:
        return fetch_site == "same-origin"
    origin = request.headers.get("Origin")
    if origin is not None:
        site = urlsplit(settings.SITE_URL)
        return origin == f"{site.scheme}://{site.netloc}"
    return settings.DEBUG or request.get_host().rsplit(":", 1)[0] in ("localhost", "127.0.0.1")


def _within_day_max(user, size: int) -> bool:
    """Counts `size` bytes for `user` today; False (not counted) when that goes over REPORT_DAY_MAX."""
    today = timezone.localdate()
    for key in [k for k in _sent if k[1] != today]:
        del _sent[key]
    key = (user.pk, today)
    if _sent.get(key, 0) + size > REPORT_DAY_MAX:
        return False
    _sent[key] = _sent.get(key, 0) + size
    return True


def _store_report(request, kind: str) -> HttpResponse:
    """The browser version's report (`kind` "report": the crash overlay, `?debug=1`'s "Metingen doorsturen"; "log":
    step logging) appended to DATA_DIR/reports/<kind>-<month>.jsonl with who sent it and when (core.reports); a crash
    report also becomes a melding of kind crash. The browser sends
    these with fetch (no CSRF token): the login is checked (core.middleware), the origin (`same_origin`) and the
    amount per day (REPORT_DAY_MAX); nothing is read back."""
    if not same_origin(request):
        return JsonResponse({"fout": "Enkel vanuit Maatwerk zelf."}, status=403)
    body = request.body
    if len(body) > REPORT_MAX:
        return JsonResponse({"fout": "Te groot."}, status=413)
    if not _within_day_max(request.user, len(body)):
        return JsonResponse({"fout": "Te veel verslagen vandaag."}, status=429)
    try:
        data = json.loads(body or b"null")
    except ValueError:
        data = body.decode("utf-8", "replace")
    now = timezone.now()
    line = json.dumps({"at": now.isoformat(timespec="seconds"), "user": request.user.email, kind: data},
                      ensure_ascii=False)
    reports.append(kind, line, f"{now:%Y-%m}")
    if kind == "report":  # the crash overlay's report is also a melding (Beheer → Meldingen)
        try:
            meldingen_api.from_crash_report(request.user, data)
        except Exception:  # noqa: BLE001 (the file has it; the browser needs no error)
            log.exception("crashmelding niet bewaard")
    return HttpResponse(status=204)


@csrf_exempt
@require_POST
def report(request):
    return _store_report(request, "report")


@csrf_exempt
@require_POST
def log(request):
    return _store_report(request, "log")
