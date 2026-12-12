"""Meldingen (docs/agents/web-c.md): api/melding, crash reports as meldingen, api/ik's new ones, Beheer → Meldingen,
Mijn gegevens."""

import base64
import json
from datetime import timedelta

import pytest
from django.conf import settings
from django.test import Client
from django.utils import timezone

from accounts.models import User
from core.models import AuditLog
from meldingen import api
from meldingen.models import Melding

PNG = b"\x89PNG\r\n\x1a\n" + b"\0" * 64


@pytest.fixture
def lotte(make_user):
    return make_user("lotte@vtk.be", first_name="Lotte", last_name="De Smet", access_via=User.Via.SHIFTEN)


def browser(user):
    """A logged-in browser that sends the CSRF token as the page does (from api/ik)."""
    c = Client(enforce_csrf_checks=True)
    c.force_login(user)
    c.csrf = c.get("/api/ik").json()["csrf"]
    return c


@pytest.fixture
def api_client(lotte):
    return browser(lotte)


def send(c, body, csrf=True):
    h = {"HTTP_X_CSRFTOKEN": c.csrf} if csrf else {}
    raw = body if isinstance(body, bytes) else json.dumps(body)
    return c.post("/api/melding", raw, content_type="application/json", **h)


PROBLEEM = {"soort": "probleem", "tekst": "De loop sprong terug naar maat 1.\nWat deed je net? Een loop gezet.",
            "omgeving": {"versie": "0.6.0", "browser": "Firefox 159", "systeem": "Linux", "scherm": "1920×1080@1",
                         "nummer": {"titel": "Rosanna", "positie": "maat 33"}, "log": ["a", "b", "c"]}}


def crash(c, what="panic", detail="panicked at crates/mw-web/src/web/mod.rs:120:5: index out of bounds"):
    return c.post("/report", json.dumps({"kind": "crash", "what": what, "detail": detail, "ua": "Firefox 159"}),
                  content_type="application/json", HTTP_SEC_FETCH_SITE="same-origin")


# --- api/melding ----------------------------------------------------------------------------------------------------


def test_a_problem_is_stored_with_who_and_what_came_along(api_client, lotte):
    r = send(api_client, PROBLEEM)
    assert r.status_code == 201
    m = Melding.objects.get(pk=r.json()["id"])
    assert (m.kind, m.user, m.status, m.screenshot) == ("probleem", lotte, "open", "")
    assert m.environment["nummer"]["titel"] == "Rosanna"
    assert m.heading == "De loop sprong terug naar maat 1."


def test_an_idea_with_a_title(api_client):
    r = send(api_client, {"soort": "idee", "titel": "Een metronoom", "tekst": "Met een tik op elke tel.",
                          "omgeving": {"versie": "0.6.0", "browser": "Chrome 140"}})
    assert r.status_code == 201
    m = Melding.objects.get()
    assert (m.kind, m.title, m.heading) == ("idee", "Een metronoom", "Een metronoom")


def test_a_screenshot_when_ticked(api_client, beheer_client):
    r = send(api_client, {**PROBLEEM, "schermafbeelding": "data:image/png;base64," + base64.b64encode(PNG).decode()})
    assert r.status_code == 201
    m = Melding.objects.get()
    assert (settings.DATA_DIR / "meldingen" / f"{m.pk}.png").read_bytes() == PNG
    shot = beheer_client.get(f"/beheer/meldingen/{m.pk}/schermafbeelding.png")
    assert shot.status_code == 200 and shot["Content-Type"] == "image/png" and shot.content == PNG
    assert api_client.get(f"/beheer/meldingen/{m.pk}/schermafbeelding.png").status_code == 403


