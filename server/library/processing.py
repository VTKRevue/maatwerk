"""A package from the desktop app (crates/maatwerk/src/package.rs) on the server:

    pakket.json                                   {"format":"maatwerk-package","version":2,"show":{…}}
    nummers/<NN Title>/<song>.maatwerk.json       audio paths inside the folder, analysis.folder = "analyse"
    nummers/<NN Title>/<audio file>
    nummers/<NN Title>/analyse/<cache key>/…      manifest.json (the stems), stems/*.flac, grid, …

`inspect` reads the manifest and refuses anything unsafe before a byte is written (as package.rs's `inspect`):
absolute paths, `..`, backslashes, drive letters, links, names outside that layout, too much data. The paths inside
the song files and stems manifests (`audio.path`, `analysis.folder`, the cache key, `stems[].path`) are checked the
same way when they are used (`_rel`, `_within`): a package must not reach files outside its own folder. `process`
unpacks into DATA_DIR/packages/<pk>/show/, converts the lossless tracks (the song's audio and every stem of the
manifest, FLAC or WAV: no role list, so 0.7's six stems and the vocal extras a song offers too) to Opus with ffmpeg,
points the song file and the stems manifest at the .opus files, and makes the show's song list. Sizes per 4-minute
song (measured on a test song, 0.7): Demucs's four stems ±25 MB in Opus (±90 MB in FLAC); the six stems and the original
±40 MB (±85 MB). The vocal extras only travel when the maker offers them: the dry vocals ("reverb uit") ±5 MB more
(±13 MB), the lead/backing parts with their dry pair (four more tracks) ±20 MB more (±70 MB). On the sample in time,
WEB-CONCEPT §8. The browser version reads that folder as it read the test show (crates/mw-web/src/data.rs).
"""

import hashlib
import json
import logging
import os
import posixpath
import shutil
import stat
import subprocess
import zipfile
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

from django.conf import settings
from django.db import models, transaction
from django.db.models import F
from django.utils import timezone

from core.models import audit

from .models import Package, Show, Song

log = logging.getLogger(__name__)

FORMAT = "maatwerk-package"
#: `pakket.json` versions read (package.rs MIN_VERSION..=VERSION): 2 since 0.7 (six stems, vocal extras), the
#: same layout as 1.
VERSIONS = (1, 2)
MANIFEST = "pakket.json"
SONGS = "nummers"
#: Unpacked size accepted (a show of 15 songs in FLAC is ±2 GB with Demucs's stems, ±3 GB with 0.7's six stems and
#: every song's parts).
MAX_UNPACKED = 12 * 1024**3
#: Converted to Opus; anything else (mp3, ogg, m4a: already small) is served as it is.
LOSSLESS = {".flac", ".wav", ".wave", ".aif", ".aiff"}
#: Packages of a show kept unpacked: the current one and the one before (an open page may still load from it).
KEEP = 2
#: Audio file types (a package "zonder audio" leaves these out; the server takes them from the version online).
AUDIO = LOSSLESS | {".mp3", ".ogg", ".oga", ".opus", ".m4a", ".aac"}
#: pakket.json and a song file or stems manifest are read into memory: this much at most.
MAX_JSON = 8 * 1024**2
#: `pakket.json`'s mark of a package without audio (package.rs `NO_AUDIO_KEY`, in `show.package`).
NO_AUDIO_KEY = "zonder_audio"


class PackageError(Exception):
    """A package that cannot be used; the message is for the beheerder (Dutch)."""


def _safe_name(name: str) -> bool:
    if not name or name.startswith("/") or "\\" in name or ":" in name or "\0" in name:
        return False
    parts = name.rstrip("/").split("/")
    if any(p in ("", ".", "..") for p in parts):
        return False
    return name == MANIFEST or parts[0] == SONGS


def _rel(value) -> str | None:
    """A relative path from a song file or manifest, if it is one that stays inside its folder (as `_safe_name`)."""
    if not isinstance(value, str) or not value or value.startswith("/") or any(c in value for c in "\\:\0"):
        return None
    if any(p in ("", ".", "..") for p in value.split("/")):
        return None
    return value


