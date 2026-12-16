"""Beheer → Versie: the app asks for an update with an empty file in UPDATE_DIR/request/, deploy/update.sh on the
server does it and answers in UPDATE_DIR/status/ (core.updates); which releases there are comes from GitHub's API
(faked here)."""

import datetime as dt
import json
import os
from pathlib import Path

import pytest
import requests
from django.test import Client
from django.utils import timezone

from core import updates
from core.models import AuditLog
from library.models import Package

from .conftest import FakeResponse

COMMIT = "a" * 40


def release(v, draft=False, web=True, body="- Iets nieuws", **extra):
    assets = [{"name": f"maatwerk-{v}-linux-x86_64.tar.gz"}]
    if web:
        assets.append({"name": f"maatwerk-web-{v}.tar.gz"})
    return {"tag_name": f"v{v}", "name": f"Maatwerk v{v}", "draft": draft, "prerelease": False, "body": body,
            "published_at": "2026-12-15T10:00:00Z", "html_url": f"https://github.com/VTKRevue/maatwerk/releases/tag/v{v}",
            "assets": assets, **extra}


@pytest.fixture
def github(monkeypatch):
    """What GitHub answers: set `.answer` (a list of releases, a FakeResponse, or an exception to raise)."""

    class GitHub:
        answer = [release("0.7.3", body="- Beheer → Versie\n- Sneller uitpakken"), release("0.7.2"), release("0.7.1")]
        calls = 0

        def get(self):
            self.calls += 1
            if isinstance(self.answer, Exception):
                raise self.answer
            return self.answer if isinstance(self.answer, FakeResponse) else FakeResponse(self.answer)

    gh = GitHub()
    monkeypatch.setattr(updates, "_get", gh.get)
    return gh


@pytest.fixture
def running(settings, tmp_path, db):
    """This server runs 0.7.1, built by update.sh from COMMIT."""
    web = tmp_path / "web"
    web.mkdir()
    (web / "version.json").write_text(json.dumps({"version": "0.7.1"}))
    settings.WEB_DIR, settings.GIT_COMMIT = web, COMMIT
    return web


@pytest.fixture
def folder(settings):
    """UPDATE_DIR/status/: where the server answers (read only for the app)."""
    path = settings.UPDATE_DIR / "status"
    path.mkdir(parents=True)
    return path


@pytest.fixture
def asked(settings, folder):
    """UPDATE_DIR/request/: where the app asks."""
    path = settings.UPDATE_DIR / "request"
    path.mkdir()
    return path


def write(path: Path, text: str, ago=dt.timedelta(0)):
    """Writes like the server does, `ago` before now (the app reads a request's age from its file time)."""
    path.write_text(text)
    at = (timezone.now() - ago).timestamp()
    os.utime(path, (at, at))


def iso(ago: dt.timedelta) -> str:
    return (timezone.now() - ago).isoformat(timespec="seconds")


# --- GitHub's list of releases ---------------------------------------------------------------------------------------

def test_the_releases_newest_first_only_published_ones(github):
    github.answer = [release("0.7.1"), release("0.10.0"), release("0.9.0", draft=True), release("0.8.0", web=False),
                     {**release("0.7.5"), "tag_name": "v0.7.5-rc1"}, {**release("0.7.6"), "tag_name": "v0.7.6\n"},
                     "rommel", {"tag_name": 7}, {**release("0.7.4"), "assets": "geen lijst"}]
    found, error = updates.releases()
    assert error == "" and [r.tag for r in found] == ["v0.10.0", "v0.7.1"]
    assert found[0].name == "Maatwerk v0.10.0" and found[0].text == "- Iets nieuws"
    assert found[0].published == dt.datetime(2026, 12, 15, 10, tzinfo=dt.UTC)


@pytest.mark.parametrize("answer, why", [
    (requests.Timeout("traag"), "GitHub niet bereikbaar (Timeout)"),
    (requests.ConnectionError("weg"), "GitHub niet bereikbaar (ConnectionError)"),
    (FakeResponse(b"<html>"), "onverwacht antwoord van GitHub"),
    (FakeResponse({"message": "?"}), "onverwacht antwoord van GitHub"),
    (FakeResponse({"message": "API rate limit exceeded"}, 403), "antwoord 403 van GitHub"),
])
def test_github_that_cannot_tell_says_so(github, answer, why):
    github.answer = answer
    assert updates.releases() == (None, why)


