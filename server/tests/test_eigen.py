"""The user's own layer (api/ik, api/eigen), Mijn gegevens and the privacy page."""

import json
from urllib.parse import quote

import pytest
from django.test import Client

from accounts.models import User
from core.models import AuditLog
from eigen import api, keys
from eigen.models import Item

SONG = "maatwerk/song/revue-2027/rosanna"


@pytest.fixture(autouse=True)
def counting_versions(monkeypatch):
    """Versions 1, 2, … in these tests (readable); the real ones come from the clock:
    test_versions_never_repeat_also_after_a_restored_backup."""
    monkeypatch.setattr(api, "_next_version", lambda old: (old or 0) + 1)


def url(key):
    return "/api/eigen/" + "/".join(quote(seg, safe="") for seg in key.split("/"))


@pytest.fixture
def lotte(make_user):
    return make_user("lotte@vtk.be", first_name="Lotte", last_name="De Smet", access_via=User.Via.SHIFTEN)


@pytest.fixture
def api_client(lotte):
    """A logged-in browser that sends the CSRF token as the page does (from api/ik)."""
    c = Client(enforce_csrf_checks=True)
    c.force_login(lotte)
    me = c.get("/api/ik").json()
    c.csrf, c.gen = me["csrf"], me["generatie"]
    return c


def put(c, key, text, version=None, gen=None, csrf=True, **headers):
    h = {"HTTP_X_MAATWERK_GENERATIE": gen or c.gen, **headers}
    if csrf:
        h["HTTP_X_CSRFTOKEN"] = c.csrf
    if version is None:
        h["HTTP_IF_NONE_MATCH"] = "*"
    else:
        h["HTTP_IF_MATCH"] = f'"{version}"'
    return c.put(url(key), text.encode() if isinstance(text, str) else text,
                 content_type="text/plain; charset=utf-8", **h)


def delete(c, key, version, gen=None):
    return c.delete(url(key), HTTP_X_CSRFTOKEN=c.csrf, HTTP_X_MAATWERK_GENERATIE=gen or c.gen,
                    HTTP_IF_MATCH=f'"{version}"')


# --- The contract ------------------------------------------------------------------------------------------------


def test_ik_says_who_and_gives_the_csrf_token(api_client, lotte):
    me = api_client.get("/api/ik").json()
    assert {k: me[k] for k in ("id", "voornaam", "naam", "email", "beheerder")} == {
        "id": lotte.pk, "voornaam": "Lotte", "naam": "De Smet", "email": "lotte@vtk.be", "beheerder": False}
    assert me["csrf"] and me["generatie"] == lotte.data_generation
    assert api_client.cookies["maatwerk_csrftoken"].value


def test_ik_says_which_web_version_the_server_has(api_client, settings, tmp_path):
    settings.WEB_DIR = tmp_path
    assert api_client.get("/api/ik").json()["versie"] == ""  # a bundle without version.json
    (tmp_path / "version.json").write_text('{"version": "0.6.1"}')
    assert api_client.get("/api/ik").json()["versie"] == "0.6.1"


def test_not_logged_in_is_a_json_401(client, db):
    for path in ("/api/ik", "/api/eigen", url(SONG)):
        r = client.get(path)
        assert r.status_code == 401 and r.json() == {"fout": "Niet ingelogd."}  # one error key everywhere


def test_create_read_replace_delete(api_client):
    r = put(api_client, SONG, "één")
    assert r.status_code == 200 and r.json() == {"versie": 1}
    g = api_client.get(url(SONG))
    assert g.status_code == 200 and g.content.decode() == "één" and g["ETag"] == '"1"'
    assert g["Content-Type"] == "text/plain; charset=utf-8"
    assert put(api_client, SONG, "twee", version=1).json() == {"versie": 2}
    listing = api_client.get("/api/eigen").json()
    assert listing["generatie"] == api_client.gen
    [row] = listing["items"]
    assert row["key"] == SONG and row["versie"] == 2 and row["tekst"] == "twee" and "T" in row["gewijzigd"]
    cheap = api_client.get("/api/eigen?zonder_tekst=1").json()["items"]
    assert cheap == [{"key": SONG, "versie": 2, "gewijzigd": row["gewijzigd"]}]
    assert delete(api_client, SONG, 2).status_code == 204
    assert api_client.get(url(SONG)).status_code == 404
    assert api_client.get("/api/eigen").json()["items"] == []


