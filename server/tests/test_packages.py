"""Packages: checked, unpacked, tracks to Opus, the song list, served behind the login (library.processing)."""

import io
import json
import re
import subprocess
import zipfile
from pathlib import Path

import pytest
from django.conf import settings

from library import processing
from library.models import Package, Show
from tests.conftest import KEY, SIX_STEMS, flac, package_bytes


def upload(client, data, name="Revue 2027.maatwerkpakket"):
    """As static/js/upload.js: start, the chunks, done. The response of done (or of the first refusal)."""
    r = client.post("/beheer/pakketten/upload/", {"name": name, "size": len(data), "modified": 1},
                    content_type="application/json")
    if r.status_code != 200:
        return r
    pk, chunk = r.json()["id"], r.json()["chunk"]
    for offset in range(0, len(data), chunk):
        r = client.post(f"/beheer/pakketten/upload/{pk}/deel/?offset={offset}", data[offset:offset + chunk],
                        content_type="application/octet-stream")
        assert r.status_code == 200, r.content
    return client.post(f"/beheer/pakketten/upload/{pk}/klaar/")


def run_worker():
    from django.core.management import call_command

    call_command("run_worker", "--once")


def content(ref) -> Path:
    """The content file a served song file or manifest refers to ("/a/<sha256>-160k.opus", or "/a/<sha256>.mp3" for
    audio the package carried compressed); it must exist."""
    assert re.fullmatch(r"/a/[0-9a-f]{64}(-160k\.opus|\.mp3)", ref), ref
    path = processing.content_file(ref)
    assert path is not None and path.is_file(), ref
    return path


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


def test_both_package_versions_are_read(tmp_path):
    # 0.7 writes version 2 (a 0.6 app refuses it); the server reads 1 (0.6) and 2.
    for version in (1, 2):
        m = json.loads(zipfile.ZipFile(io.BytesIO(package_bytes())).read("pakket.json"))
        m["version"] = version
        show = processing.inspect(write(tmp_path, package_bytes(manifest_override=m)))
        assert show["id"] == "revue-2027"
    for version in (3, True, "2"):
        m["version"] = version
        with pytest.raises(processing.PackageError, match="te nieuw"):
            processing.inspect(write(tmp_path, package_bytes(manifest_override=m)))
    # Review 0.7.0: no version is not "too new".
    del m["version"]
    with pytest.raises(processing.PackageError, match="^Dit pakket heeft geen versienummer.$"):
        processing.inspect(write(tmp_path, package_bytes(manifest_override=m)))


def test_upload_converts_the_tracks_and_puts_the_show_online(beheer_client, beheerder):
    response = upload(beheer_client, package_bytes(songs=(("rosanna", "Rosanna", "Toto"), ("trage-wals", "Trage Wals", "Testartiest"))))
    assert response.status_code == 200, response.content
    package = Package.objects.get()
    assert package.status == Package.Status.WAITING and package.original.is_file()
    run_worker()
    package.refresh_from_db()
    assert package.status == Package.Status.READY, package.error
    show = Show.objects.get()
    assert (show.key, show.title, show.current) == ("revue-2027", "Revue 2027", package)
    song_dir = package.root / "nummers/01 Rosanna"
    project = json.loads((song_dir / "rosanna.maatwerk.json").read_text())
    audio = content(project["audio"]["path"])
    manifest = json.loads((song_dir / "analyse" / KEY / "manifest.json").read_text())
    bass, vocals = (content(s["path"]) for s in manifest["stems"])
    assert not list(package.root.rglob("*.flac")), "the lossless files are not served"
    assert not list(package.root.rglob("*.opus")), "the audio is in data/a/"
    assert (song_dir / "analyse" / KEY / "beats.json").is_file()
    # Opus, decoded exactly as long as the source (1 s at 48 kHz, stereo 16-bit): the encoder delay is gone.
    probe = subprocess.run([settings.FFMPEG, "-hide_banner", "-i", str(audio)], capture_output=True, text=True).stderr
    assert "Audio: opus, 48000 Hz, stereo" in probe
    pcm = subprocess.run([settings.FFMPEG, "-nostdin", "-loglevel", "error", "-i", str(audio),
                          "-f", "s16le", "-ac", "2", "-ar", "48000", "-"], capture_output=True, check=True).stdout
    assert len(pcm) == 48000 * 2 * 2

    index = beheer_client.get("/data/index.json").json()
    assert index["format"] == "maatwerk-web-index"
    [s] = index["shows"]
    assert (s["id"], s["dir"], s["last_song"]) == ("revue-2027", f"p{package.pk}", "rosanna")
    assert [(x["key"], x["number"], x["title"], x["artist"]) for x in s["songs"]] == [
        ("rosanna", 1, "Rosanna", "Toto"), ("trage-wals", 2, "Trage Wals", "Testartiest")]
    r = beheer_client.get(f"/data/a/{bass.name}")
    assert r.status_code == 200 and r["Content-Type"] == "audio/ogg"
    assert b"".join(r)[:4] == b"OggS"
    assert "immutable" in r["Cache-Control"] and r["Cross-Origin-Embedder-Policy"] == "require-corp"
    assert r["Cross-Origin-Resource-Policy"] == "same-origin"
    assert len({audio, bass, vocals}) == 3
    # The second song has the same stems (the same FLAC): one content file each, for both songs.
    other = json.loads((package.root / "nummers/02 Trage Wals/analyse" / (KEY[:-2] + "02") / "manifest.json")
                       .read_text())
    assert [content(s["path"]) for s in other["stems"]] == [bass, vocals]


