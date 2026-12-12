"""The daily clean-up in the worker (core.retention): statistics after 90 days, Logboek lines, crash meldingen and
report files after a year; problems and ideas stay."""

from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

import pytest
from django.conf import settings
from django.core.management import call_command
from django.utils import timezone

from core import backup, reports, retention
from core.models import AuditLog, audit
from meldingen.models import Melding
from stats.models import MonthTotal, Session, UserCount, UserMark

BRUSSELS = ZoneInfo("Europe/Brussels")


@pytest.fixture(autouse=True)
def _fresh_retention():
    retention._done = retention._failed_at = None
    yield
    retention._done = retention._failed_at = None


def test_a_year_old_logboek_crashes_and_reports_go(make_user, db):
    now = timezone.now()
    lotte = make_user()
    audit(lotte, "ingelogd", "oud")
    audit(lotte, "ingelogd", "nieuw")
    AuditLog.objects.filter(text="oud").update(at=now - timedelta(days=366))
    for kind in ("crash", "probleem", "idee"):
        Melding.objects.create(kind=kind, user=lotte, text=f"oud {kind}")
        Melding.objects.create(kind=kind, user=lotte, text=f"nieuw {kind}")
    Melding.objects.filter(text__startswith="oud").update(created=now - timedelta(days=400))
    folder = reports.folder()
    folder.mkdir()
    local = timezone.localdate(now)
    year_ago = timezone.localdate(now - retention.YEAR)
    old_month = (year_ago.replace(day=1) - timedelta(days=1)).strftime("%Y-%m")  # the month before a year ago
    young_month = year_ago.strftime("%Y-%m")  # partly within the year: stays
    for name in (f"report-{old_month}.jsonl", f"log-{old_month}.jsonl", f"report-{young_month}.jsonl",
                 f"report-{local:%Y-%m}.jsonl", "notities.txt"):
        (folder / name).write_text("{}\n")

    out = retention.run(now)
    assert out["logboek"] == 1 and out["crashes"] == 1 and out["rapporten"] == 2
    assert list(AuditLog.objects.values_list("text", flat=True)) == ["nieuw"]
    assert sorted(Melding.objects.values_list("text", flat=True)) == [
        "nieuw crash", "nieuw idee", "nieuw probleem", "oud idee", "oud probleem"]
    assert sorted(p.name for p in folder.iterdir()) == sorted(
        [f"report-{young_month}.jsonl", f"report-{local:%Y-%m}.jsonl", "notities.txt"])


def test_expired_logins_and_spent_login_links_go(make_user, db):
    from django.contrib.sessions.models import Session as DjangoSession

    from accounts.models import LoginLink, MemberSession

    now = timezone.now()
    lotte = make_user()
    for key, expires in (("oud", now - timedelta(days=1)), ("nieuw", now + timedelta(days=300))):
        MemberSession.objects.create(session_key=key, session_data="", expire_date=expires, member=lotte)
        DjangoSession.objects.create(session_key=key, session_data="", expire_date=expires)
    for token, expires, used in (("open", now + timedelta(days=3), None), ("gebruikt", now + timedelta(days=3), now),
                                 ("verlopen", now - timedelta(days=1), None)):
        LoginLink.objects.create(member=lotte, token_hash=LoginLink.hash(token), expires_at=expires, used_at=used)
    out = retention.run(now)
    assert out["toestellen"] == 1 and out["inloglinks"] == 2
    assert list(MemberSession.objects.values_list("session_key", flat=True)) == ["nieuw"]
    assert list(DjangoSession.objects.values_list("session_key", flat=True)) == ["nieuw"]
    assert list(LoginLink.objects.values_list("token_hash", flat=True)) == [LoginLink.hash("open")]


def test_statistics_are_folded_and_counted(db):
    now = timezone.now()
    Session.objects.create(session="oud-oud-oud", started=now - timedelta(days=91), updated=now)
    Session.objects.create(session="nieuw-nieuw", started=now - timedelta(days=89), updated=now)
    UserMark.objects.create(period="d2020-01-01", code="abc")
    out = retention.run(now)
    assert out["sessies"] == 1 and out["perioden"] == 1
    assert list(Session.objects.values_list("session", flat=True)) == ["nieuw-nieuw"]
    assert MonthTotal.objects.get().data["sessies"] == 1
    assert UserCount.objects.get(period="d2020-01-01").count == 1


def test_once_a_day_after_three(db, monkeypatch):
    runs = []
    monkeypatch.setattr(retention, "run", lambda now=None: runs.append(now) or {})
    day = datetime(2026, 12, 12, 2, 30, tzinfo=BRUSSELS)
    assert not retention.daily(day)
    assert retention.daily(day + timedelta(hours=1))
    assert not retention.daily(day + timedelta(hours=5))
    assert retention.daily(day + timedelta(days=1, hours=1))
    assert len(runs) == 2


def test_a_failure_is_tried_again_later(db, monkeypatch):
    def broken(now=None):
        raise OSError("schijf vol")

    monkeypatch.setattr(retention, "run", broken)
    day = datetime(2026, 12, 12, 4, 0, tzinfo=BRUSSELS)
    assert not retention.daily(day)
    monkeypatch.setattr(retention, "run", lambda now=None: {})
    assert not retention.daily(day)  # within the hour
    monkeypatch.setattr(retention, "_failed_at", retention._failed_at - retention.RETRY_S)
    assert retention.daily(day)


def test_the_worker_cleans_up_before_the_backup(db, monkeypatch, settings):
    settings.WORKER_DAILY_JOBS = True  # off for the other tests (config.test_settings)
    calls = []
    monkeypatch.setattr(retention, "daily", lambda: calls.append("opkuis"))
    monkeypatch.setattr(backup, "nightly", lambda: calls.append("backup"))
    call_command("run_worker", "--once")
    assert calls == ["opkuis", "backup"]


def test_report_lines_lose_an_address(db):
    reports.append("report", '{"at": "x", "user": "lotte@vtk.be", "report": {"kind": "crash"}}', "2026-12")
    reports.append("report", '{"at": "y", "user": "jan@vtk.be", "report": {}}', "2026-12")
    reports.append("report", "geen json", "2026-12")
    assert reports.anonymise("lotte@vtk.be") == 1
    text = (settings.DATA_DIR / "reports" / "report-2026-12.jsonl").read_text()
    assert "lotte@vtk.be" not in text and "jan@vtk.be" in text and "geen json" in text and '"crash"' in text