def test_what_is_refused(api_client, monkeypatch):
    def fout(body, status=400):
        r = send(api_client, body)
        assert r.status_code == status, (body if isinstance(body, bytes) else str(body)[:80], r.content)
        assert "fout" in r.json()

    fout(b"geen json")
    fout(b"[1, 2]")
    fout({"soort": "klacht", "tekst": "x"})
    fout({"soort": "probleem", "tekst": "   "})
    fout({"soort": "probleem"})
    fout({"soort": "probleem", "tekst": "x" * (api.TEXT_MAX + 1)})
    fout({"soort": "probleem", "tekst": "x", "omgeving": [1]})
    fout({"soort": "probleem", "tekst": "x", "schermafbeelding": "data:image/jpeg;base64,AAAA"})
    fout({"soort": "probleem", "tekst": "x", "schermafbeelding": "data:image/png;base64,!!!"})
    fout({"soort": "probleem", "tekst": "x",
          "schermafbeelding": "data:image/png;base64," + base64.b64encode(b"GIF89a" + b"\0" * 10).decode()})
    monkeypatch.setattr(api, "SCREENSHOT_MAX", 32)
    fout({"soort": "probleem", "tekst": "x",
          "schermafbeelding": "data:image/png;base64," + base64.b64encode(PNG).decode()}, 413)
    monkeypatch.setattr(api, "BODY_MAX", 100)
    fout({"soort": "probleem", "tekst": "x" * 200}, 413)
    assert not Melding.objects.exists()


def test_csrf_and_login_are_needed(api_client, client, db):
    assert send(api_client, PROBLEEM, csrf=False).status_code == 403
    assert client.post("/api/melding", json.dumps(PROBLEEM), content_type="application/json").status_code == 401
    assert not Melding.objects.exists()


# --- Crash reports --------------------------------------------------------------------------------------------------


def test_a_crash_report_is_kept_as_a_file_and_becomes_a_melding(client, lotte):
    client.force_login(lotte)
    assert crash(client).status_code == 204
    files = list((settings.DATA_DIR / "reports").glob("report-*.jsonl"))
    assert len(files) == 1 and '"panic"' in files[0].read_text()
    m = Melding.objects.get()
    assert (m.kind, m.user, m.title) == ("crash", lotte, "Vastgelopen door een fout")
    assert m.environment["ua"] == "Firefox 159"
    # The debug overlay's "Metingen doorsturen" and step logs are no meldingen.
    client.post("/report", json.dumps({"underruns": 0}), content_type="application/json",
                HTTP_SEC_FETCH_SITE="same-origin")
    client.post("/log", json.dumps({"kind": "crash", "what": "panic"}), content_type="application/json",
                HTTP_SEC_FETCH_SITE="same-origin")
    assert Melding.objects.count() == 1


def test_the_same_crash_is_grouped(lotte, beheer_client, make_user):
    client = Client()
    client.force_login(lotte)
    crash(client, "frozen", "klik 2600 ms later nog niet bij de UI")
    crash(client, "frozen", "klik 3100 ms later nog niet bij de UI")
    jan = make_user("jan@vtk.be", first_name="Jan")
    other = Client()
    other.force_login(jan)
    crash(other, "frozen", "klik 2700 ms later nog niet bij de UI")
    crash(other, "engine", "RuntimeError: unreachable")
    assert Melding.objects.values("group").distinct().count() == 2
    page = beheer_client.get("/beheer/meldingen/?soort=crash").content.decode()
    assert "3 keer, bij 2 personen" in page
    assert page.count("Reageerde niet meer") == 1 and "De audio-engine liep vast" in page
    # Solving one solves the group; reopening opens it again.
    first = Melding.objects.filter(group__startswith="frozen").first()
    beheer_client.post(f"/beheer/meldingen/{first.pk}/status/")
    assert Melding.objects.filter(group__startswith="frozen", status="opgelost").count() == 3
    assert Melding.objects.get(group__startswith="engine").status == "open"
    beheer_client.post(f"/beheer/meldingen/{first.pk}/status/")
    assert not Melding.objects.filter(status="opgelost").exists()


# --- api/ik for beheerders ------------------------------------------------------------------------------------------


