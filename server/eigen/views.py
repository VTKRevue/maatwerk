"""Mijn gegevens: what Maatwerk keeps about you, download it, wipe it, remove your account. Only Maatwerk's own
database is touched: never Shiften or another app's login."""

import json
from collections import defaultdict

from django.contrib import messages
from django.contrib.auth import logout
from django.db import transaction
from django.http import HttpResponse
from django.shortcuts import redirect, render
from django.utils import timezone
from django.views.decorators.http import require_POST

from accounts.models import User, Werkgroep, new_generation
from core import reports
from core.models import audit
from library.models import Show, Song
from meldingen import api as meldingen_api

from .models import Item


def wipe(user: User) -> int:
    """All the user's items gone, and a new generation (browsers holding the old set drop it)."""
    with transaction.atomic():
        n, _ = Item.objects.filter(user=user).delete()
        user.data_generation = new_generation()
        user.save(update_fields=["data_generation"])
    return n


def remove_account(user: User) -> None:
    """The user and everything of theirs in Maatwerk's database: items, sessions, login links, the Google link
    (allauth), all by CASCADE. The Logboek keeps its lines (AuditLog.actor_name); the access list is Beheer's.
    Their meldingen stay without a name (SET_NULL), and the report files lose their address."""
    email = user.email
    with transaction.atomic():
        Item.objects.filter(user=user).delete()
        user.delete()
    reports.anonymise(email)


def _song_titles(show_keys):
    """{(show key, song key): (show title, song title)} from the shows' current packages."""
    shows = {s.key: s for s in Show.objects.filter(key__in=show_keys)}
    titles = {}
    for show in shows.values():
        titles[(show.key, None)] = show.title
        if show.current_id:
            for song in Song.objects.filter(package_id=show.current_id):
                titles[(show.key, song.key)] = song.title
    return titles


def overview(user: User) -> dict:
    """What the page shows: per show the songs with an own copy, the EQ presets, keymap, last session and play
    counts."""
    items = list(Item.objects.filter(user=user).defer("text").order_by("key"))
    songs = defaultdict(dict)  # show → song → {size, updated}
    presets, other = [], {}
    for it in items:
        parts = it.key.split("/")
        if parts[1] in ("song", "basis"):
            row = songs[parts[2]].setdefault(parts[3], {"size": 0, "updated": it.updated})
            row["size"] += it.size
            row["updated"] = max(row["updated"], it.updated)
            row["copy"] = row.get("copy") or parts[1] == "song"
        elif parts[1] == "eq-presets":
            presets.append({"name": parts[2].removesuffix(".json"), "size": it.size, "updated": it.updated})
        else:
            other[parts[1]] = it
    titles = _song_titles(list(songs))
    shows = []
    for show_key in sorted(songs):
        rows = [{"key": k, "title": titles.get((show_key, k)) or k, **v}
                for k, v in songs[show_key].items() if v.get("copy")]
        if rows:
            rows.sort(key=lambda r: r["title"].lower())
            shows.append({"key": show_key, "title": titles.get((show_key, None)) or show_key, "songs": rows})
    return {"shows": shows, "presets": presets, "keymap": other.get("keymap.toml"),
            "sessie": other.get("sessie.json"), "oefenen": other.get("oefenen.json"), "count": len(items), "size": sum(it.size for it in items)}


def via(user) -> str | None:
    """How `user` got in, as a member reads it: "werkgroep Muziek" (never Shiften: members do not know it),
    "Beheerder", "Toegangslijst"."""
    if user.access_via == User.Via.SHIFTEN:
        if not user.access_werkgroep:
            return "een werkgroep"
        w = Werkgroep.objects.filter(slug=user.access_werkgroep).first()
        return f"werkgroep {w.name if w else user.access_werkgroep}"
    return user.get_access_via_display() or None


def mijn_gegevens(request):
    user = request.user
    return render(request, "mijn_gegevens.html", {"me": user, "via": via(user), "data": overview(user), "tab": "mijn",
                                                  "meldingen": list(user.meldingen.all())})


def download(request):
    """Everything Maatwerk keeps of you, as one JSON file (the Logboek's lines about you are not in it: the privacy
    page says so)."""
    user = request.user
    data = {
        "format": "maatwerk-mijn-gegevens",
        "gemaakt": timezone.now().isoformat(),
        "account": {
            "voornaam": user.first_name, "naam": user.last_name, "email": user.email,
            "beheerder": user.beheerder, "toegang_via": via(user),
            "eerste_login": user.date_joined.isoformat() if user.date_joined else None,
            "laatste_login": user.last_login.isoformat() if user.last_login else None,
            "google_id": user.google_sub or None, "generatie": user.data_generation,
        },
        "items": [{"key": it.key, "versie": it.version, "gewijzigd": it.updated.isoformat(), "tekst": it.text}
                  for it in Item.objects.filter(user=user).order_by("key")],
        "meldingen": [meldingen_api.as_json(m, screenshot=True) for m in user.meldingen.order_by("created")],
        "toestellen": [{"apparaat": s.user_agent, "ingelogd": _iso(s.logged_in_at), "laatst_gezien": _iso(s.last_seen),
                        "verloopt": _iso(s.expire_date)}
                       for s in user.sessions.order_by("logged_in_at")],
        "rapporten": reports.lines_of(user.email),
    }
    r = HttpResponse(json.dumps(data, ensure_ascii=False, indent=1), content_type="application/json; charset=utf-8")
    r["Content-Disposition"] = f'attachment; filename="maatwerk-mijn-gegevens-{timezone.localdate():%Y%m%d}.json"'
    r["Cache-Control"] = "no-store"
    return r


def _iso(t):
    return t.isoformat() if t else None


def _confirmed(request) -> bool:
    if request.POST.get("bevestig") == "ja":
        return True
    messages.error(request, "Vink eerst aan dat je het zeker weet.")
    return False


@require_POST
def wipe_view(request):
    if not _confirmed(request):
        return redirect("mijn_gegevens")
    n = wipe(request.user)
    audit(request.user, "eigen", f"{request.user.full_name} wiste de eigen gegevens ({n} items).")
    messages.success(request, "Je eigen gegevens zijn gewist. Je account blijft.")
    return redirect("mijn_gegevens")


@require_POST
def remove_view(request):
    user = request.user
    if user.beheerder:
        messages.error(request, "Een beheerder kan het eigen account niet verwijderen. Vraag een andere beheerder "
                                "om je eerst geen beheerder meer te maken.")
        return redirect("mijn_gegevens")
    if not _confirmed(request):
        return redirect("mijn_gegevens")
    audit(user, "eigen", f"{user.full_name} verwijderde het eigen Maatwerk-account.")
    logout(request)
    remove_account(user)
    messages.success(request, "Je Maatwerk-account en je eigen gegevens zijn verwijderd.")
    return redirect("privacy")