def _within(root: Path, path: Path) -> Path:
    """`path` if it resolves inside `root` (links included), else PackageError."""
    r, target = root.resolve(), path.resolve()
    if r != target and r not in target.parents:
        raise PackageError(f"Het pakket verwijst naar een bestand buiten het pakket: {path.name!r}.")
    return path


def _hex64(value) -> str | None:
    """A cache key: 64 lowercase hex characters (cache::is_sha256_hex), else None."""
    if isinstance(value, str) and len(value) == 64 and all(c in "0123456789abcdef" for c in value):
        return value
    return None


def cache_key(project: dict) -> str | None:
    """A song's analysis cache key: `analysis.cache_key` (as package.rs and the web's data.rs), else the audio's
    sha256 (older song files)."""
    return _hex64((project.get("analysis") or {}).get("cache_key")) or _hex64((project.get("audio") or {}).get("sha256"))


def donor_key(project: dict) -> str | None:
    """How a package "zonder audio" finds a song's audio online: its cache key, else (a stems folder without an
    analysis) the song's id."""
    key = cache_key(project)
    if key is None and isinstance(project.get("id"), str) and project["id"].strip():
        key = "id:" + project["id"].strip()
    return key


def no_audio(show: dict) -> bool:
    """Whether the package leaves out its audio (`show.package.zonder_audio`)."""
    return bool((show.get("package") or {}).get(NO_AUDIO_KEY))


def _read_json(path: Path):
    if path.stat().st_size > MAX_JSON:
        raise PackageError(f"{path.name} is te groot.")
    return json.loads(path.read_text())


def inspect(path: Path) -> dict:
    """The package's `show` (from `pakket.json`), after checking every entry. Raises PackageError."""
    try:
        z = zipfile.ZipFile(path)
    except (zipfile.BadZipFile, OSError) as e:
        raise PackageError(f"Dit is geen Maatwerk-pakket (geen zip: {e}).") from e
    with z:
        total = 0
        names = set()
        for info in z.infolist():
            if not _safe_name(info.filename):
                raise PackageError(f"Het pakket bevat een onveilige naam: {info.filename!r}.")
            mode = info.external_attr >> 16
            if stat.S_ISLNK(mode):
                raise PackageError(f"Het pakket bevat een link: {info.filename!r}.")
            total += info.file_size
            names.add(info.filename)
        if total > MAX_UNPACKED:
            raise PackageError(f"Het pakket is uitgepakt te groot ({total / 1024**3:.1f} GB).")
        if MANIFEST not in names:
            raise PackageError("Dit is geen Maatwerk-pakket: pakket.json ontbreekt.")
        if z.getinfo(MANIFEST).file_size > MAX_JSON:
            raise PackageError("pakket.json is te groot.")
        try:
            manifest = json.loads(z.read(MANIFEST))
        except (ValueError, KeyError) as e:
            raise PackageError(f"pakket.json is onleesbaar ({e}).") from e
    if not isinstance(manifest, dict) or manifest.get("format") != FORMAT:
        raise PackageError("Dit is geen Maatwerk-pakket (onbekend formaat).")
    version = manifest.get("version")
    if version is None:
        raise PackageError("Dit pakket heeft geen versienummer.")
    if type(version) is not int or version not in VERSIONS:
        raise PackageError(f"Pakketversie {manifest.get('version')} is te nieuw voor deze server: werk hem bij.")
    show = manifest.get("show")
    if not isinstance(show, dict) or not isinstance(show.get("id"), str) or not show["id"].strip():
        raise PackageError("pakket.json heeft geen show met een id.")
    songs = show.get("songs")
    if not isinstance(songs, list) or not songs:
        raise PackageError("Het pakket bevat geen nummers.")
    for s in songs:
        if not isinstance(s, dict) or not isinstance(s.get("path"), str) or s["path"] not in names:
            raise PackageError(f"Een nummer van het pakket ontbreekt: {s.get('path') if isinstance(s, dict) else s!r}.")
    show["_unpacked"] = total
    return show


