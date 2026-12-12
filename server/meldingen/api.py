"""`POST api/melding` (a problem or an idea from the browser version), crash reports as meldingen, and what api/ik
tells a beheerder about new ones (docs/agents/web-c.md, "Contract")."""

import base64
import binascii
import json
import re

from django.db import transaction
from django.http import JsonResponse
from django.utils import timezone
from django.views.decorators.http import require_POST

from .models import Melding, Seen, folder

#: The text at most this many characters; a screenshot at most SCREENSHOT_MAX bytes (decoded); the whole request
#: at most BODY_MAX (the screenshot in base64, the environment; below DATA_UPLOAD_MAX_MEMORY_SIZE).
TEXT_MAX = 10_000
TITLE_MAX = 200
SCREENSHOT_MAX = 4 * 1024 * 1024
ENVIRONMENT_MAX = 1024 * 1024
BODY_MAX = 7 * 1024 * 1024
DATA_URL = "data:image/png;base64,"
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
#: api/ik's "laatste": at most this many.
LATEST = 5

CRASH_TITLES = {"panic": "Vastgelopen door een fout", "engine": "De audio-engine liep vast",
                "frozen": "Reageerde niet meer"}


def _json(data, status=200):
    r = JsonResponse(data, status=status, json_dumps_params={"ensure_ascii": False})
    r["Cache-Control"] = "no-store"
    return r


def _fout(text, status=400):
    return _json({"fout": text}, status)


@require_POST
def melding(request):
    """A problem or an idea. CSRF as every POST (X-CSRFToken); logged in (core.middleware)."""
    try:
        announced = int(request.headers.get("Content-Length") or 0)
    except ValueError:
        announced = 0
    if announced > BODY_MAX:
        return _fout("Te groot (een schermafbeelding mag hoogstens 4 MB zijn).", 413)
    try:
        data = json.loads(request.body or b"null")
    except ValueError:
        return _fout("Onleesbare vraag (geen JSON).")
    if not isinstance(data, dict):
        return _fout("Onleesbare vraag.")
    kind = data.get("soort")
    if kind not in (Melding.Kind.PROBLEEM, Melding.Kind.IDEE):
        return _fout('"soort" moet "probleem" of "idee" zijn.')
    text, title = data.get("tekst"), data.get("titel") or ""
    if not isinstance(text, str) or not text.strip():
        return _fout("Schrijf wat er misliep." if kind == Melding.Kind.PROBLEEM else "Schrijf je idee.")
    if len(text) > TEXT_MAX:
        return _fout(f"De tekst is te lang (hoogstens {TEXT_MAX} tekens).")
    if not isinstance(title, str):
        return _fout('"titel" moet tekst zijn.')
    environment = data.get("omgeving") or {}
    if not isinstance(environment, dict):
        return _fout('"omgeving" moet een object zijn.')
    if len(json.dumps(environment)) > ENVIRONMENT_MAX:
        return _fout("De meegestuurde gegevens zijn te groot.", 413)
    png = None
    shot = data.get("schermafbeelding")
    if shot:
        if not isinstance(shot, str) or not shot.startswith(DATA_URL):
            return _fout("De schermafbeelding moet een PNG zijn (data:image/png;base64,…).")
        if (len(shot) - len(DATA_URL)) * 3 // 4 > SCREENSHOT_MAX + 3:
            return _fout("De schermafbeelding is te groot (hoogstens 4 MB).", 413)
        try:
            png = base64.b64decode(shot[len(DATA_URL):], validate=True)
        except (binascii.Error, ValueError):
            return _fout("De schermafbeelding is onleesbaar.")
        if len(png) > SCREENSHOT_MAX:
            return _fout("De schermafbeelding is te groot (hoogstens 4 MB).", 413)
        if not png.startswith(PNG_MAGIC):
            return _fout("De schermafbeelding is geen PNG.")

    with transaction.atomic():
        m = Melding.objects.create(kind=kind, user=request.user, title=title.strip()[:TITLE_MAX], text=text.strip(),
                                   environment=environment)
        if png is not None:
            folder().mkdir(parents=True, exist_ok=True)
            name = f"{m.pk}.png"
            tmp = folder() / f"{name}.tmp"
            tmp.write_bytes(png)
            tmp.replace(folder() / name)
            m.screenshot = name
            m.save(update_fields=["screenshot"])
    return _json({"id": m.pk}, 201)


def _crash_group(what: str, detail: str) -> str:
    """The same crash in another session: the kind and the message's first line, numbers left out."""
    first = (detail.strip().splitlines() or [""])[0]
    return re.sub(r"\d+", "#", f"{what}: {first}")[:300]


def from_crash_report(user, data) -> Melding | None:
    """The browser's crash overlay report (main.js `crash`: {"kind": "crash", "what": panic|engine|frozen,
    "detail", …}) as a melding of kind crash, one per report; other reports (the debug overlay's) are not."""
    if not isinstance(data, dict) or data.get("kind") != "crash":
        return None
    what = str(data.get("what") or "?")[:40]
    detail = str(data.get("detail") or "")[:TEXT_MAX] or "(geen foutmelding)"
    return Melding.objects.create(kind=Melding.Kind.CRASH, user=user, title=CRASH_TITLES.get(what, f"Crash ({what})"),
                                  text=detail, environment=data, group=_crash_group(what, detail))


def seen_at(user):
    return Seen.objects.filter(user=user).values_list("at", flat=True).first()


def mark_seen(user, now=None) -> None:
    Seen.objects.update_or_create(user=user, defaults={"at": now or timezone.now()})


def new_for(user):
    """Open meldingen made after the beheerder last opened Beheer → Meldingen (all open ones if never)."""
    qs = Melding.objects.filter(status=Melding.Status.OPEN)
    at = seen_at(user)
    return qs.filter(created__gt=at) if at else qs


def summary(user) -> dict:
    """api/ik's "meldingen" for a beheerder: {"nieuw": n, "laatste": the newest LATEST of those}."""
    new = new_for(user).select_related("user")
    return {"nieuw": new.count(),
            "laatste": [{"id": m.pk, "soort": m.kind, "titel": m.heading, "van": m.from_name,
                         "wanneer": m.created.isoformat()} for m in new[:LATEST]]}


def delete(m: Melding) -> None:
    """The melding and its screenshot."""
    path = m.screenshot_path
    m.delete()
    if path is not None:
        path.unlink(missing_ok=True)


def as_json(m: Melding, screenshot: bool = False, note: bool = False) -> dict:
    """A melding as Beheer's download and Mijn gegevens' download give it; the beheerders' own note only with
    `note` (Beheer's)."""
    out = {"id": m.pk, "soort": m.kind, "titel": m.title, "tekst": m.text, "omgeving": m.environment,
           "gemaakt": m.created.isoformat(), "status": m.status,
           "opgelost_op": m.resolved_at.isoformat() if m.resolved_at else None}
    if note:
        out["notitie"] = m.note
    if screenshot:
        path = m.screenshot_path
        out["schermafbeelding"] = (DATA_URL + base64.b64encode(path.read_bytes()).decode()
                                   if path is not None and path.is_file() else None)
    return out
