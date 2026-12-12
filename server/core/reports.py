"""The browser version's reports as files: DATA_DIR/reports/<kind>-<YYYY-MM>.jsonl, one JSON line each with who sent
it (library.views: `POST report`, `POST log`). Writers and the rewrites below take the file's lock (two web workers).
A month's file goes a year after that month ended (core.retention); removing an account takes its address out."""

import fcntl
import json
import re
from datetime import date
from pathlib import Path

from django.conf import settings

NAME = re.compile(r"^[a-z]+-(\d{4})-(\d{2})\.jsonl$")


def folder() -> Path:
    return settings.DATA_DIR / "reports"


def append(kind: str, line: str, month: str) -> None:
    f_ = folder()
    f_.mkdir(exist_ok=True)
    with open(f_ / f"{kind}-{month}.jsonl", "a", encoding="utf-8") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        f.write(line + "\n")


def _month_end(year: int, month: int) -> date:
    return date(year + (month == 12), month % 12 + 1, 1)


def remove_older(before: date) -> list[Path]:
    """The files whose whole month lies before `before` (its last day included); returns them."""
    removed = []
    if not folder().is_dir():
        return removed
    for p in sorted(folder().iterdir()):
        m = NAME.match(p.name)
        if m and _month_end(int(m.group(1)), int(m.group(2))) <= before:
            p.unlink(missing_ok=True)
            removed.append(p)
    return removed


def lines_of(email: str) -> list[dict]:
    """Every line sent by `email`, oldest file first, each with the file it is in ("bestand"): for Mijn gegevens'
    download."""
    out = []
    if not email or not folder().is_dir():
        return out
    needle = json.dumps(email, ensure_ascii=False)
    for p in sorted(folder().glob("*.jsonl")):
        with open(p, encoding="utf-8") as f:
            fcntl.flock(f, fcntl.LOCK_SH)
            text = f.read()
        if needle not in text:
            continue
        for line in text.splitlines():
            try:
                data = json.loads(line)
            except ValueError:
                continue
            if isinstance(data, dict) and data.get("user") == email:
                out.append({"bestand": p.name, **data})
    return out


def anonymise(email: str) -> int:
    """Every line sent by `email` keeps its content without the address ("user": null); returns how many."""
    n = 0
    if not email or not folder().is_dir():
        return n
    needle = json.dumps(email, ensure_ascii=False)
    for p in sorted(folder().glob("*.jsonl")):
        with open(p, "r+", encoding="utf-8") as f:
            fcntl.flock(f, fcntl.LOCK_EX)
            text = f.read()
            if needle not in text:
                continue
            out = []
            for line in text.splitlines():
                try:
                    data = json.loads(line)
                except ValueError:
                    out.append(line)
                    continue
                if isinstance(data, dict) and data.get("user") == email:
                    data["user"] = None
                    line = json.dumps(data, ensure_ascii=False)
                    n += 1
                out.append(line)
            f.seek(0)
            f.write("".join(x + "\n" for x in out))
            f.truncate()
    return n