def test_github_is_asked_once_in_a_while(github, monkeypatch):
    clock = [1000.0]
    monkeypatch.setattr(updates.time, "monotonic", lambda: clock[0])
    updates.releases()
    updates.releases()
    assert github.calls == 1
    clock[0] += updates.CACHE_S
    updates.releases()
    assert github.calls == 2
    # A failure is asked again sooner, and polling never asks.
    github.answer = requests.Timeout()
    clock[0] += updates.CACHE_S
    assert updates.releases()[0] is None and github.calls == 3
    clock[0] += updates.FAILED_CACHE_S
    assert updates.releases(fetch=False)[0] is None and github.calls == 3
    github.answer = [release("0.7.2")]
    assert [r.tag for r in updates.releases()[0]] == ["v0.7.2"] and github.calls == 4


@pytest.mark.parametrize("code", [403, 429])
def test_github_says_too_many_requests_then_it_waits_the_full_time(github, monkeypatch, code):
    clock = [1000.0]
    monkeypatch.setattr(updates.time, "monotonic", lambda: clock[0])
    github.answer = FakeResponse({"message": "API rate limit exceeded"}, code)
    assert updates.releases() == (None, f"antwoord {code} van GitHub")
    clock[0] += updates.CACHE_S - 1  # well past FAILED_CACHE_S
    assert updates.releases() == (None, f"antwoord {code} van GitHub") and github.calls == 1
    clock[0] += 1
    github.answer = [release("0.7.2")]
    assert [r.tag for r in updates.releases()[0]] == ["v0.7.2"] and github.calls == 2


# --- What the page shows -----------------------------------------------------------------------------------------------

def test_what_runs_and_what_is_newer(beheer_client, github, running):
    s = updates.status()
    assert s.tag == "v0.7.1" and s.current.tag == "v0.7.1" and s.latest.tag == "v0.7.3"
    assert [r.tag for r in s.newer] == ["v0.7.3", "v0.7.2"] and s.target.tag == "v0.7.3"
    page = beheer_client.get("/beheer/versie/").content.decode()
    assert "v0.7.1" in page and "commit aaaaaaa" in page
    assert "- Beheer → Versie\n- Sneller uitpakken" in page and "Maatwerk v0.7.2" in page
    assert "Bijwerken naar v0.7.3</button>" in page and "Bijwerken naar v0.7.2" not in page

    github.answer = [release("0.7.1")]
    updates.forget()
    page = beheer_client.get("/beheer/versie/").content.decode()
    assert "Je draait de nieuwste versie." in page and "Bijwerken naar" not in page


def test_a_build_without_version_offers_the_newest(github, running):
    (running / "version.json").unlink()
    s = updates.status()
    assert s.tag == "" and s.newer is None and s.target.tag == "v0.7.3"


def test_github_down_does_not_break_beheer(beheer_client, github, running):
    github.answer = requests.Timeout()
    page = beheer_client.get("/beheer/versie/")
    assert page.status_code == 200
    text = page.content.decode()
    assert "kon niet nakijken" in text and "Bijwerken naar" not in text and "v0.7.1" in text
    assert beheer_client.get("/beheer/pakketten/").status_code == 200


@pytest.mark.parametrize("files, state, busy, waiting", [
    ({}, None, False, False),
    ({"status": "state=busy\nstarted={recent}\ntag=v0.7.3\n"}, "busy", True, True),
    ({"status": "state=done\nstarted={recent}\nfinished={now}\ntag=v0.7.3\n"}, "done", False, False),
    ({"status": "state=failed\nstarted={recent}\nfinished={now}\ntag=v0.7.3\n"}, "failed", False, False),
    ({"status": "state=busy\nstarted={old}\ntag=v0.7.3\n"}, "stopped", False, False),
    ({"status": "state=raar\n"}, None, False, False),
])
def test_the_last_run(folder, running, files, state, busy, waiting):
    moments = {"recent": iso(dt.timedelta(minutes=2)), "now": iso(dt.timedelta(0)),
               "old": iso(updates.STOPPED + dt.timedelta(minutes=1))}
    for name, text in files.items():
        write(folder / name, text.format(**moments))
    write(folder / "update.log", "\n".join(f"regel {i}" for i in range(200)))
    s = updates.status(fetch=False)
    assert (s.run.state if s.run else None) == state
    assert s.busy == busy and s.waiting == waiting
    if s.run:
        assert s.run.tag == "v0.7.3"
        assert s.run.log.splitlines() == [f"regel {i}" for i in range(200 - updates.LOG_LINES, 200)]


