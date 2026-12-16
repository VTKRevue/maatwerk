"""The top bar of the server's pages (DESIGN "Changes after 0.7.3: one top bar"): templates/_bar.html with the CSS,
the script and the font of the web bundle (web/site/bar.css, bar.js, inter-latin.woff2), the same as the app's start
screen and the help page."""

import re
import shutil
from pathlib import Path

import pytest

from meldingen.models import Melding

REPO = Path(__file__).resolve().parents[2]
BEHEER = [("pakketten", "Pakketten", "/beheer/pakketten/"), ("toegang", "Toegang", "/beheer/toegang/"),
          ("logboek", "Logboek", "/beheer/logboek/"), ("status", "Status", "/beheer/status/"),
          ("statistieken", "Statistieken", "/beheer/statistieken/"), ("versie", "Versie", "/beheer/versie/")]


@pytest.fixture
def web(settings, tmp_path):
    """The bundle's bar files (and the logo) as the server serves them."""
    d = tmp_path / "web"
    d.mkdir()
    for name in ("bar.css", "bar.js", "inter-latin.woff2", "Inter-OFL.txt", "favicon.svg"):
        shutil.copy(REPO / "web/site" / name, d / name)
    settings.WEB_DIR = d
    return d


def bar(page: str) -> str:
    m = re.search(r'<header class="mwb[^"]*" id="mwb">.*?</header>', page, re.S)
    assert m, "no bar"
    return m.group(0)


def on(html: str) -> list[str]:
    """The texts of what is marked as the current page (items, rows) and of the marked dropdowns."""
    items = re.findall(r'<a class="mwb-item[^"]*\bon\b[^"]*"[^>]*>([^<]+)</a>', html)
    rows = re.findall(r'<a href="[^"]*" class="on"[^>]*>([^<]+)</a>', html)
    menus = re.findall(r'<details class="mwb-menu[^"]*\bon\b[^"]*">\s*<summary[^>]*aria-label="([^",]+)', html)
    return sorted(items + rows + [f"{m} ▾" for m in menus])


def test_a_members_bar(client, make_user, web):
    client.force_login(make_user(first_name="Lotte", last_name="De Smet"))
    page = client.get("/mijn-gegevens/").content.decode()
    b = bar(page)
    assert 'href="/bar.css"' in page and 'src="/bar.js"' in page
    assert 'class="mwb-brand" href="/"' in b and 'src="/favicon.svg"' in b
    # Meldingen ▾: report (to the app's dialog), the own meldingen; no Beheer.
    assert 'href="/?melden=probleem" data-melden="probleem">Probleem melden…<' in b
    assert 'href="/?melden=idee" data-melden="idee">Idee voorstellen…<' in b
    assert 'href="/mijn-gegevens/#meldingen">Mijn meldingen<' in b
    assert "Alle meldingen" not in b and "mwb-beheer" not in b and "Versie" not in b and "mwb-beheerder" not in b
    assert "mwb-chip" not in b
    # The right: Mijn gegevens (here the current page), the first name, Uitloggen.
    assert '<span class="mwb-name">Lotte</span>' in b and "De Smet" not in b
    assert re.search(r'<form class="mwb-logout" method="post" action="/logout/">.*csrfmiddlewaretoken.*Uitloggen', b, re.S)
    assert on(b) == ["Mijn gegevens"]
    # Another page (privacy): nothing marked, the same bar.
    b = bar(client.get("/privacy/").content.decode())
    assert on(b) == [] and 'data-melden="idee"' in b and '<span class="mwb-name">Lotte</span>' in b