def test_six_stems_and_their_variants_are_all_converted(beheer_client):
    # 0.7: no role list on the server: the six stems, the dry vocals and the parts all become Opus, the gain stays.
    upload(beheer_client, package_bytes(stems=SIX_STEMS, stems_gain=0.724))
    run_worker()
    package = Package.objects.get()
    assert package.status == Package.Status.READY, package.error
    entry = package.root / "nummers/01 Rosanna/analyse" / KEY
    manifest = json.loads((entry / "manifest.json").read_text())
    assert [s["role"] for s in manifest["stems"]] == list(SIX_STEMS)
    assert len({content(s["path"]) for s in manifest["stems"]}) == len(SIX_STEMS)
    assert manifest["stems_gain"] == 0.724
    assert not list(entry.rglob("*.opus")) and not list(entry.rglob("*.flac"))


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
    assert response.status_code == 400 and "geen zip" in response.json()["fout"]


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

    call_command("add_package", str(write(tmp_path, package_bytes())), door="Sofie@vtk.be", no_wait=True)
    assert Package.objects.get().status == Package.Status.WAITING  # the worker processes it
    run_worker()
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
    assert r.status_code == 400 and "niet volledig" in r.json()["fout"]
    _, s = start(beheer_client, b"geen pakket", name="x.maatwerkpakket")
    send(beheer_client, s["id"], b"geen pakket", 0)
    r = beheer_client.post(f"/beheer/pakketten/upload/{s['id']}/klaar/")
    assert r.status_code == 400 and "geen zip" in r.json()["fout"]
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


@pytest.mark.parametrize("name, title", [
    ("01.  Trage Wals", "Trage Wals"), ("01 - Rosanna", "Rosanna"), ("1. Feeling Good", "Feeling Good"),
    ("01 Trage Wals", "Trage Wals"), ("99 Luftballons", "99 Luftballons"), ("1999", "1999"),
    ("2-4-6-8 Motorway", "2-4-6-8 Motorway"), ("  Cry  Me   a River ", "Cry Me a River"),
])
def test_titles_from_file_names_as_the_desktop_app(name, title):
    assert processing.clean_title(name) == title


def test_a_song_without_a_title_gets_its_file_name(beheer_client):
    import io

    data = package_bytes(songs=(("4fe376a9", "Feeling Good", "Nina Simone"),))
    buf = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(data)) as src, zipfile.ZipFile(buf, "w") as dst:
        for n in src.namelist():
            body = src.read(n)
            if n.endswith(".maatwerk.json"):
                project = json.loads(body)
                del project["title"]
                body = json.dumps(project).encode()
                n = n.replace("4fe376a9.maatwerk.json", "01. Feeling Good.maatwerk.json")
            elif n == "pakket.json":
                body = body.replace(b"4fe376a9.maatwerk.json", b"01. Feeling Good.maatwerk.json")
            dst.writestr(n, body)
    upload(beheer_client, buf.getvalue())
    run_worker()
    [s] = beheer_client.get("/data/index.json").json()["shows"][0]["songs"]
    assert (s["key"], s["title"], s["artist"]) == ("4fe376a9", "Feeling Good", "Nina Simone")


# --- Packages "zonder audio" (only the songs' files; the audio from the version online) ---------------------------

def without_audio(data: bytes) -> bytes:
    import io

    buf = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(data)) as src, zipfile.ZipFile(buf, "w") as dst:
        for n in src.namelist():
            body = src.read(n)
            if n == "pakket.json":
                manifest = json.loads(body)
                manifest["show"]["package"]["zonder_audio"] = True
                body = json.dumps(manifest).encode()
            if not n.endswith((".flac", ".mp3", ".wav")):
                dst.writestr(n, body)
    return buf.getvalue()