def test_the_run_on_the_page(beheer_client, github, running, folder):
    write(folder / "status", f"state=failed\nstarted={iso(dt.timedelta(minutes=3))}\nfinished={iso(dt.timedelta(minutes=1))}\ntag=v0.7.3\n")
    write(folder / "update.log", "$ git checkout v0.7.3\nMaatwerk v0.7.3 start niet gezond: terug naar v0.7.1.\n")
    page = beheer_client.get("/beheer/versie/").content.decode()
    assert "Bijwerken mislukt (v0.7.3)" in page and "2 min 0 s" in page and "start niet gezond" in page
    assert "data-poll" not in page and "Bijwerken naar v0.7.3</button>" in page  # it can be tried again

    write(folder / "status", f"state=busy\nstarted={iso(dt.timedelta(minutes=1))}\ntag=v0.7.3\n")
    page = beheer_client.get("/beheer/versie/").content.decode()
    assert "Bezig (v0.7.3)" in page and 'data-poll="/beheer/versie/status/"' in page
    assert "Bijwerken naar v0.7.3</button>" not in page


def test_asked_then_no_answer_then_withdrawn(beheer_client, github, running, asked):
    write(asked / updates.REQUEST, "")
    s = updates.status()
    assert s.busy and s.waiting and not s.no_answer and s.asked_tag == "v0.7.3"
    page = beheer_client.get("/beheer/versie/").content.decode()
    assert "Bijwerken naar v0.7.3 gevraagd om" in page and "data-poll" in page

    write(asked / updates.REQUEST, "", ago=dt.timedelta(minutes=2))  # nothing on the server picks it up
    page = beheer_client.get("/beheer/versie/").content.decode()
    assert "Geen antwoord van de server." in page and "Bijwerken naar v0.7.3 werd gevraagd" in page
    assert "data-poll" not in page
    assert beheer_client.post("/beheer/versie/intrekken/").status_code == 302
    assert os.listdir(asked) == []
    assert AuditLog.objects.filter(action="bijwerken", text__contains="ingetrokken").exists()


def test_withdraw_only_without_answer(beheer_client, github, running, asked):
    write(asked / updates.REQUEST, "")
    beheer_client.post("/beheer/versie/intrekken/")
    assert os.listdir(asked) == [updates.REQUEST]


def test_withdrawing_empties_the_request_folder_without_following_links(beheer_client, github, running, asked,
                                                                        tmp_path):
    """Whatever lies in request/ (the server only looks whether it is empty): all of it goes, a link itself only."""
    elsewhere = tmp_path / "elders"
    elsewhere.mkdir()
    (elsewhere / "blijft").write_text("x")
    (asked / "map").mkdir()
    (asked / "map" / "iets").write_text("x")
    (asked / "link").symlink_to(elsewhere)
    write(asked / updates.REQUEST, "", ago=dt.timedelta(minutes=2))
    assert updates.status().no_answer
    assert beheer_client.post("/beheer/versie/intrekken/").status_code == 302
    assert os.listdir(asked) == [] and os.listdir(elsewhere) == ["blijft"]


def test_the_oldest_request_counts_and_links_are_not_followed(running, asked, tmp_path):
    (asked / "link").symlink_to(tmp_path / "nergens")  # dangling: only lstat can tell its time
    os.utime(asked / "link", (1000, 1000), follow_symlinks=False)
    write(asked / updates.REQUEST, "")
    assert updates.status(fetch=False).asked_at == dt.datetime.fromtimestamp(1000, tz=dt.UTC)


