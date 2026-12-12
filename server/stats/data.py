"""The statistics' bookkeeping: an aggregate of sessions (summed, so a month's live sessions and its folded totals
add up), the keyed per-period codes that count people without keeping who, and the daily purge."""

import hashlib
import hmac
import math
from datetime import date, datetime, timedelta

from django.conf import settings
from django.db import transaction
from django.db.models import Count
from django.utils import timezone

from .models import MonthTotal, Session, UserCount, UserMark

#: Sessions are kept this many days, then folded into their month's totals.
KEEP_DAYS = 90
#: A number is shown only when it is based on at least this many sessions.
MIN_SESSIONS = 5
#: The number of people, and every value per person, only when at least this many people are behind it (one or two
#: people's own use would be readable).
MIN_PEOPLE = 3
#: Load times kept per month's totals (enough for a median and p90).
LOAD_MAX = 20_000


# --- Periods ------------------------------------------------------------------------------------------------------


def day_key(d: date) -> str:
    return f"d{d.isoformat()}"


def week_key(d: date) -> str:
    y, w, _ = d.isocalendar()
    return f"w{y}-{w:02}"


def month_key(d: date) -> str:
    return f"m{d:%Y-%m}"


def current_periods(today: date) -> set[str]:
    return {day_key(today), week_key(today), month_key(today)}


def _code(period: str, user_id: int) -> str:
    return hmac.new(settings.SECRET_KEY.encode(), f"stats:{period}:{user_id}".encode(), hashlib.sha256).hexdigest()[:32]


def mark_user(user, now=None) -> None:
    """`user` used the app today, this week, this month: one code per period (the same user twice = one)."""
    today = timezone.localdate(now or timezone.now())
    UserMark.objects.bulk_create([UserMark(period=p, code=_code(p, user.pk)) for p in sorted(current_periods(today))],
                                 ignore_conflicts=True)


def people(periods: list[str]) -> dict[str, int]:
    """{period: how many people}: the counted ones plus the codes of a period still running."""
    out = dict(UserCount.objects.filter(period__in=periods).values_list("period", "count"))
    for row in UserMark.objects.filter(period__in=periods).values("period").annotate(n=Count("id")):
        out[row["period"]] = out.get(row["period"], 0) + row["n"]
    return out


# --- Aggregates ---------------------------------------------------------------------------------------------------


def empty() -> dict:
    return {"sessies": 0, "duur_s": 0, "actief_s": 0, "speel_s": 0, "nummers": 0, "haperingen": 0,
            "met_haperingen": 0, "browsers": {}, "systemen": {}, "tellers": {}, "laadtijden": []}


def add(agg: dict, s: Session) -> dict:
    agg["sessies"] += 1
    agg["duur_s"] += s.duration_s
    agg["actief_s"] += s.active_s
    agg["speel_s"] += s.play_s
    agg["nummers"] += s.songs
    agg["haperingen"] += s.dropouts
    agg["met_haperingen"] += 1 if s.dropouts else 0
    b = agg["browsers"].setdefault(s.browser or "onbekend", [0, 0])
    b[0] += 1
    b[1] += 1 if s.dropouts else 0
    agg["systemen"][s.system or "onbekend"] = agg["systemen"].get(s.system or "onbekend", 0) + 1
    for name, n in (s.counters or {}).items():
        if n:
            t = agg["tellers"].setdefault(name, [0, 0])
            t[0] += 1
            t[1] += n
    agg["laadtijden"].extend(s.load_ms or [])
    return agg


def merge(a: dict, b: dict) -> dict:
    out = empty()
    for k in ("sessies", "duur_s", "actief_s", "speel_s", "nummers", "haperingen", "met_haperingen"):
        out[k] = a.get(k, 0) + b.get(k, 0)
    for src in (a, b):
        for name, (n, d) in src.get("browsers", {}).items():
            row = out["browsers"].setdefault(name, [0, 0])
            row[0] += n
            row[1] += d
        for name, n in src.get("systemen", {}).items():
            out["systemen"][name] = out["systemen"].get(name, 0) + n
        for name, (n, c) in src.get("tellers", {}).items():
            row = out["tellers"].setdefault(name, [0, 0])
            row[0] += n
            row[1] += c
        out["laadtijden"].extend(src.get("laadtijden", []))
    return out


def of_sessions(qs) -> dict:
    agg = empty()
    for s in qs:
        add(agg, s)
    return agg


def percentile(values: list[int], q: float) -> int | None:
    """The nearest-rank percentile (q in 0..1)."""
    if not values:
        return None
    v = sorted(values)
    return v[min(len(v), max(1, math.ceil(q * len(v)))) - 1]


# --- The daily purge ----------------------------------------------------------------------------------------------


def fold_old_sessions(now=None) -> int:
    """Sessions that began more than KEEP_DAYS ago go into their month's totals; returns how many."""
    limit = (now or timezone.now()) - timedelta(days=KEEP_DAYS)
    old = list(Session.objects.filter(started__lt=limit).order_by("started"))
    by_month: dict[str, list[Session]] = {}
    for s in old:
        by_month.setdefault(f"{timezone.localtime(s.started):%Y-%m}", []).append(s)
    with transaction.atomic():
        for month, sessions in by_month.items():
            total, _ = MonthTotal.objects.get_or_create(month=month)
            data = merge(total.data or empty(), of_sessions(sessions))
            if len(data["laadtijden"]) > LOAD_MAX:  # keep a spread-out sample
                step = len(data["laadtijden"]) / LOAD_MAX
                data["laadtijden"] = [data["laadtijden"][int(i * step)] for i in range(LOAD_MAX)]
            total.data = data
            total.save(update_fields=["data"])
        Session.objects.filter(pk__in=[s.pk for s in old]).delete()
    return len(old)


def count_finished_periods(now=None) -> int:
    """The codes of periods that are over become a number; the codes go. Returns how many periods."""
    running = current_periods(timezone.localdate(now or timezone.now()))
    done = 0
    with transaction.atomic():
        rows = (UserMark.objects.exclude(period__in=running).values("period").annotate(n=Count("id")))
        for row in rows:
            c, _ = UserCount.objects.get_or_create(period=row["period"])
            c.count += row["n"]
            c.save(update_fields=["count"])
            done += 1
        UserMark.objects.exclude(period__in=running).delete()
    return done


def week_start(d: date) -> date:
    return d - timedelta(days=d.weekday())


def local_midnight(d: date) -> datetime:
    return timezone.make_aware(datetime(d.year, d.month, d.day))
