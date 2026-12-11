import io
import json
import subprocess
import zipfile

import pytest
from django.conf import settings

from accounts import access
from accounts.models import User

@pytest.fixture(autouse=True)
def _fresh(settings, tmp_path):
    settings.DATA_DIR = tmp_path / "data"
    settings.DATA_DIR.mkdir()
    access.forget()
    yield
    access.forget()


@pytest.fixture
def make_user(db):
    def make(email="lotte@vtk.be", **extra):
        return User.objects.create_user(email, **extra)

    return make


@pytest.fixture
def beheerder(make_user):
    return make_user("sofie@vtk.be", first_name="Sofie", beheerder=True, access_via=User.Via.BEHEERDER)


@pytest.fixture
def beheer_client(client, beheerder):
    client.force_login(beheerder)
    return client


def flac(seconds=1.0, hz=440):
    """A small stereo FLAC (44.1 kHz) made with ffmpeg."""
    r = subprocess.run(
        [settings.FFMPEG, "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i",
         f"sine=frequency={hz}:sample_rate=44100:duration={seconds}", "-ac", "2", "-f", "flac", "-"],
        capture_output=True, check=True)
    return r.stdout


KEY = "34f0" + "0" * 60


def package_bytes(show_id="revue-2027", title="Revue 2027", songs=(("rosanna", "Rosanna", "Toto"),),
                  extra=None, manifest_override=None):
    """A .maatwerkpakket as the desktop app makes it: per song a song file, its audio (FLAC) and an analysis
    folder with a stems manifest and two FLAC stems."""
    buf = io.BytesIO()
    show_songs = []
    with zipfile.ZipFile(buf, "w") as z:
        for i, (key, song_title, artist) in enumerate(songs, 1):
            folder = f"nummers/{i:02} {song_title}"
            project = {"format": "maatwerk-project", "id": key, "title": song_title, "artist": artist,
                       "audio": {"kind": "single", "path": f"{key}.flac", "sha256": KEY},
                       "analysis": {"folder": "analyse"}}
            z.writestr(f"{folder}/{key}.maatwerk.json", json.dumps(project))
            z.writestr(f"{folder}/{key}.flac", flac(1.0, 330 + i))
            entry = f"{folder}/analyse/{KEY}"
            z.writestr(f"{entry}/manifest.json", json.dumps({
                "stems": [{"role": "bass", "path": "stems/bass.flac"}, {"role": "vocals", "path": "stems/vocals.flac"}],
                "alignment": {"shift_frames": 0, "sample_rate": 44100}}))
            z.writestr(f"{entry}/stems/bass.flac", flac(1.0, 110))
            z.writestr(f"{entry}/stems/vocals.flac", flac(1.0, 660))
            z.writestr(f"{entry}/beats.json", "[]")
            show_songs.append({"id": key, "number": i, "path": f"{folder}/{key}.maatwerk.json"})
        manifest = {"format": "maatwerk-package", "version": 1, "show": {
            "format": "maatwerk-show", "version": 1, "id": show_id, "title": title, "songs": show_songs,
            "last_song": show_songs[0]["id"], "package": {"created": "2026-12-11T12:00:00Z", "app_version": "0.5.0"}}}
        if manifest_override is not None:
            manifest = manifest_override
        z.writestr("pakket.json", json.dumps(manifest))
        for name, data in (extra or {}).items():
            z.writestr(name, data)
    return buf.getvalue()
