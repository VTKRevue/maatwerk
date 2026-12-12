"""Beheer → Toegang: werkgroepen (from Shiften's list), end dates, "via …" per user (web-b.md)."""

import importlib
from datetime import timedelta
from unittest import mock

import pytest
import requests
from django.apps import apps as django_apps
from django.test import Client
from django.utils import timezone
from revue_login.google import refusal_reason

from accounts import access, shiften
from accounts.models import Access, User, Werkgroep
from core.models import AuditLog


@pytest.fixture(autouse=True)
def _muziek(muziek):
    pass


def shiften_says(answer):
    return mock.patch.object(shiften, "member", return_value=answer)


def shiften_lists(answer):
    return mock.patch.object(shiften, "_ask_werkgroepen", return_value=(answer, ""))


def answer(status, body):
    r = mock.Mock(status_code=status)
    r.json.side_effect = (lambda: body) if body is not None else ValueError
    return r


def test_the_werkgroepen_start_from_the_setting_once(db, settings, make_user):
    seed = importlib.import_module("accounts.migrations.0003_werkgroepen").seed_werkgroepen
    Werkgroep.objects.all().delete()
    old = make_user("arne@vtk.be", access_via=User.Via.SHIFTEN)
    settings.SHIFTEN_WERKGROEPEN = ["muziek"]
    seed(django_apps, None)
    assert list(Werkgroep.objects.values_list("slug", "name")) == [("muziek", "Muziek")]
    old.refresh_from_db()
    assert old.access_werkgroep == "muziek"
    # Only when the table is empty: what Beheer decided stays.
    settings.SHIFTEN_WERKGROEPEN = ["muziek", "it"]
    seed(django_apps, None)
    assert Werkgroep.objects.count() == 1
    Werkgroep.objects.all().delete()
    seed(django_apps, None)
    assert sorted(Werkgroep.objects.values_list("slug", flat=True)) == ["it", "muziek"]


def test_a_werkgroep_added_in_beheer_lets_its_members_in(beheer_client):
    with shiften_lists([{"slug": "it", "naam": "IT"}, {"slug": "muziek", "naam": "Muziek"}]):
        page = beheer_client.get("/beheer/toegang/").content.decode()
        # The dropdown has Shiften's werkgroepen that are not in yet.
        assert '<option value="it">IT</option>' in page and '<option value="muziek">' not in page
        with shiften_says({"first_name": "Jonas", "werkgroepen": ["it"]}):
            assert refusal_reason("jonas@vtk.be") is not None
            r = beheer_client.post("/beheer/toegang/werkgroepen/", {"slug": "it"})
            assert r.status_code == 302
            assert refusal_reason("jonas@vtk.be") is None
    assert Werkgroep.objects.get(slug="it").name == "IT"
    jonas = User.objects.get(email="jonas@vtk.be")
    assert (jonas.access_via, jonas.access_werkgroep, jonas.beheerder) == (User.Via.SHIFTEN, "it", False)
    assert AuditLog.objects.filter(action="toegang", text__contains="Werkgroep IT").exists()
    with shiften_lists([]):
        page = beheer_client.get("/beheer/toegang/").content.decode()
    assert "via IT" in page and "de werkgroepen IT en Muziek" in page


def test_without_shiftens_list_beheer_asks_for_the_slug(beheer_client):
    with shiften_lists(shiften.NO_LIST):
        page = beheer_client.get("/beheer/toegang/").content.decode()
        assert '<input type="text" name="slug"' in page and "geen lijst van werkgroepen" in page
        assert "<select" not in page
        beheer_client.post("/beheer/toegang/werkgroepen/", {"slug": " Decor-Bouw "})
        beheer_client.post("/beheer/toegang/werkgroepen/", {"slug": "../x"})
    assert Werkgroep.objects.get(slug="decor-bouw").name == "Decor bouw"
    assert not Werkgroep.objects.filter(slug="../x").exists()
    shiften.forget_werkgroepen()
    with shiften_lists(shiften.UNREACHABLE):
        assert "Shiften is nu niet bereikbaar" in beheer_client.get("/beheer/toegang/").content.decode()