def test_a_package_without_audio_takes_it_from_the_version_online(beheer_client):
    full = package_bytes(songs=(("rosanna", "Rosanna", "Toto"), ("trage-wals", "Trage Wals", "Testartiest")))
    upload(beheer_client, full)
    run_worker()
    first = Package.objects.get()
    small = without_audio(full)
    assert len(small) < len(full) / 10
    upload(beheer_client, small)
    run_worker()
    second = Package.objects.latest("pk")
    assert second.status == Package.Status.READY, second.error
    assert Show.objects.get().current == second
    # The same content files as the first version's (no copy).
    for p in (first, second):
        song_dir = p.root / "nummers/01 Rosanna"
        project = json.loads((song_dir / "rosanna.maatwerk.json").read_text())
        manifest = json.loads((song_dir / "analyse" / KEY / "manifest.json").read_text())
        p.refs = [project["audio"]["path"]] + [s["path"] for s in manifest["stems"]]
    assert second.refs == first.refs and all(content(r) for r in second.refs)
    assert not list(second.root.rglob("*.opus"))
    r = beheer_client.get(f"/data{second.refs[-1]}")
    assert r.status_code == 200 and b"".join(r)[:4] == b"OggS"


def test_a_package_without_audio_needs_a_version_online_with_that_audio(beheer_client):
    upload(beheer_client, without_audio(package_bytes()))
    run_worker()
    p = Package.objects.get()
    assert p.status == Package.Status.FAILED and "volledig pakket" in p.error and "Rosanna" in p.error


def test_a_package_without_audio_names_the_missing_stem_in_dutch(beheer_client):
    # Review 0.7.0: online a song without guitar and piano, the package without audio has the six stems.
    upload(beheer_client, package_bytes(stems=("vocals", "drums", "bass")))
    run_worker()
    upload(beheer_client, without_audio(package_bytes(stems=SIX_STEMS[:6])))
    run_worker()
    p = Package.objects.latest("pk")
    assert p.status == Package.Status.FAILED
    assert p.error == "'Rosanna': spoor gitaar staat nog niet online: upload een volledig pakket (met audio).", p.error
    assert processing.role_name("vocals_lead_dry") == "lead (reverb uit)"
    assert processing.role_name("Akoestische gitaar") == "Akoestische gitaar"


def test_a_package_without_audio_takes_a_file_only_by_its_content(beheer_client):
    # Part 3 review fix: one rule for every audio file. Separated again (a Redo: same audio, new stems) and sent
    # without audio: the new drums (another sha256) are on no server: refused. Another gain or shift on the same
    # stem files is just the new manifest's (exactly those bytes are online): taken.
    def gain(name, j):
        if name.endswith("manifest.json"):
            j["stems_gain"], j["alignment"]["shift_frames"] = 0.5, 12

    stems = ("bass", "vocals", "drums")
    upload(beheer_client, package_bytes(stems=stems))
    run_worker()
    first = Package.objects.get()
    upload(beheer_client, without_audio(with_stem(package_bytes(stems=stems), "drums", 777)))
    run_worker()
    p = Package.objects.latest("pk")
    assert p.status == Package.Status.FAILED
    assert p.error == "'Rosanna': spoor drums staat nog niet online: upload een volledig pakket (met audio).", p.error
    upload(beheer_client, without_audio(rewrite(package_bytes(stems=stems), gain)))
    run_worker()
    p = Package.objects.latest("pk")
    assert p.status == Package.Status.READY, p.error
    assert refs_of(p) == refs_of(first)


def test_a_package_without_audio_is_marked_and_not_offered_for_the_desktop(beheer_client):
    full = package_bytes()
    upload(beheer_client, full)
    run_worker()
    first = Package.objects.get()
    upload(beheer_client, without_audio(full))
    run_worker()
    second = Package.objects.latest("pk")
    assert (first.no_audio, second.no_audio) == (False, True)
    assert beheer_client.get(f"/pakket/{second.pk}/").status_code == 404
    assert beheer_client.get(f"/pakket/{first.pk}/").status_code == 200
    page = beheer_client.get("/beheer/pakketten/").content.decode()
    assert "zonder audio" in page
    # The only full package of a show whose current version has no audio stays.
    beheer_client.post(f"/beheer/pakketten/{first.pk}/verwijderen/")
    assert Package.objects.filter(pk=first.pk).exists()


# --- Paths inside the song files and manifests (review, 11 dec.) ---------------------------------------------------

