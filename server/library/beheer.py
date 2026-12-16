"""Beheer (beheerders only): upload a package, see it processed; who has access (werkgroepen, the list, users);
the log; the server's status."""

import fcntl
import json
import os
import re
import shutil
from datetime import date, timedelta
from functools import wraps

from django.conf import settings
from django.http import JsonResponse
from django.utils import timezone

from django.contrib import messages
from django.core.exceptions import PermissionDenied
from django.db import transaction
from django.shortcuts import get_object_or_404, redirect, render
from django.views.decorators.http import require_POST

from revue_login.logins import log_out

from accounts import access, shiften
from accounts.models import Access, User, Werkgroep
from core import updates
from core.models import AuditLog, audit

from . import processing, status
from .models import Package, Show


def beheerder_required(view):
    @wraps(view)
    def wrapped(request, *args, **kwargs):
        if not request.user.is_authenticated or not request.user.beheerder:
            raise PermissionDenied
        return view(request, *args, **kwargs)

    return wrapped


#: How Beheer → Pakketten names a kind of change (processing.WAT).
WAT_TEXT = {"nieuw": "Nieuw", "weg": "Weg", "titel": "Andere titel", "secties": "Secties", "rooster": "Maatrooster",
            "notities": "Notities", "audio": "Audio"}


def describe(changes) -> list[str] | None:
    """A package's changes as Beheer shows them: one line per kind ("Secties: Rosanna, Trage Wals"); [] = nothing
    changed in the songs, None = not known."""
    if changes is None:
        return None
    lines = []
    for wat in processing.WAT:
        titles = [c["titel"] for c in changes if wat in c.get("wat", [])]
        if titles:
            lines.append(f"{WAT_TEXT[wat]}: {', '.join(titles)}")
    return lines


@beheerder_required
def packages(request):
    items = list(Package.objects.select_related("show", "uploaded_by")[:50])
    for p in items:
        p.change_lines = describe(p.changes) if p.status in (Package.Status.READY, Package.Status.OLD) else None
    busy = any(p.status in (Package.Status.WAITING, Package.Status.BUSY) for p in items)
    current = set(Show.objects.exclude(current=None).values_list("current_id", flat=True))
    free = shutil.disk_usage(settings.DATA_DIR).free
    return render(request, "beheer/pakketten.html",
                  {"packages": items, "busy": busy, "current": current, "tab": "pakketten", "free": free,
                   "shows": Show.objects.select_related("current"), "new_release": updates.newer_release()})


@beheerder_required
@require_POST
def set_premiere(request, pk):
    """The show's première (data/index.json's `premiere`); empty clears it."""
    show = get_object_or_404(Show, pk=pk)
    raw = request.POST.get("premiere", "").strip()
    try:
        d = date.fromisoformat(raw) if raw else None
    except ValueError:
        messages.error(request, "Onleesbare datum.")
        return redirect("beheer_packages")
    if d != show.premiere:
        show.premiere = d
        show.save(update_fields=["premiere"])
        audit(request.user, "pakket", f"Première van {show.title}: {f'{d:%d/%m/%Y}' if d else 'geen'}.")
    messages.success(request, f"Première van {show.title}: {f'{d:%-d/%-m/%Y}' if d else 'geen datum'}.")
    return redirect("beheer_packages")


# --- Uploading in chunks (static/js/upload.js) ---------------------------------------------------------------------
#
# start: {name, size, modified} → {id, received, chunk}; an unfinished upload of the same file (name, size and the
# file's modification time) by the same beheerder resumes (its bytes on disk count). chunk?offset=N: the next bytes, appended when N is what the server has (else 409 with
# what it has: a retried chunk that did arrive). done: checks the package and hands it to the worker.

#: An upload that received nothing for this long is removed (run_worker).
ABANDONED = timedelta(days=2)


def _err(message, status=400):
    return JsonResponse({"fout": message}, status=status)


@beheerder_required
@require_POST
def upload_start(request):
    try:
        data = json.loads(request.body)
        name, size = str(data["name"])[:255], int(data["size"])
        modified = str(data.get("modified") or "")[:40]
    except (ValueError, KeyError, TypeError):
        return _err("Onleesbare vraag.")
    if size <= 0:
        return _err("Het bestand is leeg.")
    if size > settings.MAX_PACKAGE_BYTES:
        return _err(f"Het pakket is te groot ({size / 1024**3:.1f} GB).")
    p = (Package.objects.filter(status=Package.Status.UPLOADING, name=name, size=size, uploaded_by=request.user,
                                upload_key=modified).order_by("-uploaded_at").first())
    if p is None or not p.original.is_file():
        free = shutil.disk_usage(settings.DATA_DIR).free
        if free < size + settings.DISK_RESERVE:
            return _err(f"Te weinig vrije schijfruimte op de server ({free / 1024**3:.1f} GB vrij). "
                        "Verwijder oude pakketten hieronder.")
        p = Package.objects.create(name=name, size=size, uploaded_by=request.user, status=Package.Status.UPLOADING,
                                   upload_key=modified)
        p.folder.mkdir(parents=True, exist_ok=True)
        p.original.touch()
    p.received = p.original.stat().st_size
    p.save(update_fields=["received"])
    return JsonResponse({"id": p.pk, "received": p.received, "chunk": settings.UPLOAD_CHUNK})


