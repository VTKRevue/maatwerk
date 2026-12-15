"""What changed per package (data/index.json's `pakketten`, Beheer → Pakketten) and the première (web-d.md)."""

from datetime import timedelta

from django.utils import timezone

from library import processing
from library.models import Package, Show
from tests.conftest import SIX_STEMS, package_bytes
from tests.test_packages import rewrite, run_worker, upload, without_audio

ROSANNA, WALS, AFRICA = ("rosanna", "Rosanna", "Toto"), ("trage-wals", "Trage Wals", "Testartiest"), \
    ("africa", "Africa", "Toto")


def edit(song_key, **fields):
    """A rewrite() change that sets `fields` in the song file of `song_key`."""
    def change(name, j):
        if name.endswith(f"/{song_key}.maatwerk.json"):
            for k, v in fields.items():
                if isinstance(v, dict) and isinstance(j.get(k), dict):
                    j[k].update(v)
                else:
                    j[k] = v
    return change


def put_online(client, data):
    upload(client, data)
    run_worker()
    p = Package.objects.latest("pk")
    assert p.status == Package.Status.READY, p.error
    return p


def index_show(client):
    [show] = client.get("/data/index.json").json()["shows"]
    return show


def test_each_package_says_what_changed_against_the_one_before(beheer_client):
    first = put_online(beheer_client, package_bytes(songs=(ROSANNA, WALS)))
    assert first.changes == [{"key": "rosanna", "titel": "Rosanna", "wat": ["nieuw"]},
                             {"key": "trage-wals", "titel": "Trage Wals", "wat": ["nieuw"]}]
    # Sections and a marker in Rosanna, Trage Wals gone, Africa new; the mixer and loops do not count.
    second = put_online(beheer_client, rewrite(package_bytes(songs=(ROSANNA, AFRICA)), edit(
        "rosanna", sections=[{"at": 12.4, "name": "Verse 1", "color": "#4a90d9"}],
        markers=[{"at": 30.0, "text": "gitaar dubbel?"}], loops=[{"start": 1.0, "end": 2.0}],
        tracks=[{"id": "bass", "role": "bass", "gain_db": 3.0}])))
    assert second.changes == [{"key": "rosanna", "titel": "Rosanna", "wat": ["secties", "notities"]},
                              {"key": "africa", "titel": "Africa", "wat": ["nieuw"]},
                              {"key": "trage-wals", "titel": "Trage Wals", "wat": ["weg"]}]
    # Another title, the grid, a new separation; the sections as before.
    third = put_online(beheer_client, rewrite(package_bytes(songs=(ROSANNA, AFRICA)), edit(
        "rosanna", title="Rosanna (kort)", sections=[{"at": 12.4, "name": "Verse 1", "color": "#4a90d9"}],
        markers=[{"at": 30.0, "text": "gitaar dubbel?"}], grid={"beats": [0.5, 1.0], "first_number": 1},
        analysis={"stems_model": "htdemucs_6s"})))
    assert third.changes == [{"key": "rosanna", "titel": "Rosanna (kort)", "wat": ["titel", "rooster", "audio"]}]

    show = index_show(beheer_client)
    assert [p["id"] for p in show["pakketten"]] == [third.pk, second.pk, first.pk]
    assert show["pakketten"][0]["wijzigingen"] == third.changes
    assert show["pakketten"][2]["klaar"] == first.finished_at.isoformat()
    assert show["premiere"] is None

    page = beheer_client.get("/beheer/pakketten/").content.decode()
    for line in ("Nieuw: Rosanna, Trage Wals", "Secties: Rosanna", "Nieuw: Africa", "Weg: Trage Wals",
                 "Andere titel: Rosanna (kort)", "Maatrooster: Rosanna (kort)", "Audio: Rosanna (kort)"):
        assert line in page, line


def test_a_package_without_audio_and_without_changes(beheer_client):
    full = package_bytes(songs=(ROSANNA, WALS))
    put_online(beheer_client, full)
    second = put_online(beheer_client, without_audio(full))
    assert second.changes == []  # same checksums: the audio did not change
    assert "Niets veranderd aan de nummers" in beheer_client.get("/beheer/pakketten/").content.decode()