def rewrite(data: bytes, change) -> bytes:
    """`data` with each song file and manifest passed through change(name, json) (it edits in place)."""
    import io

    buf = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(data)) as src, zipfile.ZipFile(buf, "w") as dst:
        for n in src.namelist():
            body = src.read(n)
            if n.endswith((".maatwerk.json", "manifest.json")):
                j = json.loads(body)
                change(n, j)
                body = json.dumps(j).encode()
            dst.writestr(n, body)
    return buf.getvalue()


@pytest.mark.parametrize("where, value", [
    ("audio", "../../../../victim.flac"), ("audio", "/tmp/victim.flac"), ("audio", "a\\..\\b.flac"),
    ("stem", "../../../../../victim.flac"), ("folder", ".."), ("key", "../../x"),
])
def test_paths_in_the_song_files_stay_inside_the_package(beheer_client, settings, where, value):
    victim = settings.DATA_DIR / "victim.flac"
    victim.write_bytes(b"niet van het pakket")

    def change(name, j):
        if name.endswith(".maatwerk.json"):
            if where == "audio":
                j["audio"]["path"] = value.replace("/tmp/", f"{settings.DATA_DIR}/")
            elif where == "folder":
                j["analysis"]["folder"] = value
            elif where == "key":
                j["analysis"]["cache_key"] = value
                j["audio"]["sha256"] = value
        elif where == "stem":
            j["stems"][0]["path"] = value

    upload(beheer_client, rewrite(package_bytes(), change))
    run_worker()
    p = Package.objects.get()
    if where in ("key", "folder"):  # no usable analysis entry: the song plays without its stems, nothing outside is touched
        assert p.status == Package.Status.READY, p.error
    else:
        assert p.status == Package.Status.FAILED and ("onveilig" in p.error or "buiten" in p.error), p.error
    assert victim.read_bytes() == b"niet van het pakket"
    assert not (settings.DATA_DIR / "victim.opus").exists()


def test_the_manifest_is_found_by_the_analysis_cache_key(beheer_client):
    other = "ab" * 32

    def change(name, j):
        if name.endswith(".maatwerk.json"):
            j["audio"]["sha256"] = other  # differs from analysis.cache_key (KEY)

    upload(beheer_client, rewrite(package_bytes(), change))
    run_worker()
    p = Package.objects.get()
    manifest = json.loads((p.root / "nummers/01 Rosanna/analyse" / KEY / "manifest.json").read_text())
    assert [s["role"] for s in manifest["stems"] if content(s["path"])] == ["bass", "vocals"]


def test_a_stems_folder_song_is_converted_and_taken_from_online_when_left_out(beheer_client):
    import hashlib
    import io

    # A FLAC and an mp3 (Karaoke Version's tracks are mp3; so is many a song's original), with their sha256 as the
    # desktop app writes them.
    bas, drums = flac(0.5, 110), b"ID3 een mp3 van een stemsmap"
    buf = io.BytesIO()
    project = {"format": "maatwerk-project", "id": "s", "title": "Sporen",
               "audio": {"kind": "stems_folder", "tracks": [
                   {"role": "bass", "path": "sporen/bas.flac", "sha256": hashlib.sha256(bas).hexdigest()},
                   {"role": "drums", "path": "sporen/drums.mp3", "sha256": hashlib.sha256(drums).hexdigest()}]},
               "analysis": {"folder": "analyse"}}  # no analysis
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("nummers/01 Sporen/s.maatwerk.json", json.dumps(project))
        z.writestr("nummers/01 Sporen/sporen/bas.flac", bas)
        z.writestr("nummers/01 Sporen/sporen/drums.mp3", drums)
        z.writestr("pakket.json", json.dumps({"format": "maatwerk-package", "version": 1, "show": {
            "id": "revue-2027", "title": "Revue", "songs": [{"id": "s", "path": "nummers/01 Sporen/s.maatwerk.json"}],
            "package": {}}}))
    full = buf.getvalue()
    upload(beheer_client, full)
    run_worker()
    p = Package.objects.get()
    assert p.status == Package.Status.READY, p.error
    song = json.loads((p.root / "nummers/01 Sporen/s.maatwerk.json").read_text())
    refs = [t["path"] for t in song["audio"]["tracks"]]
    # The FLAC transcoded, the mp3 as it is: both content files, so a package without audio can take them.
    assert refs[0].endswith("-160k.opus") and refs[1] == f"/a/{hashlib.sha256(drums).hexdigest()}.mp3"
    assert content(refs[1]).read_bytes() == drums and not list(p.root.rglob("*.mp3"))
    assert b"".join(beheer_client.get(f"/data{refs[1]}")) == drums
    upload(beheer_client, without_audio(full))
    run_worker()
    q = Package.objects.latest("pk")
    assert q.status == Package.Status.READY, q.error
    song = json.loads((q.root / "nummers/01 Sporen/s.maatwerk.json").read_text())
    assert [t["path"] for t in song["audio"]["tracks"]] == refs


