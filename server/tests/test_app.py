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