def test_packages_from_before_get_their_changes_once(beheer_client):
    first = put_online(beheer_client, package_bytes(songs=(ROSANNA,)))
    second = put_online(beheer_client, package_bytes(songs=(ROSANNA, WALS)))
    expected = second.changes
    Package.objects.update(summary=None, changes=None)
    assert processing.fill_changes() == 2
    second.refresh_from_db()
    assert second.changes == expected == [{"key": "trage-wals", "titel": "Trage Wals", "wat": ["nieuw"]}]
    assert processing.fill_changes() == 0  # once
    # An original that is gone: nothing known about it, nor about what changed after it.
    Package.objects.update(summary=None, changes=None)
    first.original.unlink()
    processing.fill_changes()
    first.refresh_from_db()
    second.refresh_from_db()
    assert "fout" in first.summary and (first.changes, second.changes) == ([], [])
    assert processing.fill_changes() == 0
    # Not known yet (the worker did not run): an empty list, never an error.
    Package.objects.update(summary=None, changes=None)
    assert index_show(beheer_client)["pakketten"][0]["wijzigingen"] == []


def test_the_index_has_the_last_five_packages(beheer_client):
    show = Show.objects.create(key="revue-2027", title="Revue 2027")
    now = timezone.now()
    packages = [Package.objects.create(show=show, name=f"{i}", status=Package.Status.OLD,
                                       finished_at=now - timedelta(hours=10 - i),
                                       changes=[{"key": "x", "titel": "X", "wat": ["secties"]}]) for i in range(7)]
    Package.objects.create(show=show, name="mislukt", status=Package.Status.FAILED, finished_at=now)
    current = packages[-1]
    current.status = Package.Status.READY
    current.save()
    show.current = current
    show.save()
    show_json = index_show(beheer_client)
    assert [p["id"] for p in show_json["pakketten"]] == [p.pk for p in reversed(packages[2:])]
    # The package before the oldest listed: a browser that saw an older one misses changes.
    assert show_json["vorige"] == packages[1].pk
    for p in packages[:2]:
        p.delete()
    assert index_show(beheer_client)["vorige"] is None  # the list goes back to the start


def test_deleting_a_package_compares_the_next_one_with_the_one_before(beheer_client):
    first = put_online(beheer_client, package_bytes(songs=(ROSANNA,)))
    middle = put_online(beheer_client, package_bytes(songs=(ROSANNA, WALS)))
    last = put_online(beheer_client, package_bytes(songs=(ROSANNA, WALS, AFRICA)))
    assert last.changes == [{"key": "africa", "titel": "Africa", "wat": ["nieuw"]}]
    assert index_show(beheer_client)["vorige"] is None
    beheer_client.post(f"/beheer/pakketten/{middle.pk}/verwijderen/")
    assert not Package.objects.filter(pk=middle.pk).exists()
    last.refresh_from_db()
    assert last.changes == [{"key": "trage-wals", "titel": "Trage Wals", "wat": ["nieuw"]},
                            {"key": "africa", "titel": "Africa", "wat": ["nieuw"]}]
    # The oldest gone: the next one has none before it, every song is new.
    beheer_client.post(f"/beheer/pakketten/{first.pk}/verwijderen/")
    last.refresh_from_db()
    assert [c["wat"] for c in last.changes] == [["nieuw"]] * 3


def test_the_premiere_is_set_in_beheer(beheer_client, client, make_user):
    put_online(beheer_client, package_bytes())
    show = Show.objects.get()
    day = timezone.localdate() + timedelta(days=90)
    r = beheer_client.post(f"/beheer/shows/{show.pk}/premiere/", {"premiere": day.isoformat()})
    assert r.status_code == 302
    show.refresh_from_db()
    assert show.premiere == day
    assert index_show(beheer_client)["premiere"] == day.isoformat()
    assert f'value="{day.isoformat()}"' in beheer_client.get("/beheer/pakketten/").content.decode()
    # A wrong date changes nothing; empty clears it.
    beheer_client.post(f"/beheer/shows/{show.pk}/premiere/", {"premiere": "14/03/2027"})
    show.refresh_from_db()
    assert show.premiere == day
    beheer_client.post(f"/beheer/shows/{show.pk}/premiere/", {"premiere": ""})
    show.refresh_from_db()
    assert show.premiere is None and index_show(beheer_client)["premiere"] is None
    # Beheerders only.
    client.force_login(make_user())
    assert client.post(f"/beheer/shows/{show.pk}/premiere/", {"premiere": "2027-03-14"}).status_code == 403
    show.refresh_from_db()
    assert show.premiere is None


