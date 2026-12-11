"""The browser version and what it loads: the app's own files (WEB_DIR, a release's maatwerk-web bundle), the
show list (data/index.json) and the shows' files (data/p<pk>/…), all behind the login."""

import re
from pathlib import Path

from django.conf import settings
from django.http import Http404, HttpResponse, JsonResponse

from core.files import REVALIDATE, file_response

from .models import Package, Show

#: Not served from the bundle (test pages of the build).
WEB_SKIP = {"engine-test.html", "engine-test.js", "index.html"}
INDEX_FORMAT = "maatwerk-web-index"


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


def index_json(request):
    """The shows with a ready package, as the browser version reads them (crates/mw-web/src/data.rs)."""
    shows = []
    for show in Show.objects.select_related("current").filter(current__status=Package.Status.READY):
        p = show.current
        songs = [{"key": s.key, "number": s.number, "title": s.title, "artist": s.artist or None, "path": s.path}
                 for s in p.songs.all()]
        shows.append({"id": show.key, "title": show.title, "dir": p.dir,
                      "last_song": p.last_song or (songs[0]["key"] if songs else None), "songs": songs})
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
    return file_response(request, target)


def download_package(request, pk):
    """The package as it was uploaded (for the desktop app)."""
    p = Package.objects.filter(pk=pk, status__in=[Package.Status.READY, Package.Status.OLD]).first()
    if p is None or not p.original.is_file():
        raise Http404
    title = p.show.title if p.show else Path(p.name).stem
    return file_response(request, p.original, filename=f"{title}.maatwerkpakket")