def test_removing_a_werkgroep_ends_access_at_the_next_request(beheer_client, make_user):
    it = Werkgroep.objects.create(slug="it", name="IT")
    jonas = make_user("jonas@vtk.be", access_via=User.Via.SHIFTEN, access_werkgroep="it")
    arne = make_user("arne@vtk.be", access_via=User.Via.SHIFTEN, access_werkgroep="muziek")
    member = Client()
    member.force_login(jonas)
    with shiften_says({"first_name": "Jonas", "werkgroepen": ["it"]}):
        assert member.get("/data/index.json").status_code == 200
        with shiften_lists([]):
            beheer_client.post(f"/beheer/toegang/werkgroepen/{it.pk}/weg/")
        jonas.refresh_from_db()
        assert jonas.access_checked_at is None
        assert member.get("/data/index.json").status_code == 401
    arne.refresh_from_db()
    assert arne.access_checked_at is not None  # through another werkgroep: untouched
    assert AuditLog.objects.filter(text__contains="Werkgroep IT (it) heeft geen toegang meer").exists()
    # No grace for them either while Shiften is down.
    access.forget()
    with shiften_says(shiften.UNREACHABLE):
        assert refusal_reason("jonas@vtk.be") is not None


def test_end_dates(db, make_user, muziek):
    today = timezone.localdate()
    Access.objects.create(email="lotte@vtk.be", until=today)
    Access.objects.create(email="ward@vtk.be", until=today - timedelta(days=1))
    with shiften_says(None):
        assert refusal_reason("lotte@vtk.be") is None  # "tot en met": the day itself still counts
        assert refusal_reason("ward@vtk.be") is not None
    muziek.until = today - timedelta(days=1)
    muziek.save()
    access.forget()
    with shiften_says({"first_name": "Arne", "werkgroepen": ["muziek"]}):
        assert refusal_reason("arne@vtk.be") is not None
    # Nor the grace while Shiften is down.
    make_user("jonas@vtk.be", access_via=User.Via.SHIFTEN, access_werkgroep="muziek")
    with shiften_says(shiften.UNREACHABLE):
        assert refusal_reason("jonas@vtk.be") is not None
    muziek.until = today
    muziek.save()
    access.forget()
    with shiften_says(shiften.UNREACHABLE):
        assert refusal_reason("jonas@vtk.be") is None


def test_a_logged_in_user_past_the_end_date_is_out_at_the_daily_recheck(client, make_user):
    lotte = make_user("lotte@vtk.be", access_via=User.Via.LIJST)
    Access.objects.create(email="lotte@vtk.be", until=timezone.localdate() - timedelta(days=1))
    client.force_login(lotte)
    with shiften_says(None):
        assert client.get("/data/index.json").status_code == 200  # checked less than a day ago
        User.objects.filter(pk=lotte.pk).update(access_checked_at=timezone.now() - access.RECHECK - timedelta(1))
        assert client.get("/data/index.json").status_code == 401


def test_end_dates_in_the_forms_and_lists(beheer_client):
    today = timezone.localdate()
    with shiften_lists([]):
        beheer_client.post("/beheer/toegang/", {"email": "Lotte@vtk.be", "note": "dirigent",
                                                "until": (today + timedelta(days=30)).isoformat()})
        r = beheer_client.post("/beheer/toegang/", {"email": "ward@vtk.be",
                                                    "until": (today - timedelta(days=1)).isoformat()}, follow=True)
        assert "al voorbij" in r.content.decode()
        beheer_client.post("/beheer/toegang/werkgroepen/", {"slug": "it", "until": "morgen"})
        beheer_client.post("/beheer/toegang/werkgroepen/", {"slug": "it", "until": today.isoformat()})
    assert Access.objects.get(email="lotte@vtk.be").until == today + timedelta(days=30)
    assert not Access.objects.filter(email="ward@vtk.be").exists()
    assert Werkgroep.objects.get(slug="it").until == today
    Access.objects.create(email="oud@vtk.be", until=today - timedelta(days=3))
    with shiften_lists([]):
        page = beheer_client.get("/beheer/toegang/").content.decode()
    assert page.count('class="expired"') == 1 and "verlopen op" in page and "tot en met" in page
    old = Access.objects.get(email="oud@vtk.be")
    beheer_client.post(f"/beheer/toegang/{old.pk}/weg/")  # expired entries can be removed
    assert not Access.objects.filter(pk=old.pk).exists()