@beheerder_required
@require_POST
def upload_chunk(request, pk):
    p = Package.objects.filter(pk=pk, status=Package.Status.UPLOADING).first()
    if p is None or not p.original.is_file():
        return _err("Deze upload bestaat niet meer: begin opnieuw.", 404)
    try:
        offset = int(request.GET["offset"])
    except (KeyError, ValueError):
        return _err("Geen positie.")
    data = request.body
    # Locked: a retried chunk can reach the other web worker while the first is still writing.
    with open(p.original, "ab") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        have = os.fstat(f.fileno()).st_size
        if offset != have:
            return JsonResponse({"received": have}, status=409)
        if have + len(data) > p.size:
            return _err("Meer data dan het bestand groot is.")
        f.write(data)
        f.flush()
        received = have + len(data)
    Package.objects.filter(pk=p.pk).update(received=received)
    return JsonResponse({"received": received})


@beheerder_required
@require_POST
def upload_done(request, pk):
    p = Package.objects.filter(pk=pk, status=Package.Status.UPLOADING).first()
    if p is None or not p.original.is_file():
        return _err("Deze upload bestaat niet meer: begin opnieuw.", 404)
    if p.original.stat().st_size != p.size:
        return _err("Het pakket is nog niet volledig ontvangen.")
    try:
        show = processing.inspect(p.original)
    except processing.PackageError as e:
        shutil.rmtree(p.folder, ignore_errors=True)
        p.delete()
        return _err(str(e))
    p.status = Package.Status.WAITING
    p.received = p.size
    p.no_audio = processing.no_audio(show)
    p.save(update_fields=["status", "received", "no_audio"])
    audit(request.user, "pakket", f"Pakket {p.name} geüpload: {show.get('title') or show['id']}, "
                                  f"{len(show['songs'])} nummers ({p.size / 1e6:.0f} MB).")
    messages.success(request, "Pakket ontvangen. De sporen worden nu omgezet; dat duurt enkele minuten.")
    return JsonResponse({"ok": True})


def remove_abandoned(now=None) -> int:
    """Uploads that received nothing for ABANDONED (the worker calls this): by the file's last write, so a slow
    upload resumed after a weekend stays."""
    limit = ((now or timezone.now()) - ABANDONED).timestamp()
    n = 0
    for p in Package.objects.filter(status=Package.Status.UPLOADING):
        try:
            last = p.original.stat().st_mtime
        except OSError:
            last = p.uploaded_at.timestamp()
        if last >= limit:
            continue
        shutil.rmtree(p.folder, ignore_errors=True)
        p.delete()
        n += 1
    return n


@beheerder_required
@require_POST
def delete_package(request, pk):
    package = get_object_or_404(Package, pk=pk)
    if Show.objects.filter(current=package).exists():
        messages.error(request, "Dit is de versie die nu online staat: upload eerst een nieuwere.")
        return redirect("beheer_packages")
    if package.status == Package.Status.BUSY:
        messages.error(request, "Dit pakket wordt nog verwerkt.")
        return redirect("beheer_packages")
    if package.show_id and not package.no_audio and package.status in (Package.Status.READY, Package.Status.OLD):
        current = package.show.current
        newest_full = (package.show.packages.filter(status__in=[Package.Status.READY, Package.Status.OLD],
                                                     no_audio=False).order_by("-finished_at").first())
        if current is not None and current.no_audio and newest_full == package:
            messages.error(request, "Dit is het nieuwste pakket met audio van een show die nu een pakket zonder "
                                    "audio online heeft: bewaar het (bandleden met de desktop-app hebben het nodig).")
            return redirect("beheer_packages")
    after = processing.package_after(package)
    # Only while it is not being processed, checked in the same transaction as the delete (IMMEDIATE: the worker's
    # claim, processing.next_waiting, waits for it or went first).
    with transaction.atomic():
        gone, _ = Package.objects.filter(pk=package.pk).exclude(status=Package.Status.BUSY).delete()
    if not gone:
        messages.error(request, "Dit pakket wordt nog verwerkt.")
        return redirect("beheer_packages")
    shutil.rmtree(package.folder, ignore_errors=True)
    audit(request.user, "pakket", f"Pakket {package.name} verwijderd.")
    processing.recompare(after)  # its changes were against the deleted one
    return redirect("beheer_packages")


def _until(request) -> tuple[date | None, str | None]:
    """The form's optional "tot en met" date, or an error."""
    raw = request.POST.get("until", "").strip()
    if not raw:
        return None, None
    try:
        d = date.fromisoformat(raw)
    except ValueError:
        return None, "Onleesbare datum."
    if d < timezone.localdate():
        return None, "Die datum is al voorbij."
    return d, None


def _until_text(d: date | None) -> str:
    return f" tot en met {d:%d/%m/%Y}" if d else ""