# --- Serving, the worker, uploads (review, 11 dec.) ----------------------------------------------------------------

def test_a_compressing_proxys_weak_etag_still_gets_304(beheer_client):
    upload(beheer_client, package_bytes())
    run_worker()
    p = Package.objects.get()
    url = f"/data/p{p.pk}/nummers/01%20Rosanna/rosanna.maatwerk.json"
    etag = beheer_client.get(url)["ETag"]
    assert beheer_client.get(url, HTTP_IF_NONE_MATCH=f"W/{etag}").status_code == 304


def test_other_files_of_a_package_are_downloads_not_pages(beheer_client):
    upload(beheer_client, package_bytes(extra={"nummers/01 Rosanna/x.html": "<script>alert(1)</script>"}))
    run_worker()
    p = Package.objects.get()
    r = beheer_client.get(f"/data/p{p.pk}/nummers/01%20Rosanna/x.html")
    assert r["Content-Type"] == "application/octet-stream" and "attachment" in r["Content-Disposition"]
    assert r["Content-Security-Policy"] == "sandbox"


def test_an_interrupted_package_is_tried_again_then_fails(beheer_client):
    upload(beheer_client, package_bytes())
    p = Package.objects.get()
    Package.objects.filter(pk=p.pk).update(status=Package.Status.BUSY, attempts=1)
    processing.requeue_interrupted()
    p.refresh_from_db()
    assert p.status == Package.Status.WAITING
    Package.objects.filter(pk=p.pk).update(status=Package.Status.BUSY, attempts=processing.MAX_ATTEMPTS)
    processing.requeue_interrupted()
    p.refresh_from_db()
    assert p.status == Package.Status.FAILED and "onderbroken" in p.error


def test_a_worker_stopped_mid_way_does_the_package_again(beheer_client, monkeypatch):
    """What an update that stops the worker (docker compose up) means for the package it was converting: nothing is
    lost, the new worker starts it again from the original (deploy/update.sh waits for the worker first anyway)."""
    upload(beheer_client, package_bytes())
    p = Package.objects.get()
    real_store, stored = processing._store, []

    def store_then_stop(src, dst):
        if stored:
            raise SystemExit("docker stop")  # the process ends: no `except Exception` sees it
        real_store(src, dst)
        stored.append(dst)

    monkeypatch.setattr(processing, "_store", store_then_stop)
    with pytest.raises(SystemExit):
        run_worker()
    p.refresh_from_db()
    assert p.status == Package.Status.BUSY and p.attempts == 1 and p.root.is_dir()  # half-done, as the stop left it

    monkeypatch.setattr(processing, "_store", real_store)
    run_worker()  # the new worker
    p.refresh_from_db()
    assert p.status == Package.Status.READY and p.attempts == 2, p.error
    project = json.loads((p.root / "nummers/01 Rosanna/rosanna.maatwerk.json").read_text())
    manifest = json.loads((p.root / "nummers/01 Rosanna/analyse" / KEY / "manifest.json").read_text())
    assert all(content(ref).is_file() for ref in [project["audio"]["path"], *(s["path"] for s in manifest["stems"])])


def test_too_little_disk_space_refuses_the_upload(beheer_client, monkeypatch):
    import shutil
    from collections import namedtuple

    usage = namedtuple("usage", "total used free")
    monkeypatch.setattr(shutil, "disk_usage", lambda _p: usage(10**12, 10**12, 10**6))
    status, s = start(beheer_client, package_bytes())
    assert status == 400 and "schijfruimte" in s["fout"]


def test_an_upload_still_receiving_is_not_abandoned(beheer_client, settings):
    import os
    from datetime import timedelta

    from django.utils import timezone

    from library import beheer

    data = package_bytes()
    _, s = start(beheer_client, data)
    send(beheer_client, s["id"], data[:1000], 0)
    p = Package.objects.get()
    Package.objects.filter(pk=p.pk).update(uploaded_at=timezone.now() - timedelta(days=5))
    assert beheer.remove_abandoned() == 0  # its last chunk is recent
    old = (timezone.now() - timedelta(days=3)).timestamp()
    os.utime(p.original, (old, old))
    assert beheer.remove_abandoned() == 1 and not Package.objects.exists()


def test_a_new_file_with_the_same_name_and_size_does_not_resume_the_old_one(beheer_client):
    data = package_bytes()
    r = beheer_client.post("/beheer/pakketten/upload/", {"name": "a.maatwerkpakket", "size": len(data), "modified": 1},
                           content_type="application/json")
    send(beheer_client, r.json()["id"], data[:1000], 0)
    again = beheer_client.post("/beheer/pakketten/upload/",
                               {"name": "a.maatwerkpakket", "size": len(data), "modified": 2},
                               content_type="application/json").json()
    assert again["id"] != r.json()["id"] and again["received"] == 0