# --- What changed against the package before (data/index.json's `pakketten`, Beheer → Pakketten) ------------------
#
# Per song a few hashes of the parts a band member notices, read from the package as it was uploaded (so the same
# for a package "zonder audio", and for an old package whose unpacked folder is gone): the sections, the bar grid
# (with the score map: both change the bar numbers), the markers ("notities"), and the audio (by its checksums and
# the analysis, never by its paths: the server renames them to .opus). Mixer settings, loops and the playback state
# are the beheerder's own and do not count.

#: Order of `wat` in a change, as the contract lists them.
WAT = ("nieuw", "weg", "titel", "secties", "rooster", "notities", "audio")
#: Packages per show in data/index.json.
PAKKETTEN = 5


def _hash(value) -> str:
    return hashlib.sha256(json.dumps(value, sort_keys=True, ensure_ascii=False).encode()).hexdigest()[:16]


#: The stems of a Demucs separation: a song with exactly these keeps the audio hash it had before 0.7 (the summaries
#: in the database were made without the stem set).
DEMUCS_STEMS = ("bass", "drums", "other", "vocals")


def _audio_identity(project: dict, manifest: dict | None = None) -> dict:
    audio = project.get("audio") if isinstance(project.get("audio"), dict) else {}
    analysis = project.get("analysis") if isinstance(project.get("analysis"), dict) else {}
    tracks = [[str(t.get("role")), t.get("sha256") or posixpath.splitext(str(t.get("path")))[0]]
              for t in audio.get("tracks") or [] if isinstance(t, dict)]
    identity = {"kind": audio.get("kind", "single"), "sha256": audio.get("sha256"), "tracks": sorted(tracks),
                "cache_key": analysis.get("cache_key"), "stems_model": analysis.get("stems_model"),
                "lag": analysis.get("alignment_lag_frames")}
    # 0.7: the stem set (lead and backing added to a song, six stems instead of four) and the stem gain (the
    # manifest's, else the song file's). Only when there are stems and they differ from a Demucs song's, so the hash
    # of a Demucs song, a stems folder and a song without stems stays.
    stems = manifest.get("stems") if isinstance(manifest, dict) else None
    roles = (tuple(sorted({str(st.get("role")) for st in stems if isinstance(st, dict)}))
             if isinstance(stems, list) else ())
    # No stems (a stems folder, S3, or a song with beats only): as before 0.7 too.
    if roles and roles != DEMUCS_STEMS:
        identity["stems"] = list(roles)
    gain = manifest.get("stems_gain") if isinstance(manifest, dict) else None
    if gain is None:
        gain = analysis.get("stems_gain")
    if gain is not None:
        identity["stems_gain"] = gain
    return identity


def song_summary(project: dict, manifest: dict | None = None) -> dict:
    """The hashes `compare` compares for one song file (and its stems manifest, if it has one)."""
    return {"secties": _hash(project.get("sections") or []),
            "rooster": _hash([project.get("grid"), project.get("score_map")]),
            "notities": _hash(project.get("markers") or []),
            "audio": _hash(_audio_identity(project, manifest))}


def _zip_manifest(z: zipfile.ZipFile, song_path: str, project: dict) -> dict | None:
    """The song's stems manifest in the package (`<song folder>/<analysis.folder>/<cache key>/manifest.json`, as
    `_manifest_file`), or None when it has none (or an unusable one)."""
    folder = _rel((project.get("analysis") or {}).get("folder"))
    key = cache_key(project)
    if folder is None or key is None:
        return None
    name = posixpath.join(posixpath.dirname(song_path), folder, key, "manifest.json")
    try:
        info = z.getinfo(name)
        if info.file_size > MAX_JSON:
            return None
        manifest = json.loads(z.read(info))
    except (KeyError, ValueError):
        return None
    return manifest if isinstance(manifest, dict) else None