def test_the_key_does_not_depend_on_what_github_said(beheer_client, github, running, asked):
    """Each gunicorn worker has its own cache of GitHub's answer: the polled key must be the same in all of them,
    else the page reloads for nothing."""
    write(asked / updates.REQUEST, "")
    page = beheer_client.get("/beheer/versie/").content.decode()
    updates.forget()  # another process, which has not asked GitHub yet
    polled = beheer_client.get("/beheer/versie/status/").json()
    assert polled["waiting"] and f'data-key="{polled["key"]}"' in page


def test_the_page_polls_a_key_that_changes(beheer_client, github, running, folder, settings):
    write(folder / "status", f"state=busy\nstarted={iso(dt.timedelta(minutes=1))}\ntag=v0.7.3\n")
    calls = github.calls
    busy = beheer_client.get("/beheer/versie/status/").json()
    assert busy["waiting"] and github.calls == calls  # polling never asks GitHub
    (running / "version.json").write_text(json.dumps({"version": "0.7.3"}))  # the new version answers
    assert beheer_client.get("/beheer/versie/status/").json()["key"] != busy["key"]


# --- The notice on Beheer's start page -------------------------------------------------------------------------------

def test_the_start_page_says_when_a_newer_version_exists(beheer_client, github, running):
    page = beheer_client.get("/beheer/pakketten/").content.decode()
    assert "Nieuwe versie v0.7.3 beschikbaar" in page

    (running / "version.json").write_text(json.dumps({"version": "0.7.3"}))
    assert "Nieuwe versie" not in beheer_client.get("/beheer/pakketten/").content.decode()

    github.answer = requests.Timeout()
    updates.forget()
    (running / "version.json").write_text(json.dumps({"version": "0.7.1"}))
    page = beheer_client.get("/beheer/pakketten/")
    assert page.status_code == 200 and "Nieuwe versie" not in page.content.decode()


# --- Asking ----------------------------------------------------------------------------------------------------------

def test_bijwerken_asks_for_the_newest_once(beheer_client, github, running, asked, folder):
    assert beheer_client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.3"}).status_code == 302
    assert os.listdir(asked) == [updates.REQUEST] and (asked / updates.REQUEST).read_bytes() == b""  # it says nothing
    assert os.listdir(folder) == []  # the app never writes where the server answers
    page = beheer_client.get("/beheer/versie/").content.decode()
    assert "Bijwerken naar v0.7.3 gevraagd om" in page and "data-poll" in page
    beheer_client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.3"})
    assert list(AuditLog.objects.filter(action="bijwerken").values_list("text", flat=True)) == [
        "Bijwerken naar v0.7.3 gevraagd."]


def test_the_request_is_made_exclusively(github, running, asked, tmp_path, monkeypatch):
    """Someone was first between the check and the request, or a link lies there: never written through."""
    target = tmp_path / "doel"
    (asked / updates.REQUEST).symlink_to(target)
    monkeypatch.setattr(updates, "_asked", lambda: None)  # it looked empty a moment ago
    assert updates.ask_update(None, "v0.7.3") == "Er loopt al een update."
    assert not target.exists() and (asked / updates.REQUEST).is_symlink()
    (asked / updates.REQUEST).unlink()
    (asked / updates.REQUEST).write_text("")
    assert updates.ask_update(None, "v0.7.3") == "Er loopt al een update."


@pytest.mark.parametrize("tag", ["v0.7.2", "v0.7.1", "v9.9.9", "v0.7.3\nrm -rf /", "../v0.7.3", "", "0.7.3"])
def test_bijwerken_only_to_the_newest_release(beheer_client, github, running, asked, tag):
    r = beheer_client.post("/beheer/versie/bijwerken/", {"tag": tag}, follow=True)
    assert os.listdir(asked) == []
    assert "Die versie kan niet (meer)" in r.content.decode()


def test_bijwerken_not_when_nothing_is_newer(beheer_client, github, running, asked):
    github.answer = [release("0.7.1")]
    beheer_client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.1"})
    assert os.listdir(asked) == []