def test_reports_from_the_browser_are_kept(beheer_client, settings):
    from django.test import Client

    own = {"HTTP_SEC_FETCH_SITE": "same-origin"}
    assert beheer_client.post("/report", b'{"crash": "x"}', content_type="application/json", **own).status_code == 204
    assert beheer_client.post("/log", b'"stap 3"', content_type="text/plain", **own).status_code == 204
    [f] = (settings.DATA_DIR / "reports").glob("report-*.jsonl")
    line = json.loads(f.read_text())
    assert line["user"] == "sofie@vtk.be" and line["report"] == {"crash": "x"}
    assert Client().post("/report", b"{}", content_type="application/json", **own).status_code == 401


def test_reports_only_from_maatwerk_itself_and_not_too_much(beheer_client, settings):
    """Another *.vtk.be site counts as the same site for the session cookie (SameSite=Lax): refused."""
    from library import views

    settings.SITE_URL = "https://revue.vtk.be/maatwerk"
    settings.DEBUG = False

    def post(path="/report", body=b"{}", **headers):
        return beheer_client.post(path, body, content_type="application/json", **headers).status_code

    assert post(HTTP_SEC_FETCH_SITE="same-site", HTTP_ORIGIN="https://shiften.vtk.be") == 403
    assert post("/log", HTTP_SEC_FETCH_SITE="cross-site") == 403
    assert post(HTTP_SEC_FETCH_SITE="same-origin") == 204
    # A browser without Sec-Fetch-Site: by its Origin.
    assert post(HTTP_ORIGIN="https://revue.vtk.be") == 204
    assert post(HTTP_ORIGIN="https://andere.vtk.be") == 403
    # Neither header: only locally.
    assert post() == 403
    assert post(HTTP_HOST="localhost:8000") == 204
    # At most REPORT_DAY_MAX a day per user, then 429.
    big = b'"' + b"x" * (views.REPORT_MAX - 10) + b'"'
    codes = [post("/log", big, HTTP_SEC_FETCH_SITE="same-origin") for _ in range(7)]
    assert codes == [204] * 5 + [429] * 2  # 5 × (1 MB − 8 bytes) fit in 5 MB


def test_a_package_claimed_by_the_worker_is_not_deleted(beheer_client, monkeypatch):
    """Beheer read the package as waiting, the worker claimed it before the delete: it stays."""
    from library import beheer

    assert upload(beheer_client, package_bytes()).status_code == 200
    p = Package.objects.get()
    stale = Package.objects.get(pk=p.pk)  # as the view read it: waiting
    assert processing.next_waiting().pk == p.pk
    monkeypatch.setattr(beheer, "get_object_or_404", lambda *a, **k: stale)
    r = beheer_client.post(f"/beheer/pakketten/{p.pk}/verwijderen/")
    assert r.status_code == 302 and Package.objects.get(pk=p.pk).status == Package.Status.BUSY
    assert p.original.is_file()


def test_the_worker_goes_on_when_its_package_was_deleted(beheer_client, caplog, monkeypatch):
    assert upload(beheer_client, package_bytes()).status_code == 200
    p = processing.next_waiting()
    Package.objects.filter(pk=p.pk).delete()  # gone before the worker started on it
    processing.process(p)  # no exception
    assert not Package.objects.exists() and "verwijderd tijdens de verwerking" in caplog.text
    # Gone at the very end (after the conversion): not inserted again, and the show not pointing at it.
    caplog.clear()
    assert upload(beheer_client, package_bytes()).status_code == 200
    p = processing.next_waiting()
    real = processing._set_progress

    def progress_then_delete(package, text):
        real(package, text)
        done = re.fullmatch(r"Sporen omzetten naar Opus: (\d+) van \1", text)
        if done and done.group(1) != "0":  # all tracks converted
            Package.objects.filter(pk=package.pk).delete()

    monkeypatch.setattr(processing, "_set_progress", progress_then_delete)
    processing.process(p)
    assert not Package.objects.exists() and not Show.objects.exists()
    assert "verwijderd tijdens de verwerking" in caplog.text


