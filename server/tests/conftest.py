import hashlib
import io
import json
import subprocess
import zipfile

import pytest
from django.conf import settings

from accounts import access, shiften
from accounts.models import User, Werkgroep
from core import updates
from library import views as library_views

class FakeResponse:
    def __init__(self, data, status_code=200):
        self.data, self.status_code = data, status_code

    def json(self):
        if isinstance(self.data, (bytes, str)):
            raise ValueError("no JSON")
        return self.data


@pytest.fixture(autouse=True)
def _fresh(settings, tmp_path, monkeypatch):
    settings.DATA_DIR = tmp_path / "data"
    settings.DATA_DIR.mkdir()
    settings.UPDATE_DIR = tmp_path / "update"  # (Beheer → Versie: tests/test_versie.py makes its folders)
    # Never GitHub from the tests (Beheer → Versie, the notice on Pakketten): no releases, unless a test says so.
    updates.forget()
    monkeypatch.setattr(updates, "_get", lambda: FakeResponse([]))
    access.forget()
    shiften.forget_werkgroepen()
    shiften.mend()
    library_views._sent.clear()
    yield
    access.forget()
    shiften.forget_werkgroepen()
    shiften.mend()


@pytest.fixture
def muziek(db):
    """Werkgroep Muziek, as migration 0003 seeds it from SHIFTEN_WERKGROEPEN (a transactional test flushes it)."""
    return Werkgroep.objects.get_or_create(slug="muziek", defaults={"name": "Muziek"})[0]


@pytest.fixture
def make_user(db):
    def make(email="lotte@vtk.be", **extra):
        from django.utils import timezone

        # Let in a moment ago (core.middleware asks again after access.RECHECK).
        extra.setdefault("access_checked_at", timezone.now())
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


#: The stems of a 0.7 separation (`fv4_sw`) with the dry vocals and the lead/backing parts.
SIX_STEMS = ("vocals", "drums", "bass", "guitar", "piano", "other", "vocals_dry", "vocals_lead", "vocals_backing",
             "vocals_lead_dry", "vocals_backing_dry")


def package_bytes(show_id="revue-2027", title="Revue 2027", songs=(("rosanna", "Rosanna", "Toto"),),
                  extra=None, manifest_override=None, stems=("bass", "vocals"), stems_gain=None):
    """A .maatwerkpakket as the desktop app makes it: per song a song file, its audio (FLAC) and an analysis
    folder with a stems manifest and its FLAC stems (`stems`: their roles; `stems_gain`: the manifest's, 0.7)."""
    buf = io.BytesIO()
    show_songs = []
    with zipfile.ZipFile(buf, "w") as z:
        for i, (song_key, song_title, artist) in enumerate(songs, 1):
            folder = f"nummers/{i:02} {song_title}"
            key = KEY if i == 1 else KEY[:-2] + f"{i:02}"  # each song its own audio (cache key)
            audio = flac(1.0, 330 + i)
            project = {"format": "maatwerk-project", "id": song_key, "title": song_title, "artist": artist,
                       "audio": {"kind": "single", "path": f"{song_key}.flac",
                                 "sha256": hashlib.sha256(audio).hexdigest()},
                       "analysis": {"folder": "analyse", "cache_key": key}}
            z.writestr(f"{folder}/{song_key}.maatwerk.json", json.dumps(project))
            z.writestr(f"{folder}/{song_key}.flac", audio)
            entry = f"{folder}/analyse/{key}"
            stem_files = {r: flac(1.0, {"bass": 110, "vocals": 660}.get(r, 200 + 50 * k)) for k, r in enumerate(stems)}
            manifest = {"stems": [{"role": r, "path": f"stems/{r}.flac",
                                   "sha256": hashlib.sha256(stem_files[r]).hexdigest()} for r in stems],
                        "alignment": {"shift_frames": 0, "sample_rate": 44100}}
            if stems_gain is not None:
                manifest["stems_gain"] = stems_gain
            z.writestr(f"{entry}/manifest.json", json.dumps(manifest))
            for r, data in stem_files.items():
                z.writestr(f"{entry}/stems/{r}.flac", data)
            z.writestr(f"{entry}/beats.json", "[]")
            show_songs.append({"id": song_key, "number": i, "path": f"{folder}/{song_key}.maatwerk.json"})
        manifest = {"format": "maatwerk-package", "version": 1, "show": {
            "format": "maatwerk-show", "version": 1, "id": show_id, "title": title, "songs": show_songs,
            "last_song": show_songs[0]["id"], "package": {"created": "2026-12-11T12:00:00Z", "app_version": "0.5.0"}}}
        if manifest_override is not None:
            manifest = manifest_override
        z.writestr("pakket.json", json.dumps(manifest))
        for name, data in (extra or {}).items():
            z.writestr(name, data)
    return buf.getvalue()
