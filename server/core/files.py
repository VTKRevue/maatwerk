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
    ".maatwerkpakket": "application/zip",
}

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


def file_response(request, path: Path, *, cache: str = IMMUTABLE, filename: str | None = None):
    st = path.stat()
    etag = f'"{st.st_mtime_ns:x}-{st.st_size:x}"'
    if request.headers.get("If-None-Match") == etag:
        r = HttpResponseNotModified()
        r["ETag"] = etag
        r["Cache-Control"] = cache
        return r
    content_type = TYPES.get(path.suffix.lower()) or mimetypes.guess_type(path.name)[0] or "application/octet-stream"
    r = StreamingHttpResponse(_chunks(path), content_type=content_type)
    r["Content-Length"] = str(st.st_size)
    r["ETag"] = etag
    r["Cache-Control"] = cache
    if filename:
        r["Content-Disposition"] = content_disposition_header(True, filename)
    return r