def test_via_in_the_user_list(beheer_client, make_user):
    today = timezone.localdate()
    next_year = today.replace(year=today.year + 1, month=3, day=15)
    make_user("lotte@vtk.be", access_via=User.Via.LIJST)
    Access.objects.create(email="lotte@vtk.be", until=next_year)
    make_user("arne@vtk.be", access_via=User.Via.SHIFTEN, access_werkgroep="muziek")
    make_user("jonas@vtk.be", access_via=User.Via.SHIFTEN, access_werkgroep="weg")
    make_user("ward@vtk.be")
    with shiften_lists([]):
        page = beheer_client.get("/beheer/toegang/").content.decode()
    assert f"via de lijst (tot 15 maart {next_year.year})" in page
    assert "via Muziek" in page and "via weg" in page and ">beheerder<" in page
    groups = {w.slug: w for w in Werkgroep.objects.all()}
    lotte = User.objects.get(email="lotte@vtk.be")
    Access.objects.filter(email="lotte@vtk.be").update(until=today)
    listed = {a.email: a for a in Access.objects.all()}
    months = access.MONTHS
    assert access.via_text(lotte, groups, listed) == f"via de lijst (tot {today.day} {months[today.month - 1]})"
    Access.objects.filter(email="lotte@vtk.be").update(until=today - timedelta(days=1))
    listed = {a.email: a for a in Access.objects.all()}
    assert access.via_text(lotte, groups, listed).startswith("via de lijst (verlopen op ")


def test_the_list_of_werkgroepen_from_shiften(db, settings):
    settings.SHIFTEN_API_KEY = "geheim"
    ok = answer(200, {"werkgroepen": [{"slug": "muziek", "naam": "Muziek"}, {"slug": "IT", "naam": "IT"},
                                      {"slug": ""}, "x"]})
    with mock.patch("requests.get", return_value=ok) as get:
        assert shiften.werkgroepen() == [{"slug": "it", "naam": "IT"}, {"slug": "muziek", "naam": "Muziek"}]
        shiften.werkgroepen()  # cached
    assert get.call_count == 1
    assert get.call_args[0][0] == "https://revue.vtk.be/shiften/api/werkgroepen/"
    assert get.call_args[1]["headers"]["Authorization"] == "Bearer geheim"
    for r, expected in ((answer(404, None), shiften.NO_LIST), (answer(401, {"error": "x"}), shiften.UNREACHABLE),
                        (answer(200, {"x": 1}), shiften.UNREACHABLE), (answer(500, None), shiften.UNREACHABLE)):
        with mock.patch("requests.get", return_value=r):
            assert shiften.werkgroepen(fresh=True) is expected
    with mock.patch("requests.get", side_effect=requests.ConnectionError):
        assert shiften.werkgroepen(fresh=True) is shiften.UNREACHABLE
    settings.SHIFTEN_API_KEY = ""
    assert shiften.werkgroepen(fresh=True) is shiften.NO_LIST


def test_the_refusal_names_the_werkgroepen(db):
    Werkgroep.objects.create(slug="it", name="IT")
    with shiften_says(None):
        assert "het is voor de werkgroepen IT en Muziek" in refusal_reason("vreemde@vtk.be")
    Werkgroep.objects.all().delete()
    access.forget()
    with shiften_says(None):
        assert refusal_reason("vreemde@vtk.be").startswith("vreemde@vtk.be heeft geen toegang tot Maatwerk. ")
