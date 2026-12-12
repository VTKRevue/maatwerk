"""`POST api/statistiek`: the browser version's session summary (docs/agents/web-c.md, "Contract"), every 5 minutes
and on pagehide. Upserted by `sessie`; the user is never stored (only a keyed code per period, stats.data).

CSRF: the page sends it with `navigator.sendBeacon`, which cannot set headers, so the token may come as `"csrf"` in
the JSON body instead of X-CSRFToken. Either way Django's own check runs (CsrfViewMiddleware: the token against the
cookie, and on HTTPS the Origin/Referer); no reliance on the Origin header alone (older Firefox leaves it out on
same-origin requests)."""

import json
import re
from datetime import timedelta

from django.http import HttpResponse, JsonResponse
from django.middleware.csrf import CsrfViewMiddleware
from django.utils import timezone
from django.views.decorators.csrf import csrf_exempt
from django.views.decorators.http import require_POST

from . import data as stats_data
from .models import Session

BODY_MAX = 64 * 1024
SESSION_ID = re.compile(r"^[A-Za-z0-9_-]{8,64}$")
COUNTER_NAME = re.compile(r"^[a-z0-9_]{1,32}$")
COUNTERS_MAX = 50
LOADS_MAX = 100
#: Upper bounds (a week of seconds; counts): a bad client cannot blow up the totals.
SECONDS_MAX = 7 * 24 * 3600
COUNT_MAX = 1_000_000
LOAD_MS_MAX = 10 * 60 * 1000
TEXTS = {"versie": ("version", 40), "browser": ("browser", 60), "systeem": ("system", 60), "scherm": ("screen", 30)}
NUMBERS = {"duur_s": ("duration_s", SECONDS_MAX), "actief_s": ("active_s", SECONDS_MAX),
           "speel_s": ("play_s", SECONDS_MAX), "nummers": ("songs", COUNT_MAX), "haperingen": ("dropouts", COUNT_MAX)}


class Bad(ValueError):
    pass


def _fout(text, status=400):
    r = JsonResponse({"fout": text}, status=status, json_dumps_params={"ensure_ascii": False})
    r["Cache-Control"] = "no-store"
    return r


def _int(v, top: int, what: str) -> int:
    if isinstance(v, bool) or not isinstance(v, (int, float)):
        raise Bad(f'"{what}" moet een getal zijn.')
    return max(0, min(top, int(v)))


def _text(v, n: int, what: str) -> str:
    if v is None:
        return ""
    if not isinstance(v, str):
        raise Bad(f'"{what}" moet tekst zijn.')
    return "".join(c for c in v if c.isprintable())[:n].strip()


def clean(body: dict) -> dict:
    """The fields of a Session from the browser's JSON (clamped; unknown keys ignored). Raises Bad."""
    out = {}
    for key, (field, n) in TEXTS.items():
        out[field] = _text(body.get(key), n, key)
    for key, (field, top) in NUMBERS.items():
        out[field] = _int(body.get(key, 0), top, key)
    loads = body.get("laadtijden_ms") or []
    if not isinstance(loads, list):
        raise Bad('"laadtijden_ms" moet een lijst zijn.')
    out["load_ms"] = [_int(v, LOAD_MS_MAX, "laadtijden_ms") for v in loads[:LOADS_MAX]]
    counters = body.get("tellers") or {}
    if not isinstance(counters, dict):
        raise Bad('"tellers" moet een object zijn.')
    kept = {}
    for name, n in counters.items():
        if len(kept) >= COUNTERS_MAX:
            break
        if isinstance(name, str) and COUNTER_NAME.match(name):  # other names are dropped, not refused
            kept[name] = _int(n, COUNT_MAX, f"tellers.{name}")
    out["counters"] = kept
    return out


def _csrf_ok(request, body: dict):
    """None when the CSRF check passes (header, or the body's "csrf"), else the refusal (core.views.csrf_failure)."""
    token = body.get("csrf")
    if "HTTP_X_CSRFTOKEN" not in request.META and isinstance(token, str):
        request.META["HTTP_X_CSRFTOKEN"] = token
    return CsrfViewMiddleware(lambda r: None).process_view(request, None, (), {})


@csrf_exempt  # checked below, after the body is read (the token may be in it)
@require_POST
def statistiek(request):
    try:
        announced = int(request.headers.get("Content-Length") or 0)
    except ValueError:
        announced = 0
    if announced > BODY_MAX or len(request.body) > BODY_MAX:
        return _fout("Te groot.", 413)
    try:
        body = json.loads(request.body or b"null")
    except ValueError:
        body = None
    if not isinstance(body, dict):
        return _fout("Onleesbare vraag (geen JSON-object).")
    refused = _csrf_ok(request, body)
    if refused is not None:
        return refused
    session = body.get("sessie")
    if not isinstance(session, str) or not SESSION_ID.match(session):
        return _fout('"sessie" ontbreekt of is ongeldig (8 tot 64 letters, cijfers, - of _).')
    try:
        fields = clean(body)
    except Bad as e:
        return _fout(str(e))
    now = timezone.now()
    Session.objects.update_or_create(
        session=session, defaults={**fields, "updated": now},
        create_defaults={**fields, "updated": now,
                         "started": now - timedelta(seconds=fields["duration_s"])})
    if fields["active_s"] or fields["play_s"]:
        stats_data.mark_user(request.user, now)
    r = HttpResponse(status=204)
    r["Cache-Control"] = "no-store"
    return r
