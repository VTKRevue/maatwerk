"""The browser version's page and files, the login and the headers it needs."""

import pytest


@pytest.fixture
def web(settings, tmp_path):
    d = tmp_path / "web"
    d.mkdir()
    (d / "index.html").write_text("<!DOCTYPE html><html><head><title>Maatwerk</title></head><body></body></html>")
    (d / "mw_web.js").write_text("export default 1;")
    (d / "mw_web_bg.wasm").write_bytes(b"\0asm")
    (d / "engine-test.html").write_text("test")
    settings.WEB_DIR = d
    return d


def test_anonymous_goes_to_the_login(client, db, web):
    r = client.get("/")
    assert r.status_code == 302 and r["Location"].startswith("/login/")
    assert client.get("/data/index.json").status_code == 401
    assert client.get("/mw_web.js").status_code == 302
    login = client.get("/login/")
    assert login.status_code == 200 and "Inloggen met je VTK-account" not in login.content.decode()  # no client id
    assert client.get("/healthz").content == b"ok"


def test_the_page_and_its_files_are_cross_origin_isolated(client, make_user, web):
    client.force_login(make_user())
    page = client.get("/")
    assert page.status_code == 200 and '<base href="/">' in page.content.decode()
    css = client.get("/static/css/maatwerk.css")
    assert css.status_code == 200
    for r in (page, client.get("/mw_web.js"), client.get("/login/"), css):
        assert r["Cross-Origin-Opener-Policy"] == "same-origin"
        assert r["Cross-Origin-Embedder-Policy"] == "require-corp"
    wasm = client.get("/mw_web_bg.wasm")
    assert wasm["Content-Type"] == "application/wasm" and wasm["Cache-Control"] == "no-cache"
    again = client.get("/mw_web_bg.wasm", HTTP_IF_NONE_MATCH=wasm["ETag"])
    assert again.status_code == 304
    assert client.get("/engine-test.html").status_code == 404
    assert client.get("/index.html").status_code == 404


def test_the_help_page_and_its_pictures(client, make_user, web):
    """help/ (web extras phase E): its index and flat files; nothing outside the folder, nothing hidden."""
    (web / "help").mkdir()
    (web / "help" / "index.html").write_text("<!DOCTYPE html><title>hulp</title>")
    (web / "help" / "scherm.webp").write_bytes(b"RIFF\0\0\0\0WEBP")
    (web / "help" / ".verborgen.txt").write_text("nee")
    (web / "help" / "sub").mkdir()
    (web / "help" / "sub" / "x.webp").write_bytes(b"x")
    (web.parent / "geheim.txt").write_text("nee")
    assert client.get("/help/").status_code == 302  # the login first
    client.force_login(make_user())
    page = client.get("/help/")
    assert page.status_code == 200 and page["Content-Type"].startswith("text/html")
    assert page["Content-Length"] == str(len("<!DOCTYPE html><title>hulp</title>"))
    assert page["Cross-Origin-Embedder-Policy"] == "require-corp"
    shot = client.get("/help/scherm.webp")
    assert shot.status_code == 200 and shot["Content-Type"] == "image/webp" and shot["Cache-Control"] == "no-cache"
    assert client.get("/help").status_code == 301
    for bad in ("/help/.verborgen.txt", "/help/sub/x.webp", "/help/../geheim.txt", "/help/..%2Fgeheim.txt",
                "/help/%2E%2E/geheim.txt", "/help/geen.webp", "/help/index"):
        assert client.get(bad).status_code == 404, bad


def test_the_service_worker_and_the_app_shell_list_are_served(client, make_user, web):
    """Web extras phase F (web/site/sw.js): the service worker comes from the bundle like the other files (a JS type,
    the scope of the app's folder, behind the login), and so does version.json with the shell's files."""
    (web / "sw.js").write_text("'use strict';")
    (web / "version.json").write_text('{"version": "0.6.0", "build": "abc", "files": ["./", "main.js"]}')
    assert client.get("/sw.js").status_code == 302
    client.force_login(make_user())
    sw = client.get("/sw.js")
    assert sw.status_code == 200 and sw["Content-Type"] == "text/javascript" and sw["Cache-Control"] == "no-cache"
    assert sw["Cross-Origin-Embedder-Policy"] == "require-corp"
    v = client.get("/version.json")
    assert v.status_code == 200 and v["Content-Type"] == "application/json" and v["Cache-Control"] == "no-cache"
    assert client.get("/api/ik").json()["versie"] == "0.6.0"


