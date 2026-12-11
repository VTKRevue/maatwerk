"""Packages: checked, unpacked, tracks to Opus, the song list, served behind the login (library.processing)."""

import json
import subprocess
import zipfile

import pytest
from django.conf import settings

from library import processing
from library.models import Package, Show
from tests.conftest import KEY, package_bytes


def upload(client, data, name="Revue 2027.maatwerkpakket"):
    from django.core.files.uploadedfile import SimpleUploadedFile

    return client.post("/beheer/pakketten/", {"pakket": SimpleUploadedFile(name, data)})


def run_worker():
    from django.core.management import call_command

    call_command("run_worker", "--once")


def write(tmp_path, data):
    p = tmp_path / "p.maatwerkpakket"
    p.write_bytes(data)
    return p


@pytest.mark.parametrize("name", ["../evil", "/etc/passwd", "nummers/../../x", "nummers\\x", "C:/x", "elders/x",
                                  "nummers//x"])
def test_unsafe_names_are_refused(tmp_path, name):
    with pytest.raises(processing.PackageError, match="onveilige naam"):
        processing.inspect(write(tmp_path, package_bytes(extra={name: "x"})))


def test_links_are_refused(tmp_path):
    p = write(tmp_path, package_bytes())
    with zipfile.ZipFile(p, "a") as z:
        info = zipfile.ZipInfo("nummers/link")
        info.external_attr = (0o120777 << 16)
        z.writestr(info, "/etc/passwd")
    with pytest.raises(processing.PackageError, match="link"):
        processing.inspect(p)


def test_not_a_package(tmp_path):
    with pytest.raises(processing.PackageError, match="geen zip"):
        processing.inspect(write(tmp_path, b"hallo"))
    with pytest.raises(processing.PackageError, match="onbekend formaat"):
        processing.inspect(write(tmp_path, package_bytes(manifest_override={"format": "iets"})))
    with pytest.raises(processing.PackageError, match="te nieuw"):
        processing.inspect(write(tmp_path, package_bytes(
            manifest_override={"format": "maatwerk-package", "version": 9})))


def test_upload_converts_the_tracks_and_puts_the_show_online(beheer_client, beheerder):
    response = upload(beheer_client, package_bytes(songs=(("rosanna", "Rosanna", "Toto"), ("piano-man", "Piano Man", "Billy Joel"))))
    assert response.status_code == 302
    package = Package.objects.get()
    assert package.status == Package.Status.WAITING and package.original.is_file()
    run_worker()
    package.refresh_from_db()
    assert package.status == Package.Status.READY, package.error
    show = Show.objects.get()
    assert (show.key, show.title, show.current) == ("revue-2027", "Revue 2027", package)
    song_dir = package.root / "nummers/01 Rosanna"
    project = json.loads((song_dir / "rosanna.maatwerk.json").read_text())
    assert project["audio"]["path"] == "rosanna.opus"
    manifest = json.loads((song_dir / "analyse" / KEY / "manifest.json").read_text())
    assert [s["path"] for s in manifest["stems"]] == ["stems/bass.opus", "stems/vocals.opus"]
    assert not list(package.root.rglob("*.flac")), "the lossless files are not served"
    assert (song_dir / "analyse" / KEY / "beats.json").is_file()
    # Opus, decoded exactly as long as the source (1 s at 48 kHz, stereo 16-bit): the encoder delay is gone.
    probe = subprocess.run([settings.FFMPEG, "-hide_banner", "-i", str(song_dir / "rosanna.opus")],
                           capture_output=True, text=True).stderr
    assert "Audio: opus, 48000 Hz, stereo" in probe
    pcm = subprocess.run([settings.FFMPEG, "-nostdin", "-loglevel", "error", "-i", str(song_dir / "rosanna.opus"),
                          "-f", "s16le", "-ac", "2", "-ar", "48000", "-"], capture_output=True, check=True).stdout
    assert len(pcm) == 48000 * 2 * 2

    index = beheer_client.get("/data/index.json").json()
    assert index["format"] == "maatwerk-web-index"
    [s] = index["shows"]
    assert (s["id"], s["dir"], s["last_song"]) == ("revue-2027", f"p{package.pk}", "rosanna")
    assert [(x["key"], x["number"], x["title"], x["artist"]) for x in s["songs"]] == [
        ("rosanna", 1, "Rosanna", "Toto"), ("piano-man", 2, "Piano Man", "Billy Joel")]
    r = beheer_client.get(f"/data/p{package.pk}/nummers/01%20Rosanna/analyse/{KEY}/stems/bass.opus")
    assert r.status_code == 200 and r["Content-Type"] == "audio/ogg"
    assert b"".join(r)[:4] == b"OggS"
    assert "immutable" in r["Cache-Control"] and r["Cross-Origin-Embedder-Policy"] == "require-corp"