def test_the_package_size_limit_is_5000_mib_on_the_server_the_proxy_and_the_desktop():
    # Part 3 after 0.7.0 (the user): 5000 MiB, was 3000.
    assert settings.MAX_PACKAGE_BYTES == 5000 * 1024 * 1024
    base = Path(settings.BASE_DIR)
    assert re.search(r"^\s*client_max_body_size 5g;", (base / "deploy" / "maatwerk.site").read_text(), re.M)
    rust = (base.parent / "crates" / "maatwerk" / "src" / "package.rs").read_text()
    assert "pub const SERVER_MAX_BYTES: u64 = 5000 * 1024 * 1024;" in rust


def test_upload_js_reads_the_error_key_the_server_sends():
    """One JSON error key, "fout", everywhere (static/js/upload.js shows it)."""
    js = (Path(settings.BASE_DIR) / "static" / "js" / "upload.js").read_text()
    assert js.count("data.fout") == 3 and "data.error" not in js


# --- Content files: each transcoded source once, shared by the packages (DESIGN "Changes after 0.7.0, part 3") -----

def refs_of(package) -> dict[str, str]:
    """Per role ("original" and the stems) the path the served song file and manifest of song 1 give."""
    song_dir = package.root / "nummers/01 Rosanna"
    project = json.loads((song_dir / "rosanna.maatwerk.json").read_text())
    manifest = json.loads((song_dir / "analyse" / KEY / "manifest.json").read_text())
    return {"original": project["audio"]["path"], **{s["role"]: s["path"] for s in manifest["stems"]}}


def with_stem(data: bytes, role: str, hz: int) -> bytes:
    """`data` with another stem `role` (its manifest's sha256 too)."""
    import hashlib

    new = flac(1.0, hz)
    buf = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(data)) as src, zipfile.ZipFile(buf, "w") as dst:
        for n in src.namelist():
            body = src.read(n)
            if n.endswith(f"stems/{role}.flac"):
                body = new
            elif n.endswith("manifest.json"):
                j = json.loads(body)
                for s in j["stems"]:
                    if s["role"] == role:
                        s["sha256"] = hashlib.sha256(new).hexdigest()
                body = json.dumps(j).encode()
            dst.writestr(n, body)
    return buf.getvalue()


def test_two_packages_sharing_three_of_four_sources_transcode_them_once(beheer_client, monkeypatch):
    calls = []
    real = processing.transcode
    monkeypatch.setattr(processing, "transcode", lambda src, dst: (calls.append(src.name), real(src, dst)))
    stems = ("bass", "vocals", "drums")
    upload(beheer_client, package_bytes(stems=stems))
    run_worker()
    first = Package.objects.get()
    assert sorted(calls) == ["bass.flac", "drums.flac", "rosanna.flac", "vocals.flac"]
    calls.clear()
    upload(beheer_client, with_stem(package_bytes(stems=stems), "drums", 777))  # only the drums changed
    run_worker()
    second = Package.objects.latest("pk")
    assert second.status == Package.Status.READY, second.error
    assert calls == ["drums.flac"], "the shared sources are not transcoded again"
    a, b = refs_of(first), refs_of(second)
    assert [a[r] == b[r] for r in ("original", "bass", "vocals", "drums")] == [True, True, True, False]
    shared = [content(b[r]) for r in ("original", "bass", "vocals")]
    old_drums, new_drums = content(a["drums"]), content(b["drums"])
    assert len(list(processing.content_dir().iterdir())) == 5
    # Behind the login, like the package files.
    from django.test import Client

    assert Client().get(f"/data/a/{new_drums.name}").status_code == 401
    for bad in ("x.opus", f"{new_drums.stem}.flac", "..%2Fmaatwerk.sqlite3", f"{'0' * 64}-160k.opus"):
        assert beheer_client.get(f"/data/a/{bad}").status_code == 404, bad

    # The older package deleted: the files the newer one shares stay, its own drums go (with the worker).
    beheer_client.post(f"/beheer/pakketten/{first.pk}/verwijderen/")
    assert not Package.objects.filter(pk=first.pk).exists()
    run_worker()
    assert all(f.is_file() for f in shared) and new_drums.is_file() and not old_drums.exists()
    assert beheer_client.get(f"/data{b['original']}").status_code == 200


def test_a_content_file_goes_only_when_no_kept_package_refers_to_it(beheer_client):
    stems = ("bass", "vocals", "drums")
    upload(beheer_client, package_bytes(stems=stems))
    run_worker()
    first = refs_of(Package.objects.get())
    upload(beheer_client, with_stem(package_bytes(stems=stems), "drums", 500))
    run_worker()
    second = refs_of(Package.objects.latest("pk"))
    # The first package is still kept (the one before): its files stay.
    run_worker()
    assert all(content(r) for r in first.values())
    upload(beheer_client, package_bytes(stems=("bass",)))
    run_worker()  # the first package's folder goes (KEEP): its own drums go, what the second has too stays
    assert all(content(r) for r in second.values())
    assert not processing.content_file(first["drums"]).exists()
    assert processing.collect_content() == 0