def summarise(path: Path) -> dict:
    """`{"songs": [{"key", "titel", hashes…}]}` of a package file (checked by `inspect` before, or uploaded and
    processed earlier). Raises PackageError when it cannot be read."""
    try:
        with zipfile.ZipFile(path) as z:
            manifest = json.loads(z.read(MANIFEST))
            songs = []
            for i, s in enumerate(manifest["show"]["songs"]):
                info = z.getinfo(s["path"])
                if info.file_size > MAX_JSON:
                    raise PackageError(f"{s['path']} is te groot.")
                project = json.loads(z.read(info))
                if not isinstance(project, dict):
                    raise PackageError(f"{s['path']} is geen songbestand.")
                stems_manifest = _zip_manifest(z, s["path"], project)
                songs.append({"key": str(s.get("id") or project.get("id") or i),
                              "titel": song_title(project, s["path"]), **song_summary(project, stems_manifest)})
    except (OSError, zipfile.BadZipFile, KeyError, TypeError, ValueError) as e:
        raise PackageError(f"Het pakket is onleesbaar ({type(e).__name__}).") from e
    return {"songs": songs}


def compare(before: dict | None, after: dict) -> list[dict]:
    """What changed from `before` (a summary; None: there is no package before, every song is new) to `after`:
    `[{"key", "titel", "wat": [...]}]` in `after`'s song order, then the songs that are gone; unchanged songs left
    out."""
    old = {s["key"]: s for s in (before or {}).get("songs") or []}
    out = []
    for s in after["songs"]:
        o = old.pop(s["key"], None)
        wat = ["nieuw"] if o is None else [w for w in WAT[2:] if o.get(w) != s.get(w)]
        if wat:
            out.append({"key": s["key"], "titel": s["titel"], "wat": wat})
    out += [{"key": k, "titel": o["titel"], "wat": ["weg"]} for k, o in old.items()]
    return out


def _package_before(package: Package, show_key: str) -> Package | None:
    """The show's newest ready (or replaced) package finished before `package`."""
    qs = Package.objects.filter(show__key=show_key, status__in=[Package.Status.READY, Package.Status.OLD]).exclude(
        pk=package.pk)
    if package.finished_at is not None:
        qs = qs.filter(finished_at__lt=package.finished_at)
    return qs.order_by("-finished_at").first()


def _changes_against(before: Package | None, summary: dict) -> list[dict]:
    if before is not None and (before.summary is None or "songs" not in before.summary):
        return []  # what came before is unknown: claim nothing
    return compare(before.summary if before else None, summary)


def package_after(package: Package) -> Package | None:
    """The show's oldest ready (or replaced) package finished after `package`: the one whose changes are against
    it."""
    if package.show_id is None or package.finished_at is None:
        return None
    return (Package.objects.filter(show_id=package.show_id, status__in=[Package.Status.READY, Package.Status.OLD],
                                   finished_at__gt=package.finished_at)
            .exclude(pk=package.pk).order_by("finished_at").first())


def recompare(package: Package | None) -> None:
    """`package`'s changes again, against the package now before it (the one before was deleted). The summaries
    are in the database, so this reads no files."""
    if package is None or package.summary is None or "songs" not in package.summary:
        return
    package.changes = _changes_against(_package_before(package, package.show.key), package.summary)
    package.save(update_fields=["changes"])


def fill_changes() -> int:
    """The summary and the changes of ready and replaced packages that have none yet (packages from before this
    existed; run at the worker's start). Oldest first, so each compares with a filled one. Returns how many."""
    n = 0
    for p in (Package.objects.filter(status__in=[Package.Status.READY, Package.Status.OLD], show__isnull=False)
              .filter(models.Q(summary__isnull=True) | models.Q(changes__isnull=True))
              .select_related("show").order_by("finished_at")):
        if p.summary is None:
            try:
                p.summary = summarise(p.original)
            except PackageError as e:
                p.summary = {"fout": str(e)}
        if p.changes is None:
            p.changes = _changes_against(_package_before(p, p.show.key), p.summary) if "songs" in p.summary else []
        p.save(update_fields=["summary", "changes"])
        n += 1
    return n


def _unpack(path: Path, dest: Path) -> None:
    """Every entry under `dest` (names already checked by `inspect`; checked again against `dest`)."""
    root = dest.resolve()
    with zipfile.ZipFile(path) as z:
        for info in z.infolist():
            if info.is_dir():
                continue
            target = (dest / info.filename).resolve()
            if root not in target.parents:
                raise PackageError(f"Onveilige naam: {info.filename!r}.")
            target.parent.mkdir(parents=True, exist_ok=True)
            with z.open(info) as src, open(target, "wb") as out:
                shutil.copyfileobj(src, out, 1 << 20)