def test_the_synced_keys(api_client):
    for key in ("maatwerk/basis/revue-2027/rosanna", "maatwerk/eq-presets/Warme bas.json", "maatwerk/keymap.toml",
                "maatwerk/sessie.json", "maatwerk/oefenen.json", "maatwerk/song/show met spatie/nummer%2Fmet?vreemde#tekens"):
        assert put(api_client, key, "x").status_code == 200, key
        assert api_client.get(url(key)).content == b"x"
    for key in ("maatwerk/settings.toml", "maatwerk/song/revue-2027", "maatwerk/song/a/b/c", "andere/song/a/b",
                "maatwerk/song/../b", "maatwerk/song/./b", "maatwerk/eq-presets/x.toml", "maatwerk/song/a/b\n",
                "maatwerk/oefenen/x.json", "maatwerk/oefenen.toml",
                "maatwerk/song/a/b\x7f", "maatwerk/song/a/" + "b" * 300):
        assert not keys.valid(key), key
    r = put(api_client, "maatwerk/settings.toml", "x")
    assert r.status_code == 400 and "fout" in r.json()
    assert api_client.get(url("maatwerk/settings.toml")).status_code == 400
    assert api_client.get("/api/eigen/maatwerk/song/a%2Fb/c").status_code == 400  # a segment with a slash
    assert keys.valid("maatwerk/song/" + "s" * 140 + "/" + "k" * 140)


def test_the_first_write_wins_and_the_other_gets_the_servers_version(api_client):
    put(api_client, SONG, "basis")
    assert put(api_client, SONG, "tab A", version=1).status_code == 200
    r = put(api_client, SONG, "tab B", version=1)
    assert r.status_code == 409
    assert r.json() == {"generatie": api_client.gen, "versie": 2, "tekst": "tab A"}
    # Creating what exists, replacing or deleting what is gone: 409 with what the server has.
    assert put(api_client, SONG, "nieuw").json()["versie"] == 2
    assert delete(api_client, SONG, 1).status_code == 409
    assert delete(api_client, SONG, 2).status_code == 204
    gone = put(api_client, SONG, "x", version=2)
    assert gone.status_code == 409 and gone.json() == {"generatie": api_client.gen, "versie": None, "tekst": None}
    assert api_client.get(url(SONG)).status_code == 404


def test_two_writes_with_the_same_version_at_once_exactly_one_wins(tmp_path):
    """Eight PUTs with the same If-Match at once, each thread its own connection to a real SQLite file (as the web
    workers in production): exactly one 200."""
    import subprocess
    import sys

    script = tmp_path / "race.py"
    script.write_text(RACE)
    r = subprocess.run([sys.executable, str(script), str(tmp_path)], capture_output=True, text=True, timeout=300,
                       cwd=str(_server_dir()))
    assert r.returncode == 0, r.stdout + r.stderr
    assert json.loads(r.stdout.strip().splitlines()[-1]) == {"ok": 1, "conflict": 7}


def _server_dir():
    from django.conf import settings

    return settings.BASE_DIR


# Run in its own process: Django's test database is in memory; this one is a file, as in production.
RACE = r'''
import json, os, sys, threading
os.environ["DJANGO_SETTINGS_MODULE"] = "config.test_settings"
os.environ["DATA_DIR"] = sys.argv[1]
sys.path.insert(0, os.getcwd())
import django
from django.conf import settings
django.setup()
from django.test.utils import setup_test_environment
setup_test_environment()
from django.db import connection
settings.DATABASES["default"]["NAME"] = os.path.join(sys.argv[1], "race.sqlite3")
connection.settings_dict["NAME"] = settings.DATABASES["default"]["NAME"]
from django.core.management import call_command
call_command("migrate", verbosity=0)
from django.test import Client
from accounts.models import User
from django.utils import timezone
user = User.objects.create_user("race@vtk.be", access_checked_at=timezone.now())
c = Client(); c.force_login(user)
gen = user.data_generation
key = "/api/eigen/maatwerk/song/s/k"
first = c.put(key, b"v1", content_type="text/plain", HTTP_X_MAATWERK_GENERATIE=gen, HTTP_IF_NONE_MATCH="*")
assert first.status_code == 200
v1 = first.json()["versie"]
cookies = c.cookies
barrier = threading.Barrier(8)
codes = []
def go(i):
    from django.db import connections
    t = Client(); t.cookies = cookies
    barrier.wait()
    r = t.put(key, f"tab {i}".encode(), content_type="text/plain", HTTP_X_MAATWERK_GENERATIE=gen,
              HTTP_IF_MATCH=f'"{v1}"')
    codes.append(r.status_code)
    connections.close_all()
threads = [threading.Thread(target=go, args=(i,)) for i in range(8)]
for t in threads: t.start()
for t in threads: t.join()
from eigen.models import Item
assert Item.objects.get(user=user).version > v1
print(json.dumps({"ok": codes.count(200), "conflict": codes.count(409)}))
'''


