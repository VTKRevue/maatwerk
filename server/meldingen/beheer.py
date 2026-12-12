"""Beheer → Meldingen: the list (open first; filter by kind; identical crashes grouped), one melding (text, who,
the environment, its JSON, the screenshot), opgelost / heropenen, a note, delete."""

import json
from collections import OrderedDict

from django.contrib import messages
from django.db.models import Case, IntegerField, Value, When
from django.http import Http404, HttpResponse
from django.shortcuts import get_object_or_404, redirect, render
from django.utils import timezone
from django.views.decorators.http import require_POST

from core.models import audit
from library.beheer import beheerder_required

from . import api
from .models import Melding

LIST_MAX = 500
KINDS = [("", "Alle"), ("probleem", "Problemen"), ("idee", "Ideeën"), ("crash", "Crashes")]


def _rows(qs):
    """One row per melding, but one per group of identical crashes (and status): the newest, with a count."""
    rows = OrderedDict()
    for m in qs:
        key = ("crash", m.group, m.status) if m.kind == Melding.Kind.CRASH and m.group else ("m", m.pk)
        row = rows.get(key)
        if row is None:
            rows[key] = {"m": m, "count": 1, "people": {m.user_id}, "first": m.created}
        else:
            row["count"] += 1
            row["people"].add(m.user_id)
            row["first"] = m.created
    for row in rows.values():
        row["people"] = len(row["people"])
    return list(rows.values())


@beheerder_required
def meldingen_list(request):
    kind = request.GET.get("soort", "")
    qs = Melding.objects.select_related("user").annotate(
        closed=Case(When(status=Melding.Status.OPGELOST, then=Value(1)), default=Value(0),
                    output_field=IntegerField())).order_by("closed", "-created")
    if kind in Melding.Kind.values:
        qs = qs.filter(kind=kind)
    else:
        kind = ""
    seen = api.seen_at(request.user)
    rows = _rows(qs[:LIST_MAX])
    for row in rows:
        row["new"] = row["m"].status == Melding.Status.OPEN and (seen is None or row["m"].created > seen)
    api.mark_seen(request.user)  # opening the list: they are seen
    counts = {k: Melding.objects.filter(kind=k, status=Melding.Status.OPEN).count() for k in Melding.Kind.values}
    return render(request, "beheer/meldingen.html", {
        "rows": rows, "kind": kind, "kinds": [(k, label, counts.get(k)) for k, label in KINDS],
        "tab": "meldingen"})


def summary_of(environment) -> list[tuple[str, str]]:
    """The environment's top-level fields, readable at a glance (the whole JSON is the download)."""
    out = []
    if not isinstance(environment, dict):
        return out

    def short(v, n=160):
        s = v if isinstance(v, str) else json.dumps(v, ensure_ascii=False)
        return s if len(s) <= n else s[: n - 1] + "…"

    for k, v in environment.items():
        if isinstance(v, list):
            text = f"{len(v)} regel{'s' if len(v) != 1 else ''}" if all(isinstance(x, str) for x in v) else \
                f"{len(v)} item{'s' if len(v) != 1 else ''}"
            if v and len(v) <= 6 and all(isinstance(x, (int, float)) for x in v):
                text = ", ".join(str(x) for x in v)
        elif isinstance(v, dict):
            if len(v) <= 8 and all(not isinstance(x, (dict, list)) for x in v.values()):
                text = ", ".join(f"{a}: {short(b, 40)}" for a, b in v.items())
            else:
                text = f"{len(v)} velden (zie JSON)"
        elif v is None:
            text = "–"
        else:
            text = short(v)
        out.append((str(k), text))
    return out


@beheerder_required
def melding_detail(request, pk):
    m = get_object_or_404(Melding.objects.select_related("user", "resolved_by"), pk=pk)
    same = None
    if m.kind == Melding.Kind.CRASH and m.group:
        group = Melding.objects.filter(kind=Melding.Kind.CRASH, group=m.group)
        same = {"count": group.count(), "open": group.filter(status=Melding.Status.OPEN).count(),
                "people": group.values("user").distinct().count(),
                "first": group.order_by("created").values_list("created", flat=True).first(),
                "last": group.order_by("-created").values_list("created", flat=True).first(),
                "others": list(group.exclude(pk=m.pk).select_related("user")[:20])}
    return render(request, "beheer/melding.html", {
        "m": m, "same": same, "summary": summary_of(m.environment), "tab": "meldingen",
        "has_shot": bool(m.screenshot_path and m.screenshot_path.is_file())})


def _scope(m: Melding):
    """What a status change applies to: a crash's whole group with the same status, else the melding itself."""
    if m.kind == Melding.Kind.CRASH and m.group:
        return Melding.objects.filter(kind=Melding.Kind.CRASH, group=m.group, status=m.status)
    return Melding.objects.filter(pk=m.pk)


@beheerder_required
@require_POST
def melding_status(request, pk):
    m = get_object_or_404(Melding, pk=pk)
    if m.status == Melding.Status.OPEN:
        n = _scope(m).update(status=Melding.Status.OPGELOST, resolved_by=request.user, resolved_at=timezone.now())
        messages.success(request, "Opgelost." if n == 1 else f"Opgelost ({n} dezelfde crashes).")
    else:
        n = _scope(m).update(status=Melding.Status.OPEN, resolved_by=None, resolved_at=None)
        messages.success(request, "Weer open." if n == 1 else f"Weer open ({n} dezelfde crashes).")
    return redirect("beheer_melding", pk=m.pk)


@beheerder_required
@require_POST
def melding_note(request, pk):
    m = get_object_or_404(Melding, pk=pk)
    m.note = request.POST.get("note", "").strip()[:5000]
    m.save(update_fields=["note"])
    messages.success(request, "Notitie bewaard.")
    return redirect("beheer_melding", pk=m.pk)


@beheerder_required
@require_POST
def melding_delete(request, pk):
    m = get_object_or_404(Melding, pk=pk)
    if request.POST.get("bevestig") != "ja":
        messages.error(request, "Vink eerst aan dat je het zeker weet.")
        return redirect("beheer_melding", pk=m.pk)
    audit(request.user, "melding", f"Melding #{m.pk} ({m.kind}) verwijderd.")
    api.delete(m)
    messages.success(request, f"Melding #{pk} verwijderd.")
    return redirect("beheer_meldingen")


@beheerder_required
def melding_screenshot(request, pk):
    m = get_object_or_404(Melding, pk=pk)
    path = m.screenshot_path
    if path is None or not path.is_file():
        raise Http404
    r = HttpResponse(path.read_bytes(), content_type="image/png")
    r["Cache-Control"] = "no-store"
    r["Content-Security-Policy"] = "sandbox"
    return r


@beheerder_required
def melding_json(request, pk):
    m = get_object_or_404(Melding.objects.select_related("user"), pk=pk)
    data = api.as_json(m, note=True)
    data["van"] = {"naam": m.from_name, "email": m.user.email} if m.user_id else None
    r = HttpResponse(json.dumps(data, ensure_ascii=False, indent=1), content_type="application/json; charset=utf-8")
    r["Content-Disposition"] = f'attachment; filename="melding-{m.pk}.json"'
    r["Cache-Control"] = "no-store"
    return r
