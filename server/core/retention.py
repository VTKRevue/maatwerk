"""The daily clean-up (the worker calls `daily` in its loop, before the nightly backup): statistics sessions older
than 90 days into their month's totals, the per-period user codes of finished periods into counts, expired logins
(a device not seen for a year) and used or expired login links, and after a year the Logboek's lines, the crash
meldingen and the report files (DATA_DIR/reports/*.jsonl, by month). Meldingen of kind probleem and idee stay until
a beheerder deletes them."""

import logging
import time
from datetime import date, datetime, timedelta

from django.utils import timezone

log = logging.getLogger(__name__)

#: Logboek lines, crash meldingen and report files go after this long.
YEAR = timedelta(days=365)
HOUR = 3

RETRY_S = 3600

_done: date | None = None
_failed_at: float | None = None


def run(now: datetime | None = None) -> dict:
    """One clean-up; returns what it removed (counts)."""
    from django.contrib.sessions.models import Session as DjangoSession
    from django.db.models import Q

    from accounts.models import LoginLink, MemberSession
    from meldingen import api as meldingen_api
    from meldingen.models import Melding
    from stats import data as stats_data

    from . import reports
    from .models import AuditLog

    now = now or timezone.now()
    limit = now - YEAR
    out = {"sessies": stats_data.fold_old_sessions(now), "perioden": stats_data.count_finished_periods(now)}
    out["logboek"], _ = AuditLog.objects.filter(at__lt=limit).delete()
    # A session's expiry moves with every visit (SESSION_COOKIE_AGE); Django's own table is unused (SESSION_ENGINE)
    # but cleaned all the same.
    out["toestellen"], _ = MemberSession.objects.filter(expire_date__lt=now).delete()
    DjangoSession.objects.filter(expire_date__lt=now).delete()
    out["inloglinks"], _ = LoginLink.objects.filter(Q(used_at__isnull=False) | Q(expires_at__lt=now)).delete()
    crashes = list(Melding.objects.filter(kind=Melding.Kind.CRASH, created__lt=limit))
    for m in crashes:
        meldingen_api.delete(m)
    out["crashes"] = len(crashes)
    out["rapporten"] = len(reports.remove_older(timezone.localdate(limit)))
    return out


def daily(now: datetime | None = None) -> bool:
    """Runs the clean-up once a day after HOUR (TIME_ZONE). True when it ran. Never raises: a failure is logged and
    tried again after RETRY_S."""
    global _done, _failed_at
    local = timezone.localtime(now or timezone.now())
    if local.hour < HOUR or _done == local.date():
        return False
    if _failed_at is not None and time.monotonic() - _failed_at < RETRY_S:
        return False
    try:
        out = run(now)
    except Exception:  # noqa: BLE001 (the worker goes on)
        _failed_at = time.monotonic()
        log.exception("dagelijkse opkuis mislukt")
        return False
    _done, _failed_at = local.date(), None
    log.info("dagelijkse opkuis: %s", out)
    return True
