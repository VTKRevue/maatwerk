"""Beheer → Status, the Shiften live check and the visits it counts (web-b.md)."""

import json
import os
import time
from datetime import timedelta
from unittest import mock

import requests
from django.test import Client
from django.utils import timezone

from accounts import shiften
from accounts.models import MemberSession
from core import backup, middleware
from core.models import audit
from library import status
from library.models import Package


def answer(status_code, body):
    r = mock.Mock(status_code=status_code)
    r.json.side_effect = (lambda: body) if body is not None else ValueError
    return r


def test_only_beheerders_see_the_status(client, make_user):
    client.force_login(make_user())
    assert client.get("/beheer/status/").status_code == 403


def test_the_status_page(beheer_client, settings, make_user, tmp_path):
    web = tmp_path / "web"
    web.mkdir()
    (web / "version.json").write_text(json.dumps({"version": "0.6.0"}))
    settings.WEB_DIR = web
    Package.objects.create(name="a.maatwerkpakket", status=Package.Status.WAITING)
    Package.objects.create(name="b.maatwerkpakket", status=Package.Status.BUSY, progress="3 van 12 nummers")
    Package.objects.create(name="kapot.maatwerkpakket", status=Package.Status.FAILED, error="Geen pakket.json")
    audit(None, "shiften", "Shiften kon niet zeggen wie in de werkgroep zit: niet bereikbaar (Timeout)")
    audit(None, "backup", "Nachtelijke back-up van de databank mislukt: schijf vol")
    audit(None, "pakket", "Pakket kapot.maatwerkpakket mislukt: Geen pakket.json")
    audit(None, "pakket", "Pakket goed.maatwerkpakket geüpload")
    audit(None, "toegang", "lotte@vtk.be heeft toegang.")
    copy = backup.path_for(timezone.localdate())
    copy.parent.mkdir(parents=True)
    copy.write_bytes(b"x" * 2048)
    with mock.patch.object(shiften, "check", return_value={"ok": True, "ms": 42, "text": "antwoordt (7 werkgroepen)"}):
        page = beheer_client.get("/beheer/status/").content.decode()
    assert "vrij" in page and "reserve" in page
    assert "bezig: b.maatwerkpakket" in page and "3 van 12 nummers" in page and "1 wacht" in page
    assert "1 mislukt" in page and "Geen pakket.json" in page
    assert "antwoordt (7 werkgroepen)" in page and "42 ms" in page
    assert copy.name in page and "status-ok" in page
    assert "schijf vol" in page and "niet bereikbaar (Timeout)" in page
    assert "goed.maatwerkpakket" not in page and "lotte@vtk.be heeft toegang" not in page
    assert "0.6.0" in page and "draait sinds" in page
    assert 'class="on">Status<' in page


def test_a_late_or_missing_backup_shows(db, settings):
    assert status.last_backup() is None
    old = backup.path_for(timezone.localdate() - timedelta(days=2))
    old.parent.mkdir(parents=True)
    old.write_bytes(b"x")
    t = time.time() - 2 * 86400
    os.utime(old, (t, t))
    b = status.last_backup()
    assert b["name"] == old.name and b["late"] and b["count"] == 1


def test_usage_counts_people_not_sessions(db, make_user):
    now = timezone.now()
    lotte, arne, ward = make_user("lotte@vtk.be"), make_user("arne@vtk.be"), make_user("ward@vtk.be")
    for i, (user, ago) in enumerate([(lotte, timedelta(minutes=1)), (lotte, timedelta(minutes=2)),
                                     (arne, timedelta(hours=1)), (ward, timedelta(days=3)),
                                     (ward, timedelta(days=30))]):
        MemberSession.objects.create(session_key=f"k{i}", session_data="", expire_date=now + timedelta(days=1),
                                     member=user, last_seen=now - ago)
    MemberSession.objects.create(session_key="anon", session_data="", expire_date=now + timedelta(days=1),
                                 last_seen=now)
    u = status.usage(now)
    assert u["now"] == 1 and u["week"] == 3
    midnight = timezone.localtime(now).replace(hour=0, minute=0, second=0, microsecond=0)
    assert u["today"] == (2 if now - timedelta(hours=1) >= midnight else 1)


def test_a_visit_is_noted_at_most_once_a_minute(make_user):
    client = Client()
    lotte = make_user()
    client.force_login(lotte)
    MemberSession.objects.filter(member=lotte).update(last_seen=timezone.now() - timedelta(days=2))
    client.get("/data/index.json")
    seen = MemberSession.objects.get(member=lotte).last_seen
    assert timezone.now() - seen < timedelta(seconds=5)
    MemberSession.objects.filter(member=lotte).update(last_seen=timezone.now() - timedelta(days=2))
    client.get("/data/index.json")  # within SEEN_EVERY_S: no write
    assert timezone.now() - MemberSession.objects.get(member=lotte).last_seen > timedelta(days=1)
    with mock.patch.object(middleware, "SEEN_EVERY_S", 0):
        client.get("/data/index.json")
    assert timezone.now() - MemberSession.objects.get(member=lotte).last_seen < timedelta(seconds=5)


def test_the_shiften_live_check(db, settings):
    settings.SHIFTEN_API_KEY = ""
    assert not shiften.check("a@vtk.be")["ok"]
    settings.SHIFTEN_API_KEY = "geheim"
    with mock.patch("requests.get", return_value=answer(200, {"werkgroepen": [{"slug": "it", "naam": "IT"}]})):
        c = shiften.check("a@vtk.be")
    assert c["ok"] and c["ms"] is not None and "1 werkgroepen" in c["text"]
    with mock.patch("requests.get", side_effect=AssertionError):
        assert shiften.werkgroepen() == [{"slug": "it", "naam": "IT"}]  # the check filled the cache
    # An older Shiften: no list, but /api/lid/ answers.
    with mock.patch("requests.get", side_effect=[answer(404, None), answer(404, {"error": "Geen lid."})]) as get:
        c = shiften.check("a@vtk.be")
    assert c["ok"] and "oudere Shiften" in c["text"]
    assert get.call_args_list[1][0][0].endswith("/api/lid/") and get.call_args_list[1][1]["params"] == {
        "email": "a@vtk.be"}
    with mock.patch("requests.get", side_effect=[answer(404, None), answer(404, None)]):
        assert not shiften.check("a@vtk.be")["ok"]
    with mock.patch("requests.get", return_value=answer(401, {"error": "x"})):
        assert "sleutel klopt niet" in shiften.check("a@vtk.be")["text"]
    with mock.patch("requests.get", side_effect=requests.Timeout):
        c = shiften.check("a@vtk.be")
    assert not c["ok"] and "Timeout" in c["text"]
    with mock.patch("requests.get", return_value=answer(200, None)):
        assert not shiften.check("a@vtk.be")["ok"]


def test_the_web_version(settings, tmp_path):
    from core import version

    settings.WEB_DIR = tmp_path
    assert version.web_version() == ""
    (tmp_path / "version.json").write_text('{"version": "0.6.0"}')
    assert version.web_version() == "0.6.0"
    (tmp_path / "version.json").write_text("kapot")
    assert version.web_version() == ""
