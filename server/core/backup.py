"""The nightly backup of the database (the worker calls `nightly` in its loop): once a day after 03:00 (TIME_ZONE),
when today's copy is missing, DATA_DIR/backup/nacht-YYYYMMDD.sqlite3 with SQLite's backup API (consistent while
the app writes); the newest KEEP stay. deploy/update.sh's own copies (maatwerk-*.sqlite3) are never touched."""

import logging
import sqlite3
import time
from datetime import date, datetime
from pathlib import Path

from django.conf import settings
from django.db import connections
from django.utils import timezone

from .models import audit

log = logging.getLogger(__name__)

KEEP = 14
HOUR = 3
PREFIX = "nacht-"
#: After a failure, try again this much later (seconds); the Logboek gets one line per day.
RETRY_S = 3600

_last_failure: dict[str, float] = {}  # date → monotonic time of the last failed try


def folder() -> Path:
    return settings.DATA_DIR / "backup"


def path_for(day: date) -> Path:
    return folder() / f"{PREFIX}{day:%Y%m%d}.sqlite3"


def make(target: Path) -> None:
    """A consistent copy of the database at `target` (written next to it, then renamed: never half a file)."""
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp = target.with_name(target.name + ".tmp")
    tmp.unlink(missing_ok=True)
    name = str(connections["default"].settings_dict["NAME"])
    source = sqlite3.connect(name, timeout=60, uri=name.startswith("file:"))  # file:…: the tests' in-memory one
    try:
        dest = sqlite3.connect(tmp)
        try:
            with dest:
                source.backup(dest)
        finally:
            dest.close()
    finally:
        source.close()
    tmp.replace(target)


def prune() -> list[Path]:
    """Keeps the newest KEEP nightly copies (by the date in their name); returns the removed ones."""
    copies = sorted(folder().glob(f"{PREFIX}[0-9]*.sqlite3"))
    old = copies[:-KEEP] if len(copies) > KEEP else []
    for p in old:
        p.unlink(missing_ok=True)
    return old


def nightly(now: datetime | None = None) -> bool:
    """Makes today's copy if it is due (after HOUR, missing). True when one was made. Never raises: a failure is
    logged, goes to the Logboek (once a day) and is tried again after RETRY_S."""
    local = timezone.localtime(now or timezone.now())
    if local.hour < HOUR:
        return False
    day = local.date()
    target = path_for(day)
    if target.exists():
        return False
    key = day.isoformat()
    failed = _last_failure.get(key)
    if failed is not None and time.monotonic() - failed < RETRY_S:
        return False
    try:
        make(target)
        removed = prune()
    except Exception as e:  # noqa: BLE001 (disk full, permissions, a locked database: the worker goes on)
        first = key not in _last_failure
        _last_failure[key] = time.monotonic()
        log.exception("nachtelijke back-up mislukt")
        if first:
            try:
                audit(None, "backup", f"Nachtelijke back-up van de databank mislukt: {e}")
            except Exception:  # noqa: BLE001 (the database itself may be what fails)
                log.exception("kon de mislukte back-up niet in het logboek zetten")
        return False
    _last_failure.pop(key, None)
    log.info("nachtelijke back-up: %s (%d oude weg)", target.name, len(removed))
    return True