def test_api_ik_tells_a_beheerder_about_new_meldingen(api_client, beheerder):
    assert "meldingen" not in api_client.get("/api/ik").json()
    ids = [send(api_client, {**PROBLEEM, "tekst": f"Probleem {i}"}).json()["id"] for i in range(7)]
    b = browser(beheerder)
    mine = b.get("/api/ik").json()["meldingen"]
    assert mine["nieuw"] == 7
    assert [x["id"] for x in mine["laatste"]] == ids[::-1][:5]
    first = mine["laatste"][0]
    assert first["soort"] == "probleem" and first["titel"] == "Probleem 6" and first["van"] == "Lotte De Smet"
    assert first["wanneer"].startswith(str(timezone.now().year))
    # Opening the list: seen. A new one counts again; a solved one does not.
    assert b.get("/beheer/meldingen/").status_code == 200
    assert b.get("/api/ik").json()["meldingen"] == {"nieuw": 0, "laatste": []}
    m8 = send(api_client, PROBLEEM).json()["id"]
    assert b.get("/api/ik").json()["meldingen"]["nieuw"] == 1
    Melding.objects.filter(pk=m8).update(status="opgelost")
    assert b.get("/api/ik").json()["meldingen"]["nieuw"] == 0


def test_the_beheer_tab_shows_the_new_count(api_client, beheer_client):
    send(api_client, PROBLEEM)
    page = beheer_client.get("/beheer/status/").content.decode()
    assert "1 nieuw" in page


# --- Beheer → Meldingen ---------------------------------------------------------------------------------------------


def test_only_beheerders(api_client):
    m = send(api_client, PROBLEEM).json()["id"]
    for url in ("/beheer/meldingen/", f"/beheer/meldingen/{m}/", f"/beheer/meldingen/{m}/melding.json"):
        assert api_client.get(url).status_code == 403


def test_the_list_open_first_and_filtered(api_client, beheer_client):
    old = send(api_client, {**PROBLEEM, "tekst": "Oud en opgelost"}).json()["id"]
    Melding.objects.filter(pk=old).update(status="opgelost")
    send(api_client, {"soort": "idee", "titel": "Idee A", "tekst": "x"})
    send(api_client, {**PROBLEEM, "tekst": "Nieuw probleem"})
    page = beheer_client.get("/beheer/meldingen/").content.decode()
    assert page.index("Nieuw probleem") < page.index("Idee A") < page.index("Oud en opgelost")
    page = beheer_client.get("/beheer/meldingen/?soort=idee").content.decode()
    assert "Idee A" in page and "Nieuw probleem" not in page


def test_the_detail_json_note_and_delete(api_client, beheer_client):
    r = send(api_client, {**PROBLEEM, "schermafbeelding": "data:image/png;base64," + base64.b64encode(PNG).decode()})
    pk = r.json()["id"]
    page = beheer_client.get(f"/beheer/meldingen/{pk}/").content.decode()
    for part in ("Lotte De Smet", "lotte@vtk.be", "De loop sprong terug", "Firefox 159", "titel: Rosanna",
                 "3 regels", "schermafbeelding.png"):
        assert part in page, part
    data = json.loads(b"".join(beheer_client.get(f"/beheer/meldingen/{pk}/melding.json")))
    assert data["omgeving"] == PROBLEEM["omgeving"] and data["van"]["email"] == "lotte@vtk.be"
    beheer_client.post(f"/beheer/meldingen/{pk}/notitie/", {"note": "Opgelost in 0.6.1"})
    assert json.loads(b"".join(beheer_client.get(f"/beheer/meldingen/{pk}/melding.json")))["notitie"] == \
        "Opgelost in 0.6.1"
    beheer_client.post(f"/beheer/meldingen/{pk}/status/")
    m = Melding.objects.get(pk=pk)
    assert m.note == "Opgelost in 0.6.1" and m.status == "opgelost" and m.resolved_by.email == "sofie@vtk.be"
    beheer_client.post(f"/beheer/meldingen/{pk}/verwijderen/")  # without the confirmation: stays
    assert Melding.objects.filter(pk=pk).exists()
    beheer_client.post(f"/beheer/meldingen/{pk}/verwijderen/", {"bevestig": "ja"})
    assert not Melding.objects.filter(pk=pk).exists()
    assert not (settings.DATA_DIR / "meldingen" / f"{pk}.png").exists()
    assert AuditLog.objects.filter(action="melding", text__contains=f"#{pk}").exists()