def test_a_newer_package_replaces_the_show_and_keeps_one_before(beheer_client):
    for _ in range(3):
        upload(beheer_client, package_bytes())
        run_worker()
    first, second, third = Package.objects.order_by("pk")
    assert Show.objects.get().current == third
    assert [p.status for p in (first, second)] == [Package.Status.OLD, Package.Status.OLD]
    assert not first.root.exists() and second.root.exists() and first.original.exists()
    # An open page of the version before can still load from it; the oldest is gone.
    assert beheer_client.get(f"/data/p{second.pk}/pakket.json").status_code == 200
    assert beheer_client.get(f"/data/p{first.pk}/pakket.json").status_code == 404
    # The online version cannot be deleted; an old one can.
    beheer_client.post(f"/beheer/pakketten/{third.pk}/verwijderen/")
    beheer_client.post(f"/beheer/pakketten/{first.pk}/verwijderen/")
    assert set(Package.objects.values_list("pk", flat=True)) == {second.pk, third.pk}


def test_a_bad_upload_is_refused_at_once(beheer_client):
    response = upload(beheer_client, b"geen zip")
    assert not Package.objects.exists()
    assert "geen zip" in beheer_client.get(response["Location"]).content.decode()


def test_a_broken_track_fails_the_package_and_leaves_the_show(beheer_client):
    upload(beheer_client, package_bytes())
    run_worker()
    good = Package.objects.get()
    data = package_bytes()
    with zipfile.ZipFile(write(settings.DATA_DIR, data)) as z:
        names = z.namelist()
    # A "FLAC" that is not one.
    import io

    buf = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(data)) as src, zipfile.ZipFile(buf, "w") as dst:
        for n in names:
            dst.writestr(n, b"kapot" if n.endswith("bass.flac") else src.read(n))
    upload(beheer_client, buf.getvalue())
    run_worker()
    bad = Package.objects.latest("pk")
    assert bad.status == Package.Status.FAILED and "bass.flac" in bad.error
    assert Show.objects.get().current == good and not bad.root.exists()


def test_paths_outside_the_package_are_not_served(beheer_client):
    upload(beheer_client, package_bytes())
    run_worker()
    pk = Package.objects.get().pk
    for path in [f"/data/p{pk}/../../maatwerk.sqlite3", f"/data/p{pk}/%2e%2e/pakket.maatwerkpakket",
                 "/data/p999/pakket.json", "/data/x1/pakket.json"]:
        assert beheer_client.get(path).status_code == 404, path


def test_only_beheerders_upload_and_everyone_downloads_the_original(client, make_user, beheer_client):
    upload(beheer_client, package_bytes())
    run_worker()
    pk = Package.objects.get().pk
    lotte = make_user("lotte@vtk.be")
    client.force_login(lotte)
    assert client.get("/beheer/pakketten/").status_code == 403
    assert upload(client, package_bytes()).status_code == 403
    r = client.get(f"/pakket/{pk}/")
    assert r.status_code == 200 and 'filename="Revue 2027.maatwerkpakket"' in r["Content-Disposition"]


