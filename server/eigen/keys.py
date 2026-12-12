"""Which keys of the browser version's store the server keeps (docs/agents/web-a.md): one place for the rule."""

import re

#: The synced store keys: a song copy and its base fingerprint, EQ presets, the keymap, the last session and the
#: practice counts (phase D's start screen).
#: `maatwerk/settings.toml` is not among them: it holds per-device things.
SYNCED = re.compile(r"^maatwerk/(?:(?:song|basis)/[^/]+/[^/]+|eq-presets/[^/]+\.json|keymap\.toml|sessie\.json|oefenen\.json)$")
MAX_KEY = 300


def valid(key: str) -> bool:
    """Whether the server keeps `key`: a synced key of at most MAX_KEY characters, without control characters,
    with no segment empty, `.` or `..`."""
    if not key or len(key) > MAX_KEY or not SYNCED.match(key):
        return False
    if any(ord(c) < 0x20 or 0x7F <= ord(c) <= 0x9F for c in key):
        return False
    return all(seg not in ("", ".", "..") for seg in key.split("/"))