@beheerder_required
def access_list(request):
    if request.method == "POST":
        email = request.POST.get("email", "").strip().lower()
        note = request.POST.get("note", "").strip()[:120]
        until, error = _until(request)
        if "@" not in email:
            messages.error(request, "Geef een e-mailadres.")
        elif error:
            messages.error(request, error)
        else:
            Access.objects.update_or_create(email=email, defaults={"note": note, "added_by": request.user,
                                                                   "until": until})
            access.forget(email)
            audit(request.user, "toegang", f"{email} heeft toegang{_until_text(until)}{f' ({note})' if note else ''}.")
            messages.success(request, f"{email} heeft nu toegang{_until_text(until)}.")
        return redirect("beheer_access")
    groups = list(Werkgroep.objects.select_related("added_by"))
    listed = list(Access.objects.select_related("added_by"))
    users = list(User.objects.order_by("-last_login", "first_name"))
    by_slug = {w.slug: w for w in groups}
    by_email = {a.email: a for a in listed}
    for u in users:
        u.via_text = access.via_text(u, by_slug, by_email)
    found = shiften.werkgroepen()
    choices = [w for w in found if w["slug"] not in by_slug] if isinstance(found, list) else None
    return render(request, "beheer/toegang.html", {
        "werkgroepen": groups,
        "werkgroepen_text": access.werkgroepen_text(),
        "choices": choices,
        "shiften_unreachable": found is shiften.UNREACHABLE,
        "access": listed,
        "users": users,
        "today": timezone.localdate(),
        "tab": "toegang",
    })


SLUG = re.compile(r"^[a-z0-9][a-z0-9_-]{0,49}$")


@beheerder_required
@require_POST
def add_werkgroep(request):
    slug = request.POST.get("slug", "").strip().lower()
    until, error = _until(request)
    if not SLUG.match(slug):
        messages.error(request, "Geef de korte naam van de werkgroep zoals in Shiften (bv. muziek).")
        return redirect("beheer_access")
    if error:
        messages.error(request, error)
        return redirect("beheer_access")
    found = shiften.werkgroepen()
    name = next((w["naam"] for w in found if w["slug"] == slug), None) if isinstance(found, list) else None
    w, made = Werkgroep.objects.get_or_create(
        slug=slug, defaults={"name": name or slug.replace("-", " ").capitalize(), "added_by": request.user,
                             "until": until})
    if not made:
        w.until = until
        if name:
            w.name = name
        w.save(update_fields=["until", "name"])
    access.forget()
    audit(request.user, "toegang", f"Werkgroep {w.name} ({slug}) heeft toegang{_until_text(until)}.")
    messages.success(request, f"Wie in Shiften in {w.name} zit, mag nu binnen{_until_text(until)}.")
    return redirect("beheer_access")


@beheerder_required
@require_POST
def remove_werkgroep(request, pk):
    w = get_object_or_404(Werkgroep, pk=pk)
    w.delete()
    n = access.werkgroep_removed(w.slug)
    audit(request.user, "toegang", f"Werkgroep {w.name} ({w.slug}) heeft geen toegang meer.")
    messages.success(request, f"{w.name} weggehaald." + (
        f" Wie via die werkgroep binnen kwam ({n} {'persoon' if n == 1 else 'personen'}), wordt bij het volgende "
        "bezoek opnieuw nagekeken." if n else ""))
    return redirect("beheer_access")


@beheerder_required
@require_POST
def remove_access(request, pk):
    a = get_object_or_404(Access, pk=pk)
    a.delete()
    access.forget(a.email)
    audit(request.user, "toegang", f"{a.email} niet meer op de toegangslijst.")
    user = User.objects.filter(email=a.email).first()
    if user is not None and not access.decide(a.email).allowed:
        log_out(request.user, user)
    return redirect("beheer_access")


@beheerder_required
@require_POST
def edit_user(request, pk):
    user = get_object_or_404(User, pk=pk)
    what = request.POST.get("what")
    with transaction.atomic():
        if what == "actief":
            if user == request.user:
                messages.error(request, "Je kan jezelf niet uitzetten.")
                return redirect("beheer_access")
            user.is_active = not user.is_active
            user.save(update_fields=["is_active"])
            if not user.is_active:
                log_out(request.user, user)
            audit(request.user, "toegang", f"{user.full_name} {'weer actief' if user.is_active else 'uitgezet'}.")
        elif what == "beheerder":
            if user == request.user:
                messages.error(request, "Je kan jezelf geen beheerder af maken.")
                return redirect("beheer_access")
            user.beheerder = not user.beheerder
            user.save(update_fields=["beheerder"])
            audit(request.user, "toegang",
                  f"{user.full_name} {'is beheerder' if user.beheerder else 'is geen beheerder meer'}.")
    access.forget(user.email)
    return redirect("beheer_access")


@beheerder_required
def log(request):
    return render(request, "beheer/logboek.html",
                  {"entries": AuditLog.objects.select_related("actor")[:300], "tab": "logboek"})


@beheerder_required
def status_page(request):
    return render(request, "beheer/status.html", {**status.gather(request.user), "tab": "status"})
