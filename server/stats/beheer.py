"""Beheer → Statistieken: totals and averages only, per week (the last 12, from the sessions still kept) and per
month (folded totals plus what is still kept); for a chosen period the features, dropouts per browser, load times,
browsers and systems. Every number needs at least MIN_SESSIONS sessions behind it, and the people and per-person
values at least MIN_PEOPLE people."""

from datetime import date, timedelta

from django.shortcuts import render
from django.utils import timezone

from library.beheer import beheerder_required

from . import data
from .models import MonthTotal, Session

WEEKS = 12
MONTHS = 12
MONTH_NAMES = ["januari", "februari", "maart", "april", "mei", "juni", "juli", "augustus", "september", "oktober",
               "november", "december"]
FEATURES = {"eq": "EQ", "klavier": "Klavier", "loop": "Loops", "snelheid": "Snelheid", "toonhoogte": "Toonhoogte",
            "dempen": "Dempen", "solo": "Solo", "sectie_sprong": "Naar een sectie", "maat_sprong": "Naar een maat",
            "notitie": "Notities", "marker": "Markers", "scrubben": "Scrubben", "aftellen": "Aftellen",
            "origineel_ab": "Origineel A/B", "sneltoets": "Sneltoetsen", "sectie": "Secties", "klik": "Klik",
            "opdrachtveld": "Opdrachtveld"}
NONE = "–"


def duration(s: float | None) -> str:
    if s is None:
        return NONE
    s = round(s)
    if s < 60:
        return f"{s} s"
    m = round(s / 60)
    return f"{m} min" if m < 60 else f"{m // 60} u {m % 60:02} min"


def pct(part: float, whole: float) -> int:
    return round(100 * part / whole) if whole else 0


