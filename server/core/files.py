"""Files from disk as streamed responses that do not hold a worker: under ASGI an async generator reads the file
in chunks off the event loop, so one worker serves many downloads at once (a sync FileResponse would be read
whole into memory, or serialised, by Django's ASGI handler)."""

import asyncio
import mimetypes
from pathlib import Path

from django.http import HttpResponseNotModified, StreamingHttpResponse
from django.utils.http import content_disposition_header

CHUNK = 1 << 20
TYPES = {
    ".opus": "audio/ogg",
    ".ogg": "audio/ogg",
    ".mp3": "audio/mpeg",
    ".flac": "audio/flac",
    ".wav": "audio/wav",
    ".m4a": "audio/mp4",
    ".json": "application/json",
    ".wasm": "application/wasm",
    ".js": "text/javascript",
    ".html": "text/html; charset=utf-8",
    ".webp": "image/webp",
    ".css": "text/css; charset=utf-8",  # the top bar's (web/site/bar.css)
    ".woff2": "font/woff2",
    ".maatwerkpakket": "application/zip",
}

#: A package's files are the uploader's: only these types are served as what they are (audio, the song files,
#: manifests); anything else is a download that cannot run as a page on this origin (revue.vtk.be also serves
#: Shiften).
DATA_TYPES = {".opus", ".ogg", ".mp3", ".flac", ".wav", ".m4a", ".json"}

#: Versioned URLs (a package's files: data/p<pk>/…): cached for good.
IMMUTABLE = "private, max-age=31536000, immutable"
#: Same URL, new content possible (the app's files): asked again each time, mostly answered with 304.
REVALIDATE = "no-cache"


async def _chunks(path: Path):
    f = await asyncio.to_thread(open, path, "rb")
    try:
        while chunk := await asyncio.to_thread(f.read, CHUNK):
            yield chunk
    finally:
        await asyncio.to_thread(f.close)


def _matches(if_none_match: str, etag: str) -> bool:
    """Weak comparison (RFC 9110 §13.1.2): a proxy that compresses the response makes its ETag weak (W/"…")."""
    tags = [t.strip().removeprefix("W/") for t in if_none_match.split(",")]
    return "*" in tags or etag in tags


def file_response(request, path: Path, *, cache: str = IMMUTABLE, filename: str | None = None,
                  untrusted: bool = False):
    st = path.stat()
    etag = f'"{st.st_mtime_ns:x}-{st.st_size:x}"'
    if _matches(request.headers.get("If-None-Match", ""), etag):
        r = HttpResponseNotModified()
        r["ETag"] = etag
        r["Cache-Control"] = cache
        return r
    suffix = path.suffix.lower()
    if untrusted and suffix not in DATA_TYPES:
        content_type, filename = "application/octet-stream", filename or path.name
    else:
        content_type = TYPES.get(suffix) or mimetypes.guess_type(path.name)[0] or "application/octet-stream"
    r = StreamingHttpResponse(_chunks(path), content_type=content_type)
    r["Content-Length"] = str(st.st_size)
    r["ETag"] = etag
    r["Cache-Control"] = cache
    if untrusted:
        r["Content-Security-Policy"] = "sandbox"
    if filename:
        r["Content-Disposition"] = content_disposition_header(True, filename)
    return r
