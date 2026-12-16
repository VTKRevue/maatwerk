"""Beheer → Versie: what runs, the newer releases with their text, and a button to update (core.updates).
Beheerders only, as every Beheer page: Maatwerk has no narrower group (Shiften's "IT")."""

from django.contrib import messages
from django.http import JsonResponse
from django.shortcuts import redirect, render
from django.views.decorators.http import require_POST

from library.beheer import beheerder_required

from . import updates, version


@beheerder_required
def versie(request):
    return render(request, "beheer/versie.html",
                  {"s": updates.status(), "started": version.STARTED, "tab": "versie"})


@beheerder_required
def versie_status(request):
    """What the page polls while the server is at it (never asks GitHub): it reloads when the key changes."""
    now = updates.status(fetch=False)
    return JsonResponse({"key": now.key, "waiting": now.waiting})


@beheerder_required
@require_POST
def bijwerken(request):
    try:
        why = updates.ask_update(request.user, request.POST.get("tag", ""))
    except OSError:
        why = "De app kan niet schrijven in /update/request. Zie server/README.md, Bijwerken."
    if why:
        messages.error(request, why)
    return redirect("beheer_versie")


@beheerder_required
@require_POST
def intrekken(request):
    updates.withdraw(request.user)
    return redirect("beheer_versie")