@pytest.mark.parametrize("online, sent, refusal", [
    (SIX_STEMS, SIX_STEMS, None),
    (SIX_STEMS[:6], SIX_STEMS[:7], "reverb uit"),  # the dry vocals not online
    (SIX_STEMS[:7], SIX_STEMS, "hoofdzang en koor"),
    ("other-lead", SIX_STEMS, "hoofdzang en koor"),  # online, but another lead part (another file)
])
def test_a_package_without_audio_borrows_an_extra_only_when_it_is_the_same_file(beheer_client, online, sent,
                                                                                   refusal):
    if online == "other-lead":
        online_data = with_stem(package_bytes(stems=SIX_STEMS), "vocals_lead", 990)
    else:
        online_data = package_bytes(stems=online)
    upload(beheer_client, online_data)
    run_worker()
    assert Package.objects.get().status == Package.Status.READY
    upload(beheer_client, without_audio(package_bytes(stems=sent)))
    run_worker()
    p = Package.objects.latest("pk")
    if refusal is None:
        assert p.status == Package.Status.READY, p.error
        assert refs_of(p) == refs_of(Package.objects.order_by("pk").first())
    else:
        assert p.status == Package.Status.FAILED
        assert p.error == f"'Rosanna': {refusal} staat nog niet online: upload een volledig pakket (met audio).", \
            p.error


def test_a_package_from_before_the_content_files_stays_as_it_was(beheer_client):
    # Part 3 review fix: no migration. A package processed before the update keeps serving its own Opus files
    # until it ages out (KEEP); its audio is no content file, so a package without audio cannot take it.
    full = package_bytes()
    upload(beheer_client, full)
    run_worker()
    p = Package.objects.get()
    # As 0.7.0 left it: its own Opus files next to where the lossless ones were.
    for f in list(p.root.rglob("*.maatwerk.json")) + list(p.root.rglob("manifest.json")):
        j = json.loads(f.read_text())
        holders = [j["audio"]] if "audio" in j else j["stems"]
        for h in holders:
            local = f.parent / ("rosanna.opus" if "audio" in j else f"stems/{h['role']}.opus")
            local.parent.mkdir(exist_ok=True)
            local.write_bytes(content(h["path"]).read_bytes())
            h["path"] = local.relative_to(f.parent).as_posix()
        f.write_text(json.dumps(j))
    for f in processing.content_dir().iterdir():
        f.unlink()
    before = {f: f.read_bytes() for f in p.root.rglob("*") if f.is_file()}
    old_url = f"/data/p{p.pk}/nummers/01%20Rosanna/analyse/{KEY}/stems/vocals.opus"

    run_worker()  # the updated worker starts
    assert {f: f.read_bytes() for f in p.root.rglob("*") if f.is_file()} == before
    assert not list(processing.content_dir().iterdir())
    assert beheer_client.get(old_url).status_code == 200

    upload(beheer_client, without_audio(full))
    run_worker()
    q = Package.objects.latest("pk")
    assert q.status == Package.Status.FAILED
    assert q.error == "'Rosanna': de audio staat nog niet online: upload een volledig pakket (met audio).", q.error
    assert Show.objects.get().current == Package.objects.get(pk=p.pk)
    assert beheer_client.get(old_url).status_code == 200


def test_collection_reads_every_song_file_the_package_lists(beheer_client):
    # Part 3 review, server #2: a song file not named *.maatwerk.json (the song list gives its path) keeps its
    # content files when the worker collects.
    def rename(data: bytes) -> bytes:
        buf = io.BytesIO()
        with zipfile.ZipFile(io.BytesIO(data)) as src, zipfile.ZipFile(buf, "w") as dst:
            for n in src.namelist():
                body = src.read(n)
                if n == "pakket.json":
                    body = body.replace(b"rosanna.maatwerk.json", b"een.json")
                dst.writestr(n.replace("rosanna.maatwerk.json", "een.json"), body)
        return buf.getvalue()

    upload(beheer_client, rename(package_bytes()))
    run_worker()
    p = Package.objects.get()
    assert p.status == Package.Status.READY, p.error
    song = json.loads((p.root / "nummers/01 Rosanna/een.json").read_text())
    manifest = json.loads((p.root / "nummers/01 Rosanna/analyse" / KEY / "manifest.json").read_text())
    refs = [song["audio"]["path"]] + [s["path"] for s in manifest["stems"]]
    assert processing.collect_content() == 0
    assert all(content(r) for r in refs)
    assert beheer_client.get(f"/data{song['audio']['path']}").status_code == 200