def test_csrf_is_enforced(api_client):
    r = put(api_client, SONG, "x", csrf=False)
    assert r.status_code == 403 and "CSRF" in r.json()["fout"]
    r = api_client.delete(url(SONG), HTTP_X_MAATWERK_GENERATIE=api_client.gen, HTTP_IF_MATCH='"1"')
    assert r.status_code == 403
    assert not Item.objects.exists()


def test_headers_are_required(api_client):
    r = api_client.put(url(SONG), b"x", content_type="text/plain", HTTP_X_CSRFTOKEN=api_client.csrf,
                       HTTP_IF_NONE_MATCH="*")
    assert r.status_code == 400  # no generation
    r = api_client.put(url(SONG), b"x", content_type="text/plain", HTTP_X_CSRFTOKEN=api_client.csrf,
                       HTTP_X_MAATWERK_GENERATIE=api_client.gen)
    assert r.status_code == 400  # neither If-Match nor If-None-Match
    r = api_client.delete(url(SONG), HTTP_X_CSRFTOKEN=api_client.csrf, HTTP_X_MAATWERK_GENERATIE=api_client.gen)
    assert r.status_code == 400
    assert api_client.post(url(SONG), b"x", content_type="text/plain", HTTP_X_CSRFTOKEN=api_client.csrf).status_code == 405
    bad = put(api_client, SONG, b"\xff\xfe")
    assert bad.status_code == 400


def test_a_weak_if_match_is_accepted(api_client):
    put(api_client, SONG, "a")
    r = api_client.put(url(SONG), b"b", content_type="text/plain", HTTP_X_CSRFTOKEN=api_client.csrf,
                       HTTP_X_MAATWERK_GENERATIE=api_client.gen, HTTP_IF_MATCH='W/"1"')
    assert r.json() == {"versie": 2}


def test_the_limits(api_client, monkeypatch):
    big = "x" * (api.MAX_ITEM + 1)
    r = put(api_client, SONG, big)
    assert r.status_code == 413 and "MB" in r.json()["fout"]
    huge = put(api_client, SONG, "x" * (9 * 1024 * 1024))  # above Django's own limit for a body
    assert huge.status_code == 413
    assert put(api_client, SONG, "x" * api.MAX_ITEM).status_code == 200
    monkeypatch.setattr(api, "MAX_TOTAL", api.MAX_ITEM + 10)
    r = put(api_client, "maatwerk/song/s/twee", "y" * 20)
    assert r.status_code == 413
    assert put(api_client, SONG, "kleiner", version=1).status_code == 200  # replacing counts the new size only
    monkeypatch.setattr(api, "MAX_ITEMS", 2)
    assert put(api_client, "maatwerk/song/s/twee", "y").status_code == 200
    r = put(api_client, "maatwerk/song/s/drie", "y")
    assert r.status_code == 413 and "2 items" in r.json()["fout"]
    assert put(api_client, "maatwerk/song/s/twee", "z", version=1).status_code == 200  # replacing still works


def test_versions_never_repeat_also_after_a_restored_backup(api_client, monkeypatch):
    monkeypatch.undo()  # the clock's versions
    first = put(api_client, SONG, "a").json()["versie"]
    assert first > 10**15  # microseconds since 1970
    second = put(api_client, SONG, "b", version=first).json()["versie"]
    assert second > first
    # The nightly backup of before is restored: the server is back at version 1 (as items of before the clock).
    Item.objects.filter(key=SONG).update(version=1, text="oud")
    third = put(api_client, SONG, "c", version=1).json()["versie"]
    assert third > second, "a version the browsers saw before is never given again"
    # Small versions of before stay valid.
    assert api._next_version(3) > 3 and api._next_version(10**17) == 10**17 + 1
    g = api_client.get(url(SONG))
    assert g["ETag"] == f'"{third}"' and put(api_client, SONG, "d", version=third).status_code == 200


def test_the_version_is_checked_before_the_limits(api_client, monkeypatch):
    put(api_client, SONG, "a")
    put(api_client, SONG, "b", version=1)
    # A stale version with a body that is too big: the conflict says more than "too large".
    r = put(api_client, SONG, "x" * (api.MAX_ITEM + 1), version=1)
    assert r.status_code == 409 and r.json()["versie"] == 2
    monkeypatch.setattr(api, "MAX_TOTAL", 5)
    r = put(api_client, SONG, "veel te lang", version=1)
    assert r.status_code == 409
    r = put(api_client, SONG, "veel te lang")  # creating what exists
    assert r.status_code == 409 and r.json()["tekst"] == "b"
    assert put(api_client, SONG, "veel te lang", version=2).status_code == 413