def test_environment_summary():
    rows = dict(__import__("meldingen.beheer", fromlist=["x"]).summary_of(
        {"versie": "0.6.0", "laadtijden_ms": [800, 1200], "log": ["a"], "audio": {"x": {"y": 1}}, "leeg": None}))
    assert rows == {"versie": "0.6.0", "laadtijden_ms": "800, 1200", "log": "1 regel", "audio": "1 velden (zie JSON)",
                    "leeg": "–"}


# --- Mijn gegevens --------------------------------------------------------------------------------------------------


def test_mijn_gegevens_lists_and_downloads_your_meldingen(api_client, client, make_user):
    send(api_client, {**PROBLEEM, "schermafbeelding": "data:image/png;base64," + base64.b64encode(PNG).decode()})
    send(api_client, {"soort": "idee", "titel": "Een metronoom", "tekst": "x"})
    other = browser(make_user("jan@vtk.be", first_name="Jan"))
    send(other, {"soort": "idee", "titel": "Van Jan", "tekst": "x"})
    page = api_client.get("/mijn-gegevens/").content.decode()
    assert "Een metronoom" in page and "De loop sprong terug" in page and "Van Jan" not in page
    Melding.objects.filter(kind="probleem").update(note="Geheime beheernotitie")
    crash(api_client)
    crash(other, detail="van Jan")
    data = json.loads(api_client.get("/mijn-gegevens/download/").content)
    assert [m["soort"] for m in data["meldingen"]] == ["probleem", "idee", "crash"]
    assert data["meldingen"][0]["schermafbeelding"].startswith("data:image/png;base64,")
    assert data["meldingen"][0]["omgeving"]["browser"] == "Firefox 159"
    # The beheerders' note is theirs; your devices and the report lines you sent are yours.
    assert "notitie" not in data["meldingen"][0] and "Geheime beheernotitie" not in json.dumps(data)
    assert len(data["toestellen"]) == 1 and data["toestellen"][0]["laatst_gezien"]
    assert set(data["toestellen"][0]) == {"apparaat", "ingelogd", "laatst_gezien", "verloopt"}
    [line] = data["rapporten"]
    assert line["user"] == "lotte@vtk.be" and line["report"]["what"] == "panic" and line["bestand"].startswith("report-")


def test_removing_your_account_keeps_your_meldingen_without_your_name(api_client, lotte, beheer_client):
    send(api_client, PROBLEEM)
    crash(api_client)
    report = next((settings.DATA_DIR / "reports").glob("report-*.jsonl"))
    api_client.post("/mijn-gegevens/account-verwijderen/", {"bevestig": "ja"}, HTTP_X_CSRFTOKEN=api_client.csrf)
    assert not User.objects.filter(email="lotte@vtk.be").exists()
    assert Melding.objects.count() == 2 and not Melding.objects.exclude(user=None).exists()
    assert "lotte@vtk.be" not in report.read_text() and '"panic"' in report.read_text()
    m = Melding.objects.filter(kind="probleem").get()
    assert "verwijderd account" in beheer_client.get(f"/beheer/meldingen/{m.pk}/").content.decode()
    assert api.summary(User.objects.get(email="sofie@vtk.be"))["laatste"][0]["van"] == ""


def test_new_for_a_beheerder_who_never_looked(api_client, beheerder):
    send(api_client, PROBLEEM)
    Melding.objects.update(created=timezone.now() - timedelta(days=30))
    assert api.new_for(beheerder).count() == 1
