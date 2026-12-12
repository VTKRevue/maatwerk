"""Anonymous statistics (docs/agents/web-c.md): api/statistiek, the people count without who, the 90-day fold,
Beheer → Statistieken."""

import json
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

import pytest
from django.test import Client
from django.utils import timezone

from accounts.models import User
from stats import api, data
from stats.models import MonthTotal, Session, UserCount, UserMark

BRUSSELS = ZoneInfo("Europe/Brussels")


@pytest.fixture
def lotte(make_user):
    return make_user("lotte@vtk.be", first_name="Lotte", access_via=User.Via.SHIFTEN)


@pytest.fixture
def api_client(lotte):
    c = Client(enforce_csrf_checks=True)
    c.force_login(lotte)
    c.csrf = c.get("/api/ik").json()["csrf"]
    return c


def summary(**over):
    body = {"sessie": "a1b2c3d4e5f6", "versie": "0.6.0", "browser": "Firefox 159", "systeem": "Linux",
            "scherm": "1920×1080@1", "duur_s": 600, "actief_s": 420, "speel_s": 300, "nummers": 2, "haperingen": 0,
            "laadtijden_ms": [900, 1400], "tellers": {"eq": 3, "loop": 5, "snelheid": 1}}
    body.update(over)
    return body


def post(c, body, header=True, raw=None):
    h = {"HTTP_X_CSRFTOKEN": c.csrf} if header else {}
    return c.post("/api/statistiek", raw if raw is not None else json.dumps(body), content_type="application/json",
                  **h)


def test_a_session_is_upserted_without_the_user(api_client):
    assert post(api_client, summary()).status_code == 204
    assert post(api_client, summary(duur_s=900, actief_s=600, tellers={"eq": 4})).status_code == 204
    s = Session.objects.get()
    assert (s.duration_s, s.active_s, s.play_s, s.counters, s.browser) == (900, 600, 300, {"eq": 4}, "Firefox 159")
    assert s.load_ms == [900, 1400] and s.screen == "1920×1080@1"
    # No field points at a user, and nothing in the row names them.
    assert not [f for f in Session._meta.get_fields() if f.is_relation]
    row = json.dumps(list(Session.objects.values()), default=str)
    assert "lotte" not in row.lower()
    # The started time is the first report minus its duration.
    assert abs((s.updated - s.started).total_seconds() - 600) < 5


def test_the_beacon_sends_the_token_in_the_body(api_client):
    """navigator.sendBeacon cannot set headers: "csrf" in the JSON instead."""
    assert post(api_client, summary(csrf=api_client.csrf), header=False).status_code == 204
    assert post(api_client, summary(sessie="zonder-token"), header=False).status_code == 403
    assert post(api_client, summary(sessie="fout-token", csrf="x" * 64), header=False).status_code == 403
    assert list(Session.objects.values_list("session", flat=True)) == ["a1b2c3d4e5f6"]


def test_logged_in_only(client, db):
    r = client.post("/api/statistiek", json.dumps(summary()), content_type="application/json")
    assert r.status_code == 401


def test_what_is_refused_or_clamped(api_client, monkeypatch):
    assert post(api_client, None, raw="geen json").status_code == 400
    assert post(api_client, summary(sessie="kort")).status_code == 400
    assert post(api_client, summary(sessie="a/b" * 5)).status_code == 400
    assert post(api_client, summary(duur_s="lang")).status_code == 400
    assert post(api_client, summary(tellers=[1])).status_code == 400
    assert post(api_client, summary(laadtijden_ms="snel")).status_code == 400
    assert not Session.objects.exists()
    tellers = {f"f{i}": 1 for i in range(60)} | {"Héél raar": 3, "x" * 40: 2}
    r = post(api_client, summary(duur_s=10**9, actief_s=-5, laadtijden_ms=list(range(500)), tellers=tellers,
                                 browser="Firefox\x00 159" + "x" * 100, onbekend=1))
    assert r.status_code == 204
    s = Session.objects.get()
    assert s.duration_s == api.SECONDS_MAX and s.active_s == 0 and len(s.load_ms) == api.LOADS_MAX
    assert len(s.counters) == api.COUNTERS_MAX and "Héél raar" not in s.counters
    assert s.browser.startswith("Firefox 159") and len(s.browser) == 60
    monkeypatch.setattr(api, "BODY_MAX", 50)
    assert post(api_client, summary()).status_code == 413


