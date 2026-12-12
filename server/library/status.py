"""Beheer → Status: how the server is doing, at a glance (disk, queue, Shiften, backup, problems, usage, version).
Usage is counted only (never who): from revue-login's sessions' last visit (core.middleware notes it)."""

import shutil
from datetime import UTC, datetime, timedelta

from django.conf import settings
from django.db.models import Q
from django.utils import timezone

from accounts import shiften
from accounts.models import MemberSession
from core import backup, version
from core.models import AuditLog

from .models import Package

#: The newest nightly backup is "late" when older than this (made after 03:00, retried hourly).
BACKUP_LATE = timedelta(hours=26)
PROBLEMS = 20


def disk() -> dict:
    u = shutil.disk_usage(settings.DATA_DIR)
    return {"free": u.free, "total": u.total, "reserve": settings.DISK_RESERVE,
            "low": u.free < 2 * settings.DISK_RESERVE}


def queue() -> dict:
    S = Package.Status
    return {
        "waiting": Package.objects.filter(status=S.WAITING).count(),
        "busy": list(Package.objects.filter(status=S.BUSY)),
        "uploading": Package.objects.filter(status=S.UPLOADING).count(),
        "failed": Package.objects.filter(status=S.FAILED).count(),
        "failed_last": list(Package.objects.filter(status=S.FAILED).order_by("-uploaded_at")[:5]),
    }


def last_backup(now=None) -> dict | None:
    """The newest nightly copy: {name, size, at, age, late}; None when there is none."""
    copies = sorted(backup.folder().glob(f"{backup.PREFIX}[0-9]*.sqlite3"))
    if not copies:
        return None
    newest = copies[-1]
    st = newest.stat()
    at = datetime.fromtimestamp(st.st_mtime, tz=UTC)
    age = (now or timezone.now()) - at
    return {"name": newest.name, "size": st.st_size, "at": at, "age": age, "late": age > BACKUP_LATE,
            "count": len(copies)}


def problems():
    """The Logboek's problem lines: Shiften, the backup, failed packages (newest first)."""
    return AuditLog.objects.filter(
        Q(action__in=["shiften", "backup"]) | Q(action="pakket", text__contains="mislukt")
    ).select_related("actor")[:PROBLEMS]


def usage(now=None) -> dict:
    """How many people used Maatwerk (distinct users with a session seen since): counts only."""
    now = now or timezone.now()
    today = timezone.localtime(now).replace(hour=0, minute=0, second=0, microsecond=0)

    def since(t):
        return (MemberSession.objects.filter(last_seen__gte=t, member__isnull=False)
                .values("member").distinct().count())

    return {"now": since(now - timedelta(minutes=5)), "today": since(today), "week": since(now - timedelta(days=7))}


def gather(user) -> dict:
    return {
        "disk": disk(),
        "queue": queue(),
        "shiften": shiften.check(user.email),
        "backup": last_backup(),
        "problems": problems(),
        "usage": usage(),
        "version": version.web_version(),
        "commit": settings.GIT_COMMIT[:7],
        "started": version.STARTED,
    }