def test_another_generation_is_a_409(api_client, lotte):
    put(api_client, SONG, "a")
    r = put(api_client, SONG, "b", version=1, gen="oud")
    assert r.status_code == 409 and r.json() == {"generatie": api_client.gen, "versie": 1, "tekst": "a"}
    assert delete(api_client, SONG, 1, gen="oud").status_code == 409
    assert put(api_client, "maatwerk/keymap.toml", "k", gen="oud").status_code == 409
    assert Item.objects.get().text == "a"


def test_nobody_else_reads_or_writes_your_items(api_client, make_user):
    put(api_client, SONG, "van Lotte")
    other = Client(enforce_csrf_checks=True)
    other.force_login(make_user("jan@vtk.be", beheerder=True))
    me = other.get("/api/ik").json()
    other.csrf, other.gen = me["csrf"], me["generatie"]
    assert other.get(url(SONG)).status_code == 404
    assert other.get("/api/eigen").json()["items"] == []
    assert put(other, SONG, "van Jan").json() == {"versie": 1}  # his own item, same key
    assert put(other, SONG, "over", version=1).json() == {"versie": 2}
    assert api_client.get(url(SONG)).content.decode() == "van Lotte"
    # A beheerder's Mijn gegevens and Beheer show only their own.
    assert "van Lotte" not in other.get("/mijn-gegevens/download/").content.decode()


# --- Mijn gegevens -----------------------------------------------------------------------------------------------


@pytest.fixture
def with_show(db):
    from library.models import Package, Show, Song

    p = Package.objects.create(name="r.maatwerkpakket", status=Package.Status.READY)
    show = Show.objects.create(key="revue-2027", title="Revue 2027", current=p)
    p.show = show
    p.save()
    Song.objects.create(package=p, key="rosanna", title="Rosanna", path="x")
    return show


def test_mijn_gegevens_shows_what_is_kept(api_client, with_show):
    put(api_client, SONG, "{}")
    put(api_client, "maatwerk/basis/revue-2027/rosanna", "fp")
    put(api_client, "maatwerk/basis/revue-2027/africa", "fp")  # a base fingerprint alone is no own copy
    put(api_client, "maatwerk/song/oude-show/hey-jude", "{}")
    put(api_client, "maatwerk/eq-presets/Warme bas.json", "{}")
    put(api_client, "maatwerk/keymap.toml", "")
    put(api_client, "maatwerk/oefenen.json", "{}")
    page = api_client.get("/mijn-gegevens/").content.decode()
    for text in ("Lotte De Smet", "lotte@vtk.be", "Binnen via</dt><dd>een werkgroep", "Revue 2027", "Rosanna", "oude-show",
                 "hey-jude", "Warme bas", "Eigen sneltoetsen: ja", "Laatste nummer en scherm: nee",
                 "het aantal keer): ja",
                 "Download alles"):
        assert text in page, text
    assert "Shiften" not in page, "members do not know it"
    assert "africa" not in page


def test_download_alles(api_client, lotte):
    put(api_client, SONG, "één")
    r = api_client.get("/mijn-gegevens/download/")
    assert r["Content-Disposition"].startswith("attachment;")
    data = json.loads(r.content)
    assert data["account"]["email"] == "lotte@vtk.be" and data["account"]["voornaam"] == "Lotte"
    assert data["items"] == [{"key": SONG, "versie": 1, "gewijzigd": data["items"][0]["gewijzigd"], "tekst": "één"}]


def test_mijn_gegevens_and_the_download_name_the_werkgroep_never_shiften(client, make_user, muziek):
    # Review 0.7.0: the download said "Werkgroep in Shiften", the page the slug ("werkgroep muziek").
    u = make_user("lotte@vtk.be", first_name="Lotte", access_via=User.Via.SHIFTEN, access_werkgroep="muziek")
    client.force_login(u)
    page = client.get("/mijn-gegevens/").content.decode()
    assert "Binnen via</dt><dd>werkgroep Muziek</dd>" in page and "Shiften" not in page
    data = json.loads(client.get("/mijn-gegevens/download/").content)
    assert data["account"]["toegang_via"] == "werkgroep Muziek"
    u.access_werkgroep = "weg"  # a werkgroep Beheer removed since: its slug
    u.save()
    assert json.loads(client.get("/mijn-gegevens/download/").content)["account"]["toegang_via"] == "werkgroep weg"


