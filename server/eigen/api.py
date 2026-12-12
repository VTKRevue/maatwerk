"""The browser version's own layer on the server (docs/agents/web-a.md, "Contract"): `api/ik` (who is logged in,
the CSRF token, the generation) and `api/eigen[/<key>]` (the user's items, with versions so that the first save
to reach the server wins). Logged in only (core.middleware); every answer is the user's own data only."""

import re
import time

from django.db import IntegrityError, transaction
from django.db.models import Count, Sum
from django.http import HttpResponse, JsonResponse
from django.middleware.csrf import get_token
from django.utils import timezone
from django.views.decorators.http import require_GET, require_http_methods

from accounts.models import User
from core.version import web_version
from meldingen import api as meldingen_api

from . import keys
from .models import Item

#: One item at most this many bytes (UTF-8); per user at most MAX_TOTAL bytes and MAX_ITEMS items.
MAX_ITEM = 1024 * 1024
MAX_TOTAL = 50 * 1024 * 1024
MAX_ITEMS = 5000
GENERATION_HEADER = "X-Maatwerk-Generatie"


def _json(data, status=200):
    r = JsonResponse(data, status=status, json_dumps_params={"ensure_ascii": False})
    r["Cache-Control"] = "no-store"
    return r


def _fout(text, status):
    return _json({"fout": text}, status)


@require_GET
def ik(request):
    u = request.user
    me = {"id": u.pk, "voornaam": u.first_name, "naam": u.last_name, "email": u.email, "beheerder": u.beheerder,
          "csrf": get_token(request), "generatie": u.data_generation,
          # The web bundle on the server now: an open app that is older offers to reload (web-d.md).
          "versie": web_version()}
    if u.beheerder:  # new meldingen for the start screen (web-c.md)
        me["meldingen"] = meldingen_api.summary(u)
    return _json(me)


def _stamp(item: Item) -> str:
    return item.updated.isoformat()


@require_GET
def items(request):
    """All the user's items; `?zonder_tekst=1`: without their text (the cheap poll)."""
    with_text = request.GET.get("zonder_tekst") not in ("1", "true", "ja")
    qs = Item.objects.filter(user=request.user).order_by("key")
    if not with_text:
        qs = qs.defer("text")
    out = []
    for it in qs:
        row = {"key": it.key, "versie": it.version, "gewijzigd": _stamp(it)}
        if with_text:
            row["tekst"] = it.text
        out.append(row)
    return _json({"generatie": request.user.data_generation, "items": out})


def _version(header: str) -> int | None:
    """`"3"` (also `W/"3"` or a bare 3) → 3; anything else None."""
    m = re.fullmatch(r'\s*(?:W/)?"?(\d{1,18})"?\s*', header or "")
    return int(m.group(1)) if m else None


def _next_version(old: int | None) -> int:
    """A new version: higher than the old one and never one the server gave before, also after a restored backup
    (which takes the versions back; the browsers that had a later one put their text back over it, web-a.md):
    the clock in microseconds, or one more than the old one when that is higher. Versions 1, 2, … of before stay
    valid."""
    return max((old or 0) + 1, time.time_ns() // 1000)


def _mismatch(user: User, key: str, generation: str, create: bool, expected: int | None) -> bool:
    """The write would not match what the server has: another generation, an item to create that exists, or
    another version to replace (or none)."""
    current = User.objects.filter(pk=user.pk).values_list("data_generation", flat=True).first()
    if current != generation:
        return True
    version = Item.objects.filter(user=user, key=key).values_list("version", flat=True).first()
    return version is not None if create else version != expected


def _conflict(user: User, key: str):
    """409: what the server has now (the generation, and this key's version and text, or null)."""
    generation = User.objects.filter(pk=user.pk).values_list("data_generation", flat=True).first()
    it = Item.objects.filter(user=user, key=key).first()
    return _json({"generatie": generation, "versie": it.version if it else None, "tekst": it.text if it else None},
                 409)


@require_http_methods(["GET", "PUT", "DELETE"])
def item(request, key):
    if not keys.valid(key):
        return _fout("Deze sleutel bewaart de server niet.", 400)
    if request.method == "GET":
        it = Item.objects.filter(user=request.user, key=key).first()
        if it is None:
            return _fout("Niet gevonden.", 404)
        r = HttpResponse(it.text, content_type="text/plain; charset=utf-8")
        r["ETag"] = f'"{it.version}"'
        r["Cache-Control"] = "no-store"
        return r

    generation = request.headers.get(GENERATION_HEADER)
    if not generation:
        return _fout(f"De kop {GENERATION_HEADER} ontbreekt.", 400)
    if_match = request.headers.get("If-Match")
    create = request.method == "PUT" and (request.headers.get("If-None-Match") or "").strip() == "*"
    expected = None
    if not create:
        expected = _version(if_match or "")
        if expected is None:
            return _fout("If-Match (de versie die je vervangt) of If-None-Match: * ontbreekt.", 400)

    user = request.user
    # The version first (a stale If-Match with a big body is a conflict, not "too large"), before the body is read.
    if _mismatch(user, key, generation, create, expected):
        return _conflict(user, key)

    text = None
    if request.method == "PUT":
        try:  # before reading: a body over DATA_UPLOAD_MAX_MEMORY_SIZE would end in a 400
            announced = int(request.headers.get("Content-Length") or 0)
        except ValueError:
            announced = 0
        if announced > MAX_ITEM:
            return _fout(f"Te groot: één item mag hoogstens {MAX_ITEM // (1024 * 1024)} MB zijn.", 413)
        body = request.body
        if len(body) > MAX_ITEM:
            return _fout(f"Te groot: één item mag hoogstens {MAX_ITEM // (1024 * 1024)} MB zijn.", 413)
        try:
            text = body.decode("utf-8")
        except UnicodeDecodeError:
            return _fout("Geen geldige UTF-8-tekst.", 400)

    # One transaction (BEGIN IMMEDIATE, settings: the database is locked for writing from the start): the
    # generation and version checks and the write happen together; a second write with the same If-Match waits
    # and then finds the version changed. The version before the limits.
    with transaction.atomic():
        if _mismatch(user, key, generation, create, expected):
            return _conflict(user, key)
        if request.method == "DELETE":
            deleted, _ = Item.objects.filter(user=user, key=key, version=expected).delete()
            if not deleted:
                return _conflict(user, key)
            r = HttpResponse(status=204)
            r["Cache-Control"] = "no-store"
            return r

        size = len(body)
        old = Item.objects.filter(user=user, key=key).values_list("size", flat=True).first()
        totals = Item.objects.filter(user=user).aggregate(n=Count("id"), bytes=Sum("size"))
        if (totals["bytes"] or 0) - (old or 0) + size > MAX_TOTAL:
            return _fout(f"Je eigen gegevens zouden groter worden dan {MAX_TOTAL // (1024 * 1024)} MB.", 413)
        now = timezone.now()
        if create:
            if totals["n"] >= MAX_ITEMS:
                return _fout(f"Je hebt al {MAX_ITEMS} items op de server.", 413)
            version = _next_version(None)
            try:
                with transaction.atomic():
                    Item.objects.create(user=user, key=key, text=text, size=size, version=version, updated=now)
            except IntegrityError:  # made just now by another request
                return _conflict(user, key)
            return _json({"versie": version})
        # A conditional update: only the version the browser had is replaced.
        version = _next_version(expected)
        changed = Item.objects.filter(user=user, key=key, version=expected).update(
            text=text, size=size, version=version, updated=now)
        if not changed:
            return _conflict(user, key)
        return _json({"versie": version})