def clean_title(name: str) -> str:
    """A file name as a song title, as the desktop app makes it (`controller::clean_title`): a leading track number
    ("01. ", "01 - ", "1.", "01 ") goes, runs of spaces become one ("01.  Trage Wals" → "Trage Wals"; "99 Luftballons",
    "1999" and "2-4-6-8 Motorway" stay)."""
    collapsed = " ".join(name.split())
    rest = collapsed.lstrip("0123456789")
    digits = len(collapsed) - len(rest)
    stripped = None
    if 1 <= digits <= 3:
        after = rest.lstrip()
        if after[:1] in (".", "-", "_", ")"):
            r = after[1:]
            if not r[:1].isdigit():
                stripped = r.lstrip(" -")
        elif collapsed.startswith("0") and digits == 2 and rest.startswith(" "):
            stripped = after
    if stripped is not None and stripped.strip():
        return stripped.strip()
    return collapsed


def song_title(project: dict, song_path: str) -> str:
    """The song's title: the project's, else its file name cleaned (as the desktop app: `package::title_of`)."""
    title = project.get("title")
    if isinstance(title, str) and title.strip():
        return " ".join(title.split())
    name = posixpath.basename(song_path)
    name = name[: -len(".maatwerk.json")] if name.endswith(".maatwerk.json") else posixpath.splitext(name)[0]
    return clean_title(name)


def _opus_name(rel: str) -> str:
    return posixpath.splitext(rel)[0] + ".opus"


def transcode(src: Path, dst: Path) -> None:
    """`src` as Ogg Opus at OPUS_BITRATE (48 kHz; the browser decodes it with the encoder delay removed)."""
    tmp = dst.with_suffix(".opus.tmp")
    cmd = [settings.FFMPEG, "-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i", str(src),
           "-vn", "-map_metadata", "-1", "-c:a", "libopus", "-b:a", settings.OPUS_BITRATE, "-vbr", "on",
           "-f", "ogg", str(tmp)]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=settings.TRANSCODE_TIMEOUT)
    except subprocess.TimeoutExpired as e:
        tmp.unlink(missing_ok=True)
        raise PackageError(f"Omzetten naar Opus duurde te lang voor {src.name}.") from e
    if r.returncode != 0:
        tmp.unlink(missing_ok=True)
        raise PackageError(f"Omzetten naar Opus mislukt voor {src.name}: {r.stderr.strip()[-300:]}")
    os.replace(tmp, dst)


def _manifest_file(root: Path, song_dir: Path, project: dict) -> Path | None:
    """The song's stems manifest (`<analysis.folder>/<cache key>/manifest.json`, as data.rs `manifest_path`), if the
    song has an analysis; checked to stay inside `root`."""
    folder = _rel((project.get("analysis") or {}).get("folder"))
    key = cache_key(project)
    if folder is None or key is None:
        return None
    return _within(root, song_dir / folder / key / "manifest.json")


def _audio_files(project: dict) -> list[tuple[str, dict, str]]:
    """The song's own audio, as (role, the dict holding its `path`, that path): the single file ("original") or
    the files of a stems folder (by their role)."""
    audio = project.get("audio") or {}
    kind = audio.get("kind", "single")
    if kind == "single":
        return [("original", audio, audio.get("path"))]
    if kind == "stems_folder":
        return [(str(t.get("role")), t, t.get("path")) for t in audio.get("tracks") or [] if isinstance(t, dict)]
    return []