def _month_add(d: date, n: int) -> date:
    i = d.year * 12 + d.month - 1 + n
    return date(i // 12, i % 12 + 1, 1)


def _local(dt) -> date:
    return timezone.localtime(dt).date()


def row(label: str, agg: dict, people: int | None, per_day: float | None) -> dict:
    n = agg["sessies"]
    ok = n >= data.MIN_SESSIONS
    few = people is None or people < data.MIN_PEOPLE
    return {
        "label": label, "sessions": n, "ok": ok,
        "people": people if ok and not few else NONE,
        "per_day": f"{per_day:.1f}".replace(".", ",") if ok and not few and per_day is not None else NONE,
        "active_person": duration(agg["actief_s"] / people) if ok and not few else NONE,
        "active_session": duration(agg["actief_s"] / n) if ok else NONE,
        "play_session": duration(agg["speel_s"] / n) if ok else NONE,
        "play_total": duration(agg["speel_s"]) if ok else NONE,
        "dropouts": f"{pct(agg['met_haperingen'], n)} %" if ok else NONE,
    }


def _per_day(days: list[date], counts: dict[str, int]) -> float | None:
    used = [counts[k] for k in (data.day_key(d) for d in days) if counts.get(k)]
    return sum(used) / len(used) if used else None


def _grouped(names: dict[str, list[int] | int]) -> list[dict]:
    """{name: sessions or [sessions, with dropouts]} → rows, the ones under MIN_SESSIONS together as "andere"."""
    rows, other = [], [0, 0]
    for name, v in names.items():
        n, d = (v if isinstance(v, list) else [v, 0])
        if n >= data.MIN_SESSIONS:
            rows.append({"name": name, "sessions": n, "dropouts": d})
        else:
            other[0] += n
            other[1] += d
    rows.sort(key=lambda r: -r["sessions"])
    if other[0]:
        rows.append({"name": "andere", "sessions": other[0], "dropouts": other[1], "other": True})
    total = sum(r["sessions"] for r in rows)
    for r in rows:
        r["ok"] = r["sessions"] >= data.MIN_SESSIONS
        r["share"] = pct(r["sessions"], total)
        r["dropout_share"] = pct(r["dropouts"], r["sessions"])
    return rows


def detail(agg: dict) -> dict:
    n = agg["sessies"]
    features = []
    for name, (used, count) in agg["tellers"].items():
        features.append({"name": FEATURES.get(name, name), "share": pct(used, n), "avg": f"{count / used:.0f}"})
    features.sort(key=lambda f: (-f["share"], f["name"]))
    loads = agg["laadtijden"]
    return {
        "sessions": n, "ok": n >= data.MIN_SESSIONS, "features": features,
        "browsers": _grouped(agg["browsers"]), "systems": _grouped(agg["systemen"]),
        "load_median": data.percentile(loads, 0.5), "load_p90": data.percentile(loads, 0.9), "loads": len(loads),
        "dropouts": pct(agg["met_haperingen"], n),
    }


@beheerder_required
def stats_page(request):
    now = timezone.now()
    today = timezone.localdate(now)
    sessions = list(Session.objects.all())
    by_week, by_month = {}, {}
    for s in sessions:
        d = _local(s.started)
        data.add(by_week.setdefault(data.week_start(d), data.empty()), s)
        data.add(by_month.setdefault(d.replace(day=1), data.empty()), s)

    mondays = [data.week_start(today) - timedelta(weeks=i) for i in range(WEEKS)]
    months = [_month_add(today.replace(day=1), -i) for i in range(MONTHS)]
    totals = {t.month: t.data for t in MonthTotal.objects.filter(month__in=[f"{m:%Y-%m}" for m in months])}
    first = min(months[-1], mondays[-1])
    periods = ([data.week_key(m) for m in mondays] + [data.month_key(m) for m in months]
               + [data.day_key(first + timedelta(days=i)) for i in range((today - first).days + 1)])
    counts = data.people(periods)

    weeks = []
    for m in mondays:
        week_days = [m + timedelta(days=i) for i in range(7)]
        w = m.isocalendar()[1]
        sunday = week_days[-1]
        start = f"{m.day}" if m.month == sunday.month else f"{m.day} {MONTH_NAMES[m.month - 1][:3]}"
        label = f"week {w} · {start}–{sunday.day} {MONTH_NAMES[sunday.month - 1][:3]}"
        weeks.append(row(label, by_week.get(m, data.empty()), counts.get(data.week_key(m)),
                         _per_day(week_days, counts)))

    month_aggs = {}
    for m in months:
        month_aggs[m] = data.merge(totals.get(f"{m:%Y-%m}", data.empty()), by_month.get(m, data.empty()))
    shown = [m for m in months if month_aggs[m]["sessies"] or m == months[0]]
    month_rows = []
    for m in shown:
        month_days = [m + timedelta(days=i) for i in range(31) if (m + timedelta(days=i)).month == m.month]
        month_rows.append(row(f"{MONTH_NAMES[m.month - 1]} {m.year}", month_aggs[m], counts.get(data.month_key(m)),
                              _per_day(month_days, counts)))

    # The detail tables: the last 30 days (default) or a month.
    choices = [("30d", "de laatste 30 dagen")] + [(f"{m:%Y-%m}", f"{MONTH_NAMES[m.month - 1]} {m.year}")
                                                   for m in shown]
    chosen = request.GET.get("periode", "30d")
    if chosen not in dict(choices):
        chosen = "30d"
    if chosen == "30d":
        since = now - timedelta(days=30)
        agg = data.of_sessions(s for s in sessions if s.started >= since)
    else:
        agg = month_aggs[date.fromisoformat(chosen + "-01")]
    return render(request, "beheer/statistieken.html", {
        "tables": [("Per week", weeks), ("Per maand", month_rows)], "choices": choices, "chosen": chosen,
        "chosen_label": dict(choices)[chosen], "detail": detail(agg), "min": data.MIN_SESSIONS,
        "min_people": data.MIN_PEOPLE,
        "keep_days": data.KEEP_DAYS, "tab": "statistieken"})