def test_a_package_added_on_the_server(beheerder, tmp_path):
    from django.core.management import CommandError, call_command

    call_command("add_package", str(write(tmp_path, package_bytes())), door="Sofie@vtk.be")
    package = Package.objects.get()
    assert package.status == Package.Status.READY and package.uploaded_by == beheerder
    assert Show.objects.get().current == package
    with pytest.raises(CommandError, match="geen zip"):
        call_command("add_package", str(write(tmp_path, b"nee")))


# --- Uploading in chunks (static/js/upload.js) ---------------------------------------------------------------------

def start(client, data, name="Revue 2027.maatwerkpakket"):
    r = client.post("/beheer/pakketten/upload/", {"name": name, "size": len(data)}, content_type="application/json")
    return r.status_code, (r.json() if r["Content-Type"].startswith("application/json") else {})


def send(client, pk, data, offset):
    r = client.post(f"/beheer/pakketten/upload/{pk}/deel/?offset={offset}", data,
                    content_type="application/octet-stream")
    return r.status_code, r.json()


def test_a_package_uploaded_in_chunks_resumes_after_a_break(beheer_client, settings):
    data = package_bytes()
    settings.UPLOAD_CHUNK = 10_000
    status, s = start(beheer_client, data)
    assert status == 200 and s["received"] == 0
    pk = s["id"]
    assert send(beheer_client, pk, data[:10_000], 0) == (200, {"received": 10_000})
    # The same chunk again (its answer got lost): the server says what it has.
    assert send(beheer_client, pk, data[:10_000], 0) == (409, {"received": 10_000})
    assert Package.objects.get(pk=pk).status == Package.Status.UPLOADING
    # A break: the same file chosen again resumes there.
    status, again = start(beheer_client, data)
    assert (again["id"], again["received"]) == (pk, 10_000)
    offset = 10_000
    while offset < len(data):
        status, r = send(beheer_client, pk, data[offset:offset + 10_000], offset)
        assert status == 200
        offset = r["received"]
    # Too much data is refused.
    assert send(beheer_client, pk, b"x", offset)[0] == 400
    r = beheer_client.post(f"/beheer/pakketten/upload/{pk}/klaar/")
    assert r.status_code == 200
    run_worker()
    assert Package.objects.get(pk=pk).status == Package.Status.READY
    assert Show.objects.get().current_id == pk


def test_an_unfinished_or_bad_chunked_upload_is_refused(beheer_client):
    data = package_bytes()
    _, s = start(beheer_client, data)
    send(beheer_client, s["id"], data[:1000], 0)
    r = beheer_client.post(f"/beheer/pakketten/upload/{s['id']}/klaar/")
    assert r.status_code == 400 and "niet volledig" in r.json()["error"]
    _, s = start(beheer_client, b"geen pakket", name="x.maatwerkpakket")
    send(beheer_client, s["id"], b"geen pakket", 0)
    r = beheer_client.post(f"/beheer/pakketten/upload/{s['id']}/klaar/")
    assert r.status_code == 400 and "geen zip" in r.json()["error"]
    assert not Package.objects.filter(pk=s["id"]).exists()


def test_only_beheerders_upload_in_chunks_and_abandoned_uploads_go(make_user, beheer_client):
    import datetime as dt

    from django.test import Client

    from library.beheer import remove_abandoned

    lotte = Client()
    lotte.force_login(make_user("lotte@vtk.be"))
    assert start(lotte, b"abc")[0] == 403
    _, s = start(beheer_client, b"abc")
    folder = Package.objects.get(pk=s["id"]).folder
    assert folder.is_dir()
    from django.utils import timezone

    assert remove_abandoned(timezone.now() + dt.timedelta(days=1)) == 0
    assert remove_abandoned(timezone.now() + dt.timedelta(days=3)) == 1
    assert not folder.exists() and not Package.objects.exists()
