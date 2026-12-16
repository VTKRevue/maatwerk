"""The nightly backup of the database in the worker (core.backup)."""

import sqlite3
from datetime import datetime
from zoneinfo import ZoneInfo

import pytest
from django.conf import settings
from django.core.management import call_command

from core import backup, retention
from core.models import AuditLog

BRUSSELS = ZoneInfo("Europe/Brussels")


def at(day, hour, minute=0):
    return datetime(2026, 12, day, hour, minute, tzinfo=BRUSSELS)


@pytest.fixture(autouse=True)
def _no_failures():
    backup._last_failure.clear()
    yield
    backup._last_failure.clear()


@pytest.mark.django_db(transaction=True)
def test_once_a_day_after_three_a_consistent_copy(make_user):
    make_user("lotte@vtk.be")
    assert not backup.nightly(at(12, 2, 59))
    assert not (settings.DATA_DIR / "backup").exists()
    assert backup.nightly(at(12, 3, 1))
    copy = settings.DATA_DIR / "backup" / "nacht-20261212.sqlite3"
    db = sqlite3.connect(copy)
    try:
        assert db.execute("select email from accounts_user").fetchall() == [("lotte@vtk.be",)]
    finally:
        db.close()
    assert not backup.nightly(at(12, 23, 0))  # today's is there
    assert not backup.nightly(at(13, 1, 0))  # tomorrow, before three
    assert backup.nightly(at(13, 3, 0))
    assert sorted(p.name for p in copy.parent.iterdir()) == ["nacht-20261212.sqlite3", "nacht-20261213.sqlite3"]


@pytest.mark.django_db(transaction=True)
def test_the_newest_fourteen_stay_and_update_sh_copies_are_left_alone():
    folder = settings.DATA_DIR / "backup"
    folder.mkdir()
    for day in range(1, 21):
        (folder / f"nacht-202611{day:02}.sqlite3").write_bytes(b"oud")
    update = [folder / "maatwerk-20261101-120000-voor-v0.5.0.sqlite3",
              folder / "maatwerk-20261201-120000-voor-v0.6.0.sqlite3"]
    for p in update:
        p.write_bytes(b"update")
    assert backup.nightly(at(12, 4))
    nightly = sorted(p.name for p in folder.glob("nacht-*"))
    assert len(nightly) == 14 and nightly[-1] == "nacht-20261212.sqlite3" and nightly[0] == "nacht-20261108.sqlite3"
    assert all(p.exists() for p in update)


def test_update_sh_prunes_only_its_own_copies():
    script = (settings.BASE_DIR / "deploy" / "update.sh").read_text()
    # (DB_COPY's pattern; tests/test_update_sh.py runs it)
    assert r're.fullmatch(r"maatwerk-[0-9]{8}-[0-9]{6}-.*\.sqlite3"' in script and "nacht-" not in script
    assert not backup.PREFIX.startswith("maatwerk")


@pytest.mark.django_db(transaction=True)
def test_a_failure_goes_to_the_logboek_once_and_does_not_stop_the_worker(monkeypatch):
    def broken(target):
        raise OSError("schijf vol")

    real_make = backup.make
    monkeypatch.setattr(backup, "make", broken)
    assert not backup.nightly(at(12, 3, 30))
    assert not backup.nightly(at(12, 3, 31))  # tried again only after RETRY_S
    [line] = AuditLog.objects.filter(action="backup")
    assert "schijf vol" in line.text and line.actor is None
    monkeypatch.setattr(backup, "RETRY_S", 0)
    assert not backup.nightly(at(12, 4, 30))
    assert AuditLog.objects.filter(action="backup").count() == 1  # one line a day
    monkeypatch.setattr(backup, "make", real_make)
    assert backup.nightly(at(12, 5))
    assert not list((settings.DATA_DIR / "backup").glob("*.tmp"))


def test_the_worker_makes_it(db, monkeypatch, settings):
    settings.WORKER_DAILY_JOBS = True  # off for the other tests (config.test_settings)
    calls = []
    monkeypatch.setattr(backup, "nightly", lambda: calls.append(1))
    monkeypatch.setattr(retention, "daily", lambda: None)
    call_command("run_worker", "--once")
    assert calls == [1]