class Donor:
    """The show's version online, per song by its analysis cache key: where a package "zonder audio" gets the
    audio it leaves out (the song's own audio by role, the analysis stems by role). Its files are linked (same
    disk), not copied."""

    def __init__(self, show_key: str):
        self.songs: dict[str, tuple[Path, dict, dict | None, Path | None]] = {}
        show = Show.objects.filter(key=show_key).select_related("current").first()
        p = show.current if show else None
        if p is None or p.status != Package.Status.READY or not p.root.is_dir():
            return
        for song in p.songs.all():
            try:
                f = _within(p.root, p.root / song.path)
                project = _read_json(f)
                key = donor_key(project)
                if key is None:
                    continue
                own = {role: _within(p.root, f.parent / rel)
                       for role, _d, rel in _audio_files(project) if _rel(rel) is not None}
                mf = _manifest_file(p.root, f.parent, project)
                manifest = _read_json(mf) if mf and mf.is_file() else None
            except (OSError, ValueError, PackageError):
                continue
            self.songs[key] = (f.parent, own, manifest, mf)

    def audio(self, key: str, role: str) -> Path | None:
        """The served audio file `role` ("original" for a single file) of the song with this cache key."""
        d = self.songs.get(key)
        f = d[1].get(role) if d else None
        return f if f is not None and f.is_file() else None

    def separated_again(self, key: str, manifest: dict) -> bool:
        """Whether the song with this cache key online has stems of another separation than `manifest`'s (another
        model, gain or alignment shift: a Redo on the same audio). Its stems must not be borrowed then."""
        d = self.songs.get(key)
        return bool(d and d[2]) and _separation(d[2]) != _separation(manifest)

    def stem(self, key: str, role: str) -> Path | None:
        """The served analysis stem `role` of the song with this cache key."""
        d = self.songs.get(key)
        if not d or not d[2]:
            return None
        for st in d[2].get("stems") or []:
            rel = _rel(st.get("path")) if isinstance(st, dict) else None
            if st.get("role") == role and rel is not None:
                f = d[3].parent / rel
                return f if f.is_file() else None
        return None


def _separation(manifest: dict) -> tuple:
    """What makes a song's stems these stems: the model, the gain applied to them, the alignment shift."""
    alignment = manifest.get("alignment") if isinstance(manifest.get("alignment"), dict) else {}
    return manifest.get("stems_model"), manifest.get("stems_gain"), alignment.get("shift_frames")


