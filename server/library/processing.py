"""A package from the desktop app (crates/maatwerk/src/package.rs) on the server:

    pakket.json                                   {"format":"maatwerk-package","version":1,"show":{…}}
    nummers/<NN Title>/<song>.maatwerk.json       audio paths inside the folder, analysis.folder = "analyse"
    nummers/<NN Title>/<audio file>
    nummers/<NN Title>/analyse/<cache key>/…      manifest.json (the stems), stems/*.flac, grid, …

`inspect` reads the manifest and refuses anything unsafe before a byte is written (as package.rs's `inspect`):
absolute paths, `..`, backslashes, drive letters, links, names outside that layout, too much data. `process`
unpacks into DATA_DIR/packages/<pk>/show/, converts the lossless tracks (the song's audio and the stems, FLAC or
WAV) to Opus with ffmpeg (±25 MB per song instead of ±90 MB; on the sample in time, WEB-CONCEPT §8), points the
song file and the stems manifest at the .opus files, and makes the show's song list. The browser version reads that
folder as it read the test show (crates/mw-web/src/data.rs).
"""

import json
import logging
import os
import posixpath
import shutil
import stat
import subprocess
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from django.conf import settings
from django.db import transaction
from django.utils import timezone

from core.models import audit

from .models import Package, Show, Song

log = logging.getLogger(__name__)

FORMAT = "maatwerk-package"
VERSION = 1
MANIFEST = "pakket.json"
SONGS = "nummers"
#: Unpacked size accepted (a show of 15 songs in FLAC is ±2 GB).
MAX_UNPACKED = 12 * 1024**3
#: Converted to Opus; anything else (mp3, ogg, m4a: already small) is served as it is.
LOSSLESS = {".flac", ".wav", ".wave", ".aif", ".aiff"}
#: Packages of a show kept unpacked: the current one and the one before (an open page may still load from it).
KEEP = 2


class PackageError(Exception):
    """A package that cannot be used; the message is for the beheerder (Dutch)."""


def _safe_name(name: str) -> bool:
    if not name or name.startswith("/") or "\\" in name or ":" in name or "\0" in name:
        return False
    parts = name.rstrip("/").split("/")
    if any(p in ("", ".", "..") for p in parts):
        return False
    return name == MANIFEST or parts[0] == SONGS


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
        try:
            manifest = json.loads(z.read(MANIFEST))
        except (ValueError, KeyError) as e:
            raise PackageError(f"pakket.json is onleesbaar ({e}).") from e
    if not isinstance(manifest, dict) or manifest.get("format") != FORMAT:
        raise PackageError("Dit is geen Maatwerk-pakket (onbekend formaat).")
    if manifest.get("version") != VERSION:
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
    return show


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


def _opus_name(rel: str) -> str:
    return posixpath.splitext(rel)[0] + ".opus"


def transcode(src: Path, dst: Path) -> None:
    """`src` as Ogg Opus at OPUS_BITRATE (48 kHz; the browser decodes it with the encoder delay removed)."""
    tmp = dst.with_suffix(".opus.tmp")
    cmd = [settings.FFMPEG, "-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i", str(src),
           "-vn", "-map_metadata", "-1", "-c:a", "libopus", "-b:a", settings.OPUS_BITRATE, "-vbr", "on",
           "-f", "ogg", str(tmp)]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0:
        tmp.unlink(missing_ok=True)
        raise PackageError(f"Omzetten naar Opus mislukt voor {src.name}: {r.stderr.strip()[-300:]}")
    os.replace(tmp, dst)


def _song_plan(root: Path, song_path: str) -> tuple[dict, Path, list[tuple[Path, Path]], dict | None, Path | None]:
    """A song's project, its file, the conversions it needs and its stems manifest (rewritten in memory)."""
    song_file = root / song_path
    project = json.loads(song_file.read_text())
    song_dir = song_file.parent
    jobs = []
    audio = project.get("audio") or {}
    if audio.get("kind", "single") == "single" and isinstance(audio.get("path"), str):
        rel = audio["path"]
        if posixpath.splitext(rel)[1].lower() in LOSSLESS and (song_dir / rel).is_file():
            jobs.append((song_dir / rel, song_dir / _opus_name(rel)))
            audio["path"] = _opus_name(rel)
    manifest, manifest_file = None, None
    folder = (project.get("analysis") or {}).get("folder")
    key = audio.get("sha256")
    if isinstance(folder, str) and isinstance(key, str):
        manifest_file = song_dir / folder / key / "manifest.json"
        if manifest_file.is_file():
            manifest = json.loads(manifest_file.read_text())
            for stem in manifest.get("stems") or []:
                rel = stem.get("path")
                if isinstance(rel, str) and posixpath.splitext(rel)[1].lower() in LOSSLESS:
                    src = manifest_file.parent / rel
                    if src.is_file():
                        jobs.append((src, manifest_file.parent / _opus_name(rel)))
                        stem["path"] = _opus_name(rel)
    return project, song_file, jobs, manifest, manifest_file


def _set_progress(package: Package, text: str) -> None:
    package.progress = text
    package.save(update_fields=["progress"])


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
    package.save(update_fields=["status", "error", "progress", "finished_at"])
    shutil.rmtree(package.root, ignore_errors=True)
    audit(package.uploaded_by, "pakket", f"Pakket {package.name} mislukt: {message}")


def _process(package: Package) -> None:
    _set_progress(package, "Nakijken")
    show_info = inspect(package.original)
    shutil.rmtree(package.root, ignore_errors=True)
    _set_progress(package, "Uitpakken")
    _unpack(package.original, package.root)

    plans = []
    for i, s in enumerate(show_info["songs"]):
        project, song_file, jobs, manifest, manifest_file = _song_plan(package.root, s["path"])
        plans.append((i, s, project, song_file, jobs, manifest, manifest_file))
    jobs = [j for p in plans for j in p[4]]
    done = 0
    _set_progress(package, f"Sporen omzetten naar Opus: 0 van {len(jobs)}")
    with ThreadPoolExecutor(max_workers=max(1, settings.TRANSCODE_JOBS)) as pool:
        for _ in pool.map(lambda j: transcode(*j), jobs):
            done += 1
            _set_progress(package, f"Sporen omzetten naar Opus: {done} van {len(jobs)}")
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
            title=str(project.get("title") or s.get("id") or posixpath.basename(s["path"])),
            artist=str(project.get("artist") or ""), path=s["path"],
        ))
    served = sum(f.stat().st_size for f in package.root.rglob("*") if f.is_file())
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
        package.save()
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


def next_waiting() -> Package | None:
    """Claims the oldest waiting package (one worker at a time per package)."""
    with transaction.atomic():
        p = Package.objects.filter(status=Package.Status.WAITING).order_by("uploaded_at").first()
        if p is None:
            return None
        claimed = Package.objects.filter(pk=p.pk, status=Package.Status.WAITING).update(status=Package.Status.BUSY)
    if not claimed:
        return None
    p.refresh_from_db()
    return p
