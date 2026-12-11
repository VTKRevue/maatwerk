"""Beheer (beheerders only): upload a package, see it processed; who has access; the log."""

import json
import shutil
from datetime import timedelta
from functools import wraps

from django.conf import settings
from django.http import JsonResponse
from django.utils import timezone

from django.contrib import messages
from django.core.exceptions import PermissionDenied
from django.db import transaction
from django.shortcuts import get_object_or_404, redirect, render
from django.views.decorators.http import require_POST

from accounts import access
from accounts.models import Access, User
from core.models import AuditLog, audit

from . import processing
from .models import Package, Show


def beheerder_required(view):
    @wraps(view)
    def wrapped(request, *args, **kwargs):
        if not request.user.is_authenticated or not request.user.beheerder:
            raise PermissionDenied
        return view(request, *args, **kwargs)

    return wrapped


@beheerder_required
def packages(request):
    if request.method == "POST":
        return _upload(request)
    items = Package.objects.select_related("show", "uploaded_by")[:50]
    busy = any(p.status in (Package.Status.WAITING, Package.Status.BUSY) for p in items)
    current = set(Show.objects.exclude(current=None).values_list("current_id", flat=True))
    return render(request, "beheer/pakketten.html",
                  {"packages": items, "busy": busy, "current": current, "tab": "pakketten"})


def _upload(request):
    """The form's own upload (one request; without JavaScript). The page uploads in chunks instead (below)."""
    f = request.FILES.get("pakket")
    if f is None:
        messages.error(request, "Kies een pakket (.maatwerkpakket).")
        return redirect("beheer_packages")
    if f.size > settings.MAX_PACKAGE_BYTES:
        messages.error(request, f"Het pakket is te groot ({f.size / 1024**3:.1f} GB).")
        return redirect("beheer_packages")
    package = Package.objects.create(name=f.name[:255], size=f.size, uploaded_by=request.user,
                                     status=Package.Status.FAILED, progress="Ontvangen")
    package.folder.mkdir(parents=True, exist_ok=True)
    tmp = getattr(f, "temporary_file_path", None)
    if tmp:
        shutil.move(tmp(), package.original)
    else:
        with open(package.original, "wb") as out:
            for chunk in f.chunks():
                out.write(chunk)
    try:
        show = processing.inspect(package.original)
    except processing.PackageError as e:
        shutil.rmtree(package.folder, ignore_errors=True)
        package.delete()
        messages.error(request, str(e))
        return redirect("beheer_packages")
    package.status = Package.Status.WAITING
    package.progress = ""
    package.save(update_fields=["status", "progress"])
    audit(request.user, "pakket", f"Pakket {package.name} geüpload: {show.get('title') or show['id']}, "
                                  f"{len(show['songs'])} nummers ({package.size / 1e6:.0f} MB).")
    messages.success(request, "Pakket ontvangen. De sporen worden nu omgezet; dat duurt enkele minuten.")
    return redirect("beheer_packages")


# --- Uploading in chunks (static/js/upload.js) ---------------------------------------------------------------------
#
# start: {name, size} → {id, received, chunk}; an unfinished upload of the same file by the same beheerder resumes
# (its bytes on disk count). chunk?offset=N: the next bytes, appended when N is what the server has (else 409 with
# what it has: a retried chunk that did arrive). done: checks the package and hands it to the worker.

#: An upload left unfinished this long is removed (run_worker).
ABANDONED = timedelta(days=2)


def _err(message, status=400):
    return JsonResponse({"error": message}, status=status)


@beheerder_required
@require_POST
def upload_start(request):
    try:
        data = json.loads(request.body)
        name, size = str(data["name"])[:255], int(data["size"])
    except (ValueError, KeyError, TypeError):
        return _err("Onleesbare vraag.")
    if size <= 0:
        return _err("Het bestand is leeg.")
    if size > settings.MAX_PACKAGE_BYTES:
        return _err(f"Het pakket is te groot ({size / 1024**3:.1f} GB).")
    p = (Package.objects.filter(status=Package.Status.UPLOADING, name=name, size=size, uploaded_by=request.user)
         .order_by("-uploaded_at").first())
    if p is None or not p.original.is_file():
        p = Package.objects.create(name=name, size=size, uploaded_by=request.user, status=Package.Status.UPLOADING)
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
    have = p.original.stat().st_size
    if offset != have:
        return JsonResponse({"received": have}, status=409)
    data = request.body
    if have + len(data) > p.size:
        return _err("Meer data dan het bestand groot is.")
    with open(p.original, "ab") as f:
        f.write(data)
    p.received = have + len(data)
    p.save(update_fields=["received"])
    return JsonResponse({"received": p.received})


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
    p.save(update_fields=["status", "received"])
    audit(request.user, "pakket", f"Pakket {p.name} geüpload: {show.get('title') or show['id']}, "
                                  f"{len(show['songs'])} nummers ({p.size / 1e6:.0f} MB).")
    messages.success(request, "Pakket ontvangen. De sporen worden nu omgezet; dat duurt enkele minuten.")
    return JsonResponse({"ok": True})


def remove_abandoned(now=None) -> int:
    """Uploads left unfinished for ABANDONED (the worker calls this)."""
    old = Package.objects.filter(status=Package.Status.UPLOADING,
                                 uploaded_at__lt=(now or timezone.now()) - ABANDONED)
    n = 0
    for p in old:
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
    shutil.rmtree(package.folder, ignore_errors=True)
    audit(request.user, "pakket", f"Pakket {package.name} verwijderd.")
    package.delete()
    return redirect("beheer_packages")


@beheerder_required
def access_list(request):
    if request.method == "POST":
        email = request.POST.get("email", "").strip().lower()
        note = request.POST.get("note", "").strip()[:120]
        if "@" not in email:
            messages.error(request, "Geef een e-mailadres.")
        else:
            Access.objects.update_or_create(email=email, defaults={"note": note, "added_by": request.user})
            access.forget(email)
            audit(request.user, "toegang", f"{email} heeft toegang{f' ({note})' if note else ''}.")
            messages.success(request, f"{email} heeft nu toegang.")
        return redirect("beheer_access")
    return render(request, "beheer/toegang.html", {
        "access": Access.objects.select_related("added_by"),
        "users": User.objects.order_by("-last_login", "first_name"),
        "tab": "toegang",
    })


@beheerder_required
@require_POST
def remove_access(request, pk):
    a = get_object_or_404(Access, pk=pk)
    a.delete()
    access.forget(a.email)
    audit(request.user, "toegang", f"{a.email} niet meer op de toegangslijst.")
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
