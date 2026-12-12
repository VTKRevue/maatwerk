"""Asks Revue Shiften whether an address is a member, and of which werkgroepen (Shiften's /api/lid/), and which
werkgroepen there are (/api/werkgroepen/, for Beheer → Toegang), with the key both apps share: SHIFTEN_API_KEY here,
MAATWERK_API_KEY there."""

import logging
import time

import requests
from django.conf import settings

log = logging.getLogger(__name__)

#: Shiften did not answer (down, slow, wrong key): neither yes nor no.
UNREACHABLE = object()
#: A problem with Shiften goes to Beheer → Logboek at most once in this many seconds (per process).
REPORT_EVERY_S = 3600
_reported = {"at": -REPORT_EVERY_S}
#: After Shiften could not tell, `member` answers UNREACHABLE without asking for this many seconds (per process):
#: a Shiften that is down costs one request a wait (the timeout) per BREAK_S, not every request of every user.
BREAK_S = 300
_broken = {"at": None}


def _problem(text: str):
    log.warning("Shiften: %s", text)
    now = time.monotonic()
    if now - _reported["at"] >= REPORT_EVERY_S:
        _reported["at"] = now
        from core.models import audit

        audit(None, "shiften", f"Shiften kon niet zeggen wie in de werkgroep zit: {text}")
    return UNREACHABLE


def broken() -> bool:
    """Whether Shiften could not tell within the last BREAK_S (then `member` does not ask)."""
    at = _broken["at"]
    return at is not None and time.monotonic() - at < BREAK_S


def mend() -> None:
    """Shiften answers again (or tests): `member` asks it from now on."""
    _broken["at"] = None


def _get(path: str, timeout: float, **params):
    return requests.get(f"{settings.SHIFTEN_URL}{path}", params=params or None,
                        headers={"Authorization": f"Bearer {settings.SHIFTEN_API_KEY}"},
                        timeout=timeout, allow_redirects=False)


def _json(r):
    try:
        return r.json()
    except ValueError:
        return None


WRONG_KEY = "de sleutel klopt niet (SHIFTEN_API_KEY hier, MAATWERK_API_KEY in Shiften)"


def _ask_lid(email: str, timeout: float = 4) -> tuple[object, str]:
    """(answer, problem): Shiften's member dict, None (not a member), or UNREACHABLE with what went wrong."""
    try:
        r = _get("/api/lid/", timeout, email=email)
    except requests.RequestException as e:
        return UNREACHABLE, f"niet bereikbaar ({type(e).__name__})"
    data = _json(r)
    # "No member" is Shiften's own JSON 404; any other 404 (the API switched off: no MAATWERK_API_KEY there; a
    # wrong SHIFTEN_URL; the proxy) cannot say no.
    if r.status_code == 404 and isinstance(data, dict) and "error" in data:
        return None, ""
    if r.status_code == 401:  # a Shiften from before Dec. 2026; a newer one answers a wrong key with its 404 page
        return UNREACHABLE, WRONG_KEY
    if r.status_code != 200 or not isinstance(data, dict):
        return UNREACHABLE, f"antwoord {r.status_code} op /api/lid/ (staat de API aan in Shiften, en klopt de sleutel?)"
    return data, ""


def member(email: str):
    """Shiften's member with this address: {"first_name", "last_name", "werkgroepen": [slug, …]}; None when it has
    none (or no key is set); UNREACHABLE when it could not tell (also, without asking, for BREAK_S after that)."""
    if not settings.SHIFTEN_API_KEY:
        return None
    if broken():
        return UNREACHABLE
    found, problem = _ask_lid(email)
    if found is UNREACHABLE:
        _broken["at"] = time.monotonic()
        return _problem(problem)
    mend()
    return found


#: Shiften's werkgroepen are asked again after this many seconds (an answer that failed: after FAILED_CACHE_S).
LIST_CACHE_S = 300
FAILED_CACHE_S = 30
_list_cache: dict[str, tuple[float, object]] = {}
#: The answer could not be a list of werkgroepen: an older Shiften (or its API off) answers 404.
NO_LIST = object()


def _parse_werkgroepen(data) -> list[dict] | None:
    items = data.get("werkgroepen") if isinstance(data, dict) else None
    if not isinstance(items, list):
        return None
    out = []
    for w in items:
        if isinstance(w, dict) and isinstance(w.get("slug"), str) and w["slug"].strip():
            slug = w["slug"].strip().lower()[:50]
            naam = w.get("naam") if isinstance(w.get("naam"), str) and w["naam"].strip() else slug.capitalize()
            out.append({"slug": slug, "naam": naam.strip()[:80]})
    return sorted(out, key=lambda w: w["naam"].lower())


def werkgroepen(fresh: bool = False):
    """Shiften's werkgroepen, [{"slug", "naam"}, …] by name (cached LIST_CACHE_S); NO_LIST when this Shiften has
    no list (404: older, or its API off; also without a key); UNREACHABLE when it could not tell."""
    now = time.monotonic()
    hit = _list_cache.get("list")
    if hit and not fresh:
        age = now - hit[0]
        if age < (LIST_CACHE_S if isinstance(hit[1], list) else FAILED_CACHE_S):
            return hit[1]
    answer, problem = _ask_werkgroepen()
    if problem:
        log.warning("Shiften: werkgroepen: %s", problem)
    _list_cache["list"] = (now, answer)
    return answer


def forget_werkgroepen() -> None:
    _list_cache.clear()


def _ask_werkgroepen(timeout: float = 4) -> tuple[object, str]:
    """(answer, problem): the list, NO_LIST, or UNREACHABLE with what went wrong."""
    if not settings.SHIFTEN_API_KEY:
        return NO_LIST, ""
    try:
        r = _get("/api/werkgroepen/", timeout)
    except requests.RequestException as e:
        return UNREACHABLE, f"niet bereikbaar ({type(e).__name__})"
    if r.status_code == 404:
        return NO_LIST, ""
    if r.status_code == 401:
        return UNREACHABLE, WRONG_KEY
    found = _parse_werkgroepen(_json(r)) if r.status_code == 200 else None
    if found is None:
        return UNREACHABLE, f"onverwacht antwoord {r.status_code} op /api/werkgroepen/"
    return found, ""


def check(email: str, timeout: float = 3) -> dict:
    """A live check for Beheer → Status: {"ok": bool, "ms": answer time or None, "text": what it means}. Asks
    /api/werkgroepen/ (also refreshes that cache); an older Shiften without it is asked /api/lid/ for `email`. An
    answer ends `member`'s pause (see BREAK_S)."""
    if not settings.SHIFTEN_API_KEY:
        return {"ok": False, "ms": None,
                "text": "geen sleutel ingesteld (SHIFTEN_API_KEY): enkel de lijst en de beheerders komen binnen"}
    start = time.monotonic()
    found, problem = _ask_werkgroepen(timeout)
    older = found is NO_LIST
    if older:
        found, problem = _ask_lid(email, timeout)
    ms = None if problem.startswith("niet bereikbaar") else round((time.monotonic() - start) * 1000)
    if found is UNREACHABLE:
        return {"ok": False, "ms": ms, "text": problem}
    mend()
    if older:
        return {"ok": True, "ms": ms, "text": "antwoordt (een oudere Shiften: nog zonder lijst van werkgroepen)"}
    _list_cache["list"] = (time.monotonic(), found)
    return {"ok": True, "ms": ms, "text": f"antwoordt ({len(found)} werkgroepen)"}