def test_people_are_counted_without_keeping_who(api_client, lotte, make_user):
    day = datetime(2026, 12, 12, 20, 0, tzinfo=BRUSSELS)
    data.mark_user(lotte, day)
    data.mark_user(lotte, day + timedelta(hours=1))  # the same person: once
    data.mark_user(make_user("jan@vtk.be"), day)
    assert data.people(["d2026-12-12", "w2026-50", "m2026-12"]) == {"d2026-12-12": 2, "w2026-50": 2, "m2026-12": 2}
    codes = list(UserMark.objects.values_list("code", flat=True))
    assert all(str(lotte.pk) != c and "lotte" not in c for c in codes)
    # The next day: the day is counted and its codes go; the week and the month still run.
    assert data.count_finished_periods(day + timedelta(days=1)) == 1
    assert UserCount.objects.get(period="d2026-12-12").count == 2
    assert not UserMark.objects.filter(period="d2026-12-12").exists()
    assert UserMark.objects.filter(period="w2026-50").count() == 2
    assert data.people(["d2026-12-12", "w2026-50"]) == {"d2026-12-12": 2, "w2026-50": 2}
    # A month later everything is a number.
    data.count_finished_periods(day + timedelta(days=40))
    assert not UserMark.objects.exists()
    assert dict(UserCount.objects.values_list("period", "count")) == {"d2026-12-12": 2, "w2026-50": 2, "m2026-12": 2}


def test_a_session_without_activity_does_not_count_a_person(api_client):
    post(api_client, summary(actief_s=0, speel_s=0))
    assert not UserMark.objects.exists()
    post(api_client, summary())
    assert UserMark.objects.count() == 3


def make_session(i, started, **over):
    fields = {"session": f"sessie-{i:04}", "started": started, "updated": started, "browser": "Firefox 159",
              "system": "Linux", "duration_s": 600, "active_s": 400, "play_s": 300, "songs": 2, "dropouts": 0,
              "load_ms": [1000 + i], "counters": {"eq": 1, "loop": 2}}
    fields.update(over)
    return Session.objects.create(**fields)


def test_sessions_older_than_90_days_become_month_totals(db):
    now = timezone.now()
    old = now - timedelta(days=95)
    for i in range(3):
        make_session(i, old, dropouts=i)
    make_session(9, now - timedelta(days=10))
    assert data.fold_old_sessions(now) == 3
    assert Session.objects.count() == 1
    total = MonthTotal.objects.get(month=f"{timezone.localtime(old):%Y-%m}").data
    assert total["sessies"] == 3 and total["actief_s"] == 1200 and total["met_haperingen"] == 2
    assert total["tellers"] == {"eq": [3, 3], "loop": [3, 6]} and total["browsers"] == {"Firefox 159": [3, 2]}
    assert sorted(total["laadtijden"]) == [1000, 1001, 1002]
    assert data.fold_old_sessions(now) == 0  # again: nothing changes
    assert MonthTotal.objects.get().data["sessies"] == 3


def test_percentile():
    assert data.percentile([], 0.5) is None
    assert data.percentile([5], 0.9) == 5
    assert data.percentile(list(range(1, 11)), 0.5) == 5
    assert data.percentile(list(range(1, 11)), 0.9) == 9


def test_statistieken_only_for_beheerders(api_client):
    assert api_client.get("/beheer/statistieken/").status_code == 403


def test_the_statistieken_page(beheer_client):
    now = timezone.now()
    for i in range(6):
        make_session(i, now - timedelta(hours=i + 1), dropouts=1 if i < 2 else 0,
                     browser="Chrome 140" if i == 5 else "Firefox 159", counters={"eq": 2} if i < 3 else {})
    page = beheer_client.get("/beheer/statistieken/").content.decode()
    assert "Per week" in page and "Per maand" in page
    assert "EQ" in page and "50 %" in page  # half the sessions used the EQ
    assert "Firefox 159" in page and "andere" in page  # Chrome has fewer than 5: together as "andere"
    assert "Chrome 140" not in page
    assert "40 %" in page  # Firefox: 2 of 5 sessions had dropouts
    # Fewer than 5 sessions: no numbers.
    Session.objects.filter(session__in=["sessie-0000", "sessie-0001"]).delete()
    page = beheer_client.get("/beheer/statistieken/").content.decode()
    assert "Te weinig sessies" in page


def test_people_and_per_person_values_need_three_people():
    from stats import beheer

    agg = {**data.empty(), "sessies": 8, "actief_s": 4800, "speel_s": 2400}
    few = beheer.row("week", agg, 2, 1.5)
    assert few["ok"] and few["active_session"] != beheer.NONE  # enough sessions: their numbers show
    assert few["people"] == few["per_day"] == few["active_person"] == beheer.NONE
    enough = beheer.row("week", agg, 3, 1.5)
    assert (enough["people"], enough["per_day"], enough["active_person"]) == (3, "1,5", "27 min")
    assert beheer.row("week", agg, None, None)["people"] == beheer.NONE


def test_a_folded_month_still_shows(beheer_client):
    old = timezone.now() - timedelta(days=120)
    for i in range(5):
        make_session(i, old)
    data.fold_old_sessions()
    month = f"{timezone.localtime(old):%Y-%m}"
    page = beheer_client.get(f"/beheer/statistieken/?periode={month}").content.decode()
    assert "EQ" in page and "100 %" in page