def test_compare_is_pure():
    a = {"songs": [{"key": "a", "titel": "A", "secties": "1", "rooster": "1", "notities": "1", "audio": "1"}]}
    assert processing.compare(a, a) == []
    assert processing.compare(None, a) == [{"key": "a", "titel": "A", "wat": ["nieuw"]}]
    b = {"songs": [{**a["songs"][0], "titel": "B", "audio": "2"}]}
    assert processing.compare(a, b) == [{"key": "a", "titel": "B", "wat": ["titel", "audio"]}]
    assert processing.compare(a, {"songs": []}) == [{"key": "a", "titel": "A", "wat": ["weg"]}]


def test_the_audio_changes_with_the_stem_set_and_the_stem_gain(beheer_client):
    # 0.7: the parts added to a song (same model, same audio), a new gain: "audio" changed; the same again: nothing.
    put_online(beheer_client, package_bytes(stems=SIX_STEMS[:7], stems_gain=0.724))
    second = put_online(beheer_client, package_bytes(stems=SIX_STEMS, stems_gain=0.724))
    assert second.changes == [{"key": "rosanna", "titel": "Rosanna", "wat": ["audio"]}]
    third = put_online(beheer_client, package_bytes(stems=SIX_STEMS, stems_gain=0.8))
    assert third.changes == [{"key": "rosanna", "titel": "Rosanna", "wat": ["audio"]}]
    assert put_online(beheer_client, package_bytes(stems=SIX_STEMS, stems_gain=0.8)).changes == []


def test_a_demucs_song_keeps_the_audio_hash_it_had_before_the_stem_set_counted():
    project = {"audio": {"kind": "single", "sha256": "ab"},
               "analysis": {"cache_key": "ab", "stems_model": "htdemucs_ft"}}
    demucs = {"stems": [{"role": r, "path": f"stems/{r}.flac"} for r in ("vocals", "drums", "bass", "other")]}
    # As 0.6 computed it (the song file only).
    before = processing._hash({"kind": "single", "sha256": "ab", "tracks": [], "cache_key": "ab",
                               "stems_model": "htdemucs_ft", "lag": None})
    assert processing.song_summary(project, demucs)["audio"] == before
    assert processing.song_summary(project)["audio"] == before
    six = {"stems": [{"role": r, "path": f"stems/{r}.flac"} for r in SIX_STEMS[:6]]}
    assert processing.song_summary(project, six)["audio"] != before
    # The gain from the song file when the manifest has none.
    with_gain = {**project, "analysis": {**project["analysis"], "stems_gain": 0.9}}
    assert processing.song_summary(with_gain, demucs)["audio"] != before


def test_a_song_without_analysis_stems_keeps_its_hash_too():
    # Review of 0.7 (F1 item 2): a stems folder (S3: its stems are the song's audio) and a song with only beats have
    # a manifest without stems: their hash is the one 0.6 made.
    beats_only = {"audio": {"kind": "single", "sha256": "ab"}, "analysis": {"cache_key": "ab"}}
    before = processing._hash({"kind": "single", "sha256": "ab", "tracks": [], "cache_key": "ab",
                               "stems_model": None, "lag": None})
    assert processing.song_summary(beats_only, {"stems": [], "beats": "beats.json"})["audio"] == before
    assert processing.song_summary(beats_only, {"beats": "beats.json"})["audio"] == before
    s3 = {"audio": {"kind": "stems_folder", "tracks": [{"role": "bass", "path": "sporen/Bass.wav", "sha256": "b1"}]},
          "analysis": {"cache_key": "cd"}}
    before = processing._hash({"kind": "stems_folder", "sha256": None, "tracks": [["bass", "b1"]], "cache_key": "cd",
                               "stems_model": None, "lag": None})
    assert processing.song_summary(s3, {"stems": []})["audio"] == before