def _link(src: Path, dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.unlink(missing_ok=True)
    try:
        os.link(src, dst)
    except OSError:
        shutil.copyfile(src, dst)


#: The stem roles in Dutch, as the app names them (mw-core `TrackRole::label`; the vocal extras as the Sporen window).
ROLE_NAMES = {"vocals": "zang", "drums": "drums", "bass": "bas", "guitar": "gitaar", "piano": "piano", "other": "rest",
              "vocals_dry": "zang (reverb uit)", "vocals_lead": "lead", "vocals_backing": "backing",
              "vocals_lead_dry": "lead (reverb uit)", "vocals_backing_dry": "backing (reverb uit)"}


def role_name(role: str) -> str:
    """A stem role in Dutch ("bass" → "bas"); a role the app does not know (a stems folder's own name) as it is."""
    return ROLE_NAMES.get(role, role)


def _missing(title: str, what: str) -> PackageError:
    return PackageError(f"'{title}': {what} zit niet in dit pakket en staat ook niet online. "
                        "Upload een volledig pakket (met audio).")


def _song_plan(root: Path, song_path: str, donor: "Donor") -> tuple[dict, Path, list[tuple[Path, Path]], dict | None, Path | None]:
    """A song's project, its file, the conversions it needs and its stems manifest (rewritten in memory). Audio the
    package leaves out comes from `donor` (linked here at once); none there: PackageError. Every path the song file
    and the manifest give is checked to stay inside the package."""
    song_file = _within(root, root / song_path)
    project = _read_json(song_file)
    if not isinstance(project, dict):
        raise PackageError(f"{song_path} is geen songbestand.")
    song_dir = song_file.parent
    title = song_title(project, song_path)
    key = cache_key(project)
    dkey = donor_key(project)
    jobs = []
    for role, holder, value in _audio_files(project):
        rel = _rel(value)
        if rel is None:
            raise PackageError(f"'{title}': onveilig of ontbrekend audiopad {value!r}.")
        src = _within(root, song_dir / rel)
        if not src.is_file():
            have = donor.audio(dkey, role) if dkey else None
            if have is None:
                raise _missing(title, "de audio" if role == "original" else f"spoor {role_name(role)}")
            new_rel = posixpath.join(posixpath.dirname(rel), have.name)
            _link(have, _within(root, song_dir / new_rel))
            holder["path"] = new_rel
        elif posixpath.splitext(rel)[1].lower() in LOSSLESS:
            jobs.append((src, song_dir / _opus_name(rel)))
            holder["path"] = _opus_name(rel)
    manifest, manifest_file = None, _manifest_file(root, song_dir, project)
    if manifest_file is not None and manifest_file.is_file():
        manifest = _read_json(manifest_file)
        stems = manifest.get("stems") if isinstance(manifest, dict) else None
        for stem in stems if isinstance(stems, list) else []:
            if not isinstance(stem, dict):
                continue
            role = str(stem.get("role"))
            rel = _rel(stem.get("path"))
            if rel is None:
                raise PackageError(f"'{title}': onveilig of ontbrekend pad voor spoor {role_name(role)}.")
            src = _within(root, manifest_file.parent / rel)
            if not src.is_file():
                if donor.separated_again(key, manifest):
                    raise PackageError(f"'{title}': de sporen zijn opnieuw gescheiden: upload een volledig pakket "
                                       "(met audio).")
                have = donor.stem(key, role)
                if have is None:
                    raise _missing(title, f"spoor {role_name(role)}")
                new_rel = posixpath.join(posixpath.dirname(rel), have.name)
                _link(have, _within(root, manifest_file.parent / new_rel))
                stem["path"] = new_rel
            elif posixpath.splitext(rel)[1].lower() in LOSSLESS:
                jobs.append((src, manifest_file.parent / _opus_name(rel)))
                stem["path"] = _opus_name(rel)
    return project, song_file, jobs, manifest, manifest_file


def _set_progress(package: Package, text: str) -> None:
    package.progress = text
    if not Package.objects.filter(pk=package.pk).update(progress=text):
        raise PackageError("Het pakket werd verwijderd.")


def process(package: Package) -> None:
    """Unpacks and converts `package`; on success it becomes its show's current version. Errors end up in
    `package.error` (status FAILED), never as an exception."""
    try:
        _process(package)
    except PackageError as e:
        _fail(package, str(e))
    except Exception as e:  # noqa: BLE001: a broken package must not stop the worker
        log.exception("pakket %s", package.pk)
        _fail(package, f"Onverwachte fout: {e}")


def _fail(package: Package, message: str) -> None:
    package.status = Package.Status.FAILED
    package.error = message
    package.progress = ""
    package.finished_at = timezone.now()
    shutil.rmtree(package.root, ignore_errors=True)
    if not Package.objects.filter(pk=package.pk).update(
            status=package.status, error=message, progress="", finished_at=package.finished_at):
        # The row is gone (deleted in Beheer): nothing to report it on.
        log.warning("pakket %s is verwijderd tijdens de verwerking (%s)", package.pk, message)
        return
    audit(package.uploaded_by, "pakket", f"Pakket {package.name} mislukt: {message}")


def _process(package: Package) -> None:
    _set_progress(package, "Nakijken")
    show_info = inspect(package.original)
    summary = summarise(package.original)
    shutil.rmtree(package.root, ignore_errors=True)
    package.folder.mkdir(parents=True, exist_ok=True)
    free = shutil.disk_usage(package.folder).free
    if free < show_info["_unpacked"] + settings.DISK_RESERVE:
        raise PackageError(f"Te weinig vrije schijfruimte om uit te pakken ({free / 1024**3:.1f} GB vrij, "
                           f"{(show_info['_unpacked'] + settings.DISK_RESERVE) / 1024**3:.1f} GB nodig). "
                           "Verwijder oude pakketten in Beheer.")
    _set_progress(package, "Uitpakken")
    _unpack(package.original, package.root)

    plans = []
    donor = Donor(show_info["id"].strip())
    for i, s in enumerate(show_info["songs"]):
        project, song_file, jobs, manifest, manifest_file = _song_plan(package.root, s["path"], donor)
        plans.append((i, s, project, song_file, jobs, manifest, manifest_file))
    jobs = [j for p in plans for j in p[4]]
    done = 0
    _set_progress(package, f"Sporen omzetten naar Opus: 0 van {len(jobs)}")
    pool = ThreadPoolExecutor(max_workers=max(1, settings.TRANSCODE_JOBS))
    try:
        futures = [pool.submit(transcode, *j) for j in jobs]
        for f in as_completed(futures):
            f.result()  # the first failure ends the package (the rest is cancelled below)
            done += 1
            _set_progress(package, f"Sporen omzetten naar Opus: {done} van {len(jobs)}")
    finally:
        pool.shutdown(wait=True, cancel_futures=True)
    # The lossless files are not served any more (the original package keeps them).
    for src, _dst in jobs:
        src.unlink(missing_ok=True)

    songs = []
    for i, s, project, song_file, _jobs, manifest, manifest_file in plans:
        song_file.write_text(json.dumps(project, indent=2, ensure_ascii=False) + "\n")
        if manifest is not None:
            manifest_file.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n")
        songs.append(Song(
            package=package, key=str(s.get("id") or project.get("id") or i), order=i,
            number=s.get("number") if isinstance(s.get("number"), int) else None,
            title=song_title(project, s["path"]),
            artist=str(project.get("artist") or ""), path=s["path"],
        ))
    served = sum(f.stat().st_size for f in package.root.rglob("*") if f.is_file())  # linked files too: what it serves
    package_info = show_info.get("package") or {}
    with transaction.atomic():
        show, _ = Show.objects.get_or_create(key=show_info["id"].strip(),
                                             defaults={"title": str(show_info.get("title") or show_info["id"])})
        show.title = str(show_info.get("title") or show.title)
        Song.objects.filter(package=package).delete()
        Song.objects.bulk_create(songs)
        package.show = show
        package.status = Package.Status.READY
        package.progress = ""
        package.error = ""
        package.finished_at = timezone.now()
        package.served_bytes = served
        package.created = str(package_info.get("created") or "")[:40]
        package.app_version = str(package_info.get("app_version") or "")[:40]
        package.last_song = str(show_info.get("last_song") or "")[:100]
        package.no_audio = no_audio(show_info)
        package.summary = summary
        package.changes = _changes_against(_package_before(package, show.key), summary)
        package.save(force_update=True)  # never inserted again when it was deleted meanwhile
        show.current = package
        show.save()
    audit(package.uploaded_by, "pakket",
          f"Pakket {package.name} staat online: {show.title}, {len(songs)} nummers ({served / 1e6:.0f} MB).")
    _retire_old(show)


def _retire_old(show: Show) -> None:
    """Older packages of the show: unpacked folders beyond KEEP removed (their originals stay)."""
    ready = list(show.packages.filter(status__in=[Package.Status.READY, Package.Status.OLD])
                 .order_by("-finished_at"))
    for p in ready[1:]:
        if p.status != Package.Status.OLD:
            p.status = Package.Status.OLD
            p.save(update_fields=["status"])
    for p in ready[KEEP:]:
        shutil.rmtree(p.root, ignore_errors=True)


#: A package whose processing was interrupted (the worker stopped or crashed) this many times fails: it must not
#: block the packages after it.
MAX_ATTEMPTS = 2


def requeue_interrupted() -> None:
    """At the worker's start: packages it was processing when it stopped are tried again, or fail after
    MAX_ATTEMPTS."""
    for p in Package.objects.filter(status=Package.Status.BUSY):
        if p.attempts >= MAX_ATTEMPTS:
            _fail(p, "De verwerking werd telkens onderbroken (te weinig geheugen?). Probeer het opnieuw of meld het.")
        else:
            p.status = Package.Status.WAITING
            p.progress = ""
            p.save(update_fields=["status", "progress"])


def next_waiting() -> Package | None:
    """Claims the oldest waiting package (one worker at a time per package)."""
    with transaction.atomic():
        p = Package.objects.filter(status=Package.Status.WAITING).order_by("uploaded_at").first()
        if p is None:
            return None
        claimed = (Package.objects.filter(pk=p.pk, status=Package.Status.WAITING)
                   .update(status=Package.Status.BUSY, attempts=F("attempts") + 1))
    if not claimed:
        return None
    p.refresh_from_db()
    return p