def test_bijwerken_not_while_busy(beheer_client, github, running, folder, asked):
    write(folder / "status", f"state=busy\nstarted={iso(dt.timedelta(minutes=1))}\ntag=v0.7.2\n")
    r = beheer_client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.3"}, follow=True)
    assert os.listdir(asked) == [] and "Er loopt al een update." in r.content.decode()


@pytest.mark.parametrize("state", [Package.Status.WAITING, Package.Status.BUSY])
def test_bijwerken_not_while_a_package_is_processed(beheer_client, github, running, asked, state):
    Package.objects.create(name="r.maatwerkpakket", status=state)
    page = beheer_client.get("/beheer/versie/").content.decode()
    assert "<button class=\"primary\" disabled>Bijwerken naar v0.7.3</button>" in page
    r = beheer_client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.3"}, follow=True)
    assert os.listdir(asked) == [] and "Er wordt nog een pakket verwerkt" in r.content.decode()

    Package.objects.update(status=Package.Status.READY)
    beheer_client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.3"})
    assert os.listdir(asked) == [updates.REQUEST]


def test_a_folder_that_is_not_ours_says_so(beheer_client, github, running, asked):
    asked.chmod(0o500)
    try:
        r = beheer_client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.3"}, follow=True)
    finally:
        asked.chmod(0o700)
    assert "kan niet schrijven in /update/request" in r.content.decode() and os.listdir(asked) == []


def test_without_the_mounted_folders_it_says_so(beheer_client, github, running, settings):
    """Not mounted (install-updater.sh not run): the app makes nothing itself, which no one on the server would see."""
    r = beheer_client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.3"}, follow=True)
    assert "kan niet schrijven in /update/request" in r.content.decode()
    assert not settings.UPDATE_DIR.exists() and updates.status().run is None


def test_the_answer_is_read_from_update_dir_status_only(running, asked, folder, settings):
    """Not from request/ (the app's own), nor from 0.7.2's data/update/."""
    line = f"state=failed\nstarted={iso(dt.timedelta(minutes=3))}\nfinished={iso(dt.timedelta(0))}\ntag=v0.7.3\n"
    (settings.DATA_DIR / "update").mkdir()
    for elsewhere in (asked, settings.DATA_DIR / "update"):
        write(elsewhere / "status", line)
        write(elsewhere / "update.log", "elders")
    assert updates.status(fetch=False).run is None
    write(folder / "status", line)
    write(folder / "update.log", "hier")
    run = updates.status(fetch=False).run
    assert run.state == "failed" and run.log == "hier"


# --- Who ---------------------------------------------------------------------------------------------------------------

URLS = ["/beheer/versie/", "/beheer/versie/status/"]
POSTS = ["/beheer/versie/bijwerken/", "/beheer/versie/intrekken/"]


def test_versie_is_for_beheerders_only(client, make_user, github, running, asked):
    write(asked / updates.REQUEST, "", ago=dt.timedelta(minutes=5))
    for url in URLS + POSTS:  # not logged in: to the login
        r = client.post(url, {"tag": "v0.7.3"}) if url in POSTS else client.get(url)
        assert r.status_code == 302 and r["Location"].startswith("/login/"), url
    client.force_login(make_user("lotte@vtk.be"))
    for url in URLS:
        assert client.get(url).status_code == 403, url
    for url in POSTS:
        assert client.post(url, {"tag": "v0.7.3"}).status_code == 403, url
    assert "Versie</a>" not in client.get("/mijn-gegevens/").content.decode()
    assert os.listdir(asked) == [updates.REQUEST] and not AuditLog.objects.filter(action="bijwerken").exists()


def test_bijwerken_needs_the_csrf_token(beheerder, github, running, asked):
    client = Client(enforce_csrf_checks=True)
    client.force_login(beheerder)
    assert client.post("/beheer/versie/bijwerken/", {"tag": "v0.7.3"}).status_code == 403
    assert os.listdir(asked) == []
    page = client.get("/beheer/versie/").content.decode()
    assert 'name="csrfmiddlewaretoken"' in page


def test_get_does_not_ask(beheer_client, github, running, asked):
    assert beheer_client.get("/beheer/versie/bijwerken/", {"tag": "v0.7.3"}).status_code == 405
    assert os.listdir(asked) == []