def test_a_beheerders_bar_marks_the_current_page(beheer_client, beheerder, web):
    for tab, label, path in BEHEER:
        b = bar(beheer_client.get(path).content.decode())
        assert "mwb-beheerder" in b
        # Inline (from 1180 px) and folded in "Beheer ▾" (the CSS shows one of the two): Versie in both.
        for _, text, url in BEHEER:
            assert f'href="{url}"' in b and f">{text}</a>" in b
            assert b.count(f">{text}</a>") == 2, text
        assert on(b) == sorted([label, label, "Beheer ▾"]), (tab, on(b))
        assert 'aria-current="page">' + label in b
    # Meldingen: the dropdown and its row "Alle meldingen (Beheer)".
    b = bar(beheer_client.get("/beheer/meldingen/").content.decode())
    assert on(b) == ["Alle meldingen (Beheer)", "Meldingen ▾"]
    # One melding (its page has tab "meldingen" too).
    m = Melding.objects.create(kind="idee", user=beheerder, text="Een metronoom")
    b = bar(beheer_client.get(f"/beheer/meldingen/{m.pk}/").content.decode())
    assert on(b) == ["Alle meldingen (Beheer)", "Meldingen ▾"]
    # Mijn gegevens, privacy: no Beheer page marked.
    assert on(bar(beheer_client.get("/mijn-gegevens/").content.decode())) == ["Mijn gegevens"]
    assert on(bar(beheer_client.get("/privacy/").content.decode())) == []


def test_the_new_meldingen_count_on_the_button(beheer_client, make_user, web):
    lotte = make_user()
    for k in range(3):
        Melding.objects.create(kind="probleem", user=lotte, text=f"Iets {k}")
    b = bar(beheer_client.get("/beheer/pakketten/").content.decode())
    assert re.search(r'<summary class="mwb-item" aria-label="Meldingen, 3 nieuw">Meldingen<span class="mwb-chip">'
                     r'<span class="mwb-n-long">3 nieuw</span><span class="mwb-n-short">3</span></span>', b)
    # Seen: no count.
    beheer_client.get("/beheer/meldingen/")
    assert "mwb-chip" not in bar(beheer_client.get("/beheer/pakketten/").content.decode())


def test_before_anyone_is_in_the_logo_alone_and_the_files_are_public(client, db, web):
    page = client.get("/privacy/").content.decode()
    b = bar(page)
    assert "mwb-items" not in b and "Uitloggen" not in b and 'class="mwb-brand"' in b
    css = client.get("/bar.css")
    assert css.status_code == 200 and css["Content-Type"].startswith("text/css")
    assert 'url(inter-latin.woff2) format("woff2")' in (REPO / "web/site/bar.css").read_text()
    assert client.get("/bar.js")["Content-Type"] == "text/javascript"
    font = client.get("/inter-latin.woff2")
    assert font.status_code == 200 and font["Content-Type"] == "font/woff2"
    assert (REPO / "web/site/inter-latin.woff2").read_bytes()[:4] == b"wOF2"
    # The login page has no bar (its own calm column) but links the CSS like every page.
    login = client.get("/login/").content.decode()
    assert 'id="mwb"' not in login
    # Only those files, by their exact path: the rest of the bundle (and lookalikes) still asks for a login.
    for name in ("index.html", "main.js", "Inter-OFL.txt", "bar.css.map", "favicon.svg2"):
        (web / name).write_text("x")
        r = client.get("/" + name)
        assert r.status_code == 302 and r["Location"].startswith("/login/"), name


def test_the_bar_files_are_in_the_bundle_and_the_offline_shell():
    build = (REPO / "scripts/web-build.sh").read_text()
    shell = set(re.search(r"^shell=\(([^)]*)\)", build, re.M).group(1).split())
    files = set(re.search(r"^  files=\(([^)]*)\)", build, re.M).group(1).split())
    assert {"bar.css", "bar.js", "inter-latin.woff2"} <= shell
    assert {"bar.css", "bar.js", "inter-latin.woff2", "Inter-OFL.txt"} <= files
    # The font's licence next to it, and the help page uses the same files.
    assert "SIL Open Font License" in (REPO / "web/site/Inter-OFL.txt").read_text()
    help_page = (REPO / "web/site/help/index.html").read_text()
    assert '<link rel="stylesheet" href="../bar.css">' in help_page and '<script src="../bar.js" defer>' in help_page
    assert '<header class="mwb" id="mwb" data-base="../">' in help_page
    # An older bundle (without the bar) with this server fails when the image is built.
    assert "test -f /web/bar.css" in (REPO / "server/Dockerfile").read_text()