def test_wipe_needs_the_confirmation_and_keeps_the_account(api_client, lotte):
    put(api_client, SONG, "x")
    put(api_client, "maatwerk/keymap.toml", "k")
    assert api_client.post("/mijn-gegevens/wissen/").status_code == 403  # CSRF
    r = api_client.post("/mijn-gegevens/wissen/", {"csrfmiddlewaretoken": api_client.csrf})
    assert r.status_code == 302 and Item.objects.count() == 2  # not confirmed
    api_client.post("/mijn-gegevens/wissen/", {"csrfmiddlewaretoken": api_client.csrf, "bevestig": "ja"})
    assert Item.objects.count() == 0
    lotte.refresh_from_db()
    assert lotte.data_generation != api_client.gen
    me = api_client.get("/api/ik").json()  # still logged in, with the new generation
    assert me["generatie"] == lotte.data_generation
    r = put(api_client, SONG, "uit een oude tab", version=1)
    assert r.status_code == 409 and r.json() == {"generatie": lotte.data_generation, "versie": None, "tekst": None}
    assert AuditLog.objects.filter(action="eigen", text__contains="wiste").exists()


def test_remove_the_account(api_client, lotte, make_user):
    from accounts.models import MemberSession

    put(api_client, SONG, "x")
    other_device = Client()
    other_device.force_login(lotte)
    other = make_user("jan@vtk.be")
    Item.objects.create(user=other, key=SONG, text="van Jan", size=7, updated=lotte.date_joined)
    r = api_client.post("/mijn-gegevens/account-verwijderen/", {"csrfmiddlewaretoken": api_client.csrf})
    assert r.status_code == 302 and User.objects.filter(pk=lotte.pk).exists()  # not confirmed
    r = api_client.post("/mijn-gegevens/account-verwijderen/",
                        {"csrfmiddlewaretoken": api_client.csrf, "bevestig": "ja"}, follow=True)
    assert r.status_code == 200 and "zijn verwijderd" in r.content.decode()  # the privacy page, with the message
    assert not User.objects.filter(pk=lotte.pk).exists()
    assert not MemberSession.objects.filter(member_id=lotte.pk).exists()
    assert list(Item.objects.values_list("text", flat=True)) == ["van Jan"]
    assert api_client.get("/api/ik").status_code == 401
    assert other_device.get("/api/ik").status_code == 401
    # The Logboek keeps the name.
    line = AuditLog.objects.filter(action="eigen").first()
    assert line.actor is None and line.actor_name == "Lotte De Smet" and "verwijderde" in line.text


def test_a_beheerder_cannot_remove_their_own_account(beheerder):
    c = Client()
    c.force_login(beheerder)
    page = c.get("/mijn-gegevens/").content.decode()
    assert "andere beheerder" in page and "Verwijder mijn account</button>" not in page
    r = c.post("/mijn-gegevens/account-verwijderen/", {"bevestig": "ja"}, follow=True)
    assert User.objects.filter(pk=beheerder.pk).exists()
    assert "andere beheerder" in r.content.decode()


def test_the_logboek_stays_readable_after_a_removal(beheer_client, make_user):
    from core.models import audit

    jan = make_user("jan@vtk.be", first_name="Jan", last_name="Peeters")
    audit(jan, "ingelogd", "Ingelogd met Google.")
    jan.delete()
    page = beheer_client.get("/beheer/logboek/").content.decode()
    assert "Jan Peeters" in page


# --- Privacy ---------------------------------------------------------------------------------------------------


def test_privacy_is_public_and_linked(client, db, lotte):
    r = client.get("/privacy/")
    assert r.status_code == 200
    text = r.content.decode()
    for part in ("Google-id", "ledenlijst van de", "Crashmeldingen", "Serverlogs", "14 dagen", "Mijn gegevens", "Meldingen",
                 "Statistieken", "90 dagen", "Een jaar", "nummers die je opende", "?debug=1", "30 dagen",
                 "niet in \"Download alles\"", "na het verwijderen van je account", "op die schermafbeelding"):
        assert part in text, part
    assert "Shiften" not in text, "members do not know it"
    client.force_login(lotte)
    page = client.get("/mijn-gegevens/").content.decode()
    assert 'href="/privacy/"' in page
    assert 'href="/mijn-gegevens/"' in client.get("/privacy/").content.decode()