def test_every_page_has_the_maatwerk_icon_behind_maatwerk_and_offline(client, make_user, web, settings):
    """The user (part 3): the tab showed the Revue site's icon (a page without one gets the site's /favicon.ico).
    The app's page, the help page and the server's pages (the login too, before anyone is in) name the logo next to
    the app's page, so under /maatwerk/; it is in the offline shell (version.json) and in the bundle."""
    import re
    import shutil
    from pathlib import Path

    repo = Path(__file__).resolve().parents[2]
    assert (repo / "web/site/favicon.svg").read_bytes() == (repo / "assets/be.revue.Maatwerk.svg").read_bytes()
    assert (repo / "web/site/favicon.png").read_bytes()[:8] == b"\x89PNG\r\n\x1a\n"
    for page, up in (("web/site/index.html", ""), ("web/site/help/index.html", "../")):
        html = (repo / page).read_text()
        for link in (f'<link rel="icon" href="{up}favicon.svg" type="image/svg+xml">',
                     f'<link rel="icon" href="{up}favicon.png" type="image/png" sizes="180x180">',
                     f'<link rel="apple-touch-icon" href="{up}favicon.png">'):
            assert link in html, (page, link)
    build = (repo / "scripts/web-build.sh").read_text()
    for listed in (r"^shell=\(([^)]*)\)", r"^  files=\(([^)]*)\)"):
        assert {"favicon.svg", "favicon.png"} <= set(re.search(listed, build, re.M).group(1).split()), listed

    for name in ("favicon.svg", "favicon.png"):
        shutil.copy(repo / "web/site" / name, web / name)
    from django.urls import set_script_prefix

    set_script_prefix("/maatwerk/")  # as the WSGI handler does with FORCE_SCRIPT_NAME (the test client does not)
    try:
        for path in ("/login/", "/privacy/"):
            page = client.get(path).content.decode()
            assert 'rel="icon" href="/maatwerk/favicon.svg"' in page and 'href="/maatwerk/favicon.png"' in page, path
        svg = client.get("/favicon.svg")
        assert svg.status_code == 200 and svg["Content-Type"] == "image/svg+xml"
        assert client.get("/favicon.png")["Content-Type"] == "image/png"
        client.force_login(make_user())
        page = client.get("/mijn-gegevens/").content.decode()
        assert 'rel="icon" href="/maatwerk/favicon.svg"' in page
    finally:
        set_script_prefix("/")


def test_without_a_web_bundle_the_page_says_so(client, make_user, settings, tmp_path):
    settings.WEB_DIR = tmp_path / "leeg"
    client.force_login(make_user())
    r = client.get("/")
    assert r.status_code == 503 and "niet geïnstalleerd" in r.content.decode()


def test_index_without_shows(client, make_user, web):
    client.force_login(make_user())
    assert client.get("/data/index.json").json() == {"format": "maatwerk-web-index", "version": 1, "shows": []}


def test_beheer_without_its_slash_is_redirected(beheer_client, web):
    r = beheer_client.get("/beheer")
    assert r.status_code == 301 and r["Location"] == "/beheer/"
    assert beheer_client.get("/beheer/", follow=True).status_code == 200


def test_no_model_change_without_its_migration(db):
    """revue-login's abstract tables included: a new tag of it with a new field needs a migration here."""
    import io

    from django.core.management import call_command

    out = io.StringIO()
    call_command("makemigrations", "--check", "--dry-run", stdout=out)  # exits (SystemExit) when one is missing


# --- The pages before you are in (templates/entrance.html; web-d.md) --------------------------------------------


@pytest.fixture
def google(settings):
    providers = {**settings.SOCIALACCOUNT_PROVIDERS}
    providers["google"] = {**providers["google"], "APPS": [{"client_id": "x", "secret": "y", "key": ""}]}
    settings.SOCIALACCOUNT_PROVIDERS = providers


def with_message(client, text):
    """A message on the next page, as revue_login's refusal leaves it (messages' cookie)."""
    from django.contrib.messages.storage.base import Message
    from django.contrib.messages.storage.cookie import CookieStorage
    from django.test import RequestFactory

    client.cookies["messages"] = CookieStorage(RequestFactory().get("/"))._encode([Message(40, text)])


def test_the_login_page_is_the_logo_and_one_button(client, db, google, settings):
    settings.DEV_LOGIN = False
    page = client.get("/login/?next=/%3Fnummer%3Drosanna%26maat%3D63").content.decode()
    for text in ("img/maatwerk.svg", "Maatwerk", "Inloggen met Google",
                 "Met je VTK-account",
                 "img/revue.svg", 'name="next" value="/?nummer=rosanna&amp;maat=63"'):
        assert text in page, text
    assert page.count("<button") == 1 and "Ontwikkelaar" not in page and "refusal" not in page
    assert "/privacy/" not in page and "Shiften" not in page and "entrance-tagline" not in page


def test_a_refusal_shows_why_and_offers_to_try_again(client, db, google):
    with_message(client, "lotte@vtk.be heeft geen toegang tot Maatwerk: het is voor de werkgroep Muziek.")
    page = client.get("/login/").content.decode()
    assert 'class="refusal" role="alert"' in page and "werkgroep Muziek" in page
    assert "Opnieuw inloggen" in page and "Inloggen met Google" not in page


def test_googles_own_pages_look_the_same(client, db):
    for path, text in (("/accounts/3rdparty/login/cancelled/", "afgebroken"),
                       ("/accounts/3rdparty/login/error/", "niet gelukt")):
        page = client.get(path).content.decode()
        assert text in page and "img/maatwerk.svg" in page and "Opnieuw inloggen" in page, path


def test_beheer_says_it_is_for_beheerders(client, make_user):
    client.force_login(make_user())
    r = client.get("/beheer/pakketten/")
    assert r.status_code == 403 and "enkel voor de beheerders" in r.content.decode()
