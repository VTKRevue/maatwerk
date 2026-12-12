"""Which version runs: the browser version's own (`version.json` in WEB_DIR, written by scripts/web-build.sh and
the Docker build: Cargo.toml's version, as the app knows it) and since when this process runs."""

import json

from django.conf import settings
from django.utils import timezone

#: When this process started (core.apps imports this module at start-up).
STARTED = timezone.now()


def web_version() -> str:
    """The web bundle's version, "" when it does not say (a local build from before version.json)."""
    try:
        data = json.loads((settings.WEB_DIR / "version.json").read_text())
    except (OSError, ValueError):
        return ""
    v = data.get("version") if isinstance(data, dict) else None
    return v.strip()[:40] if isinstance(v, str) else ""
