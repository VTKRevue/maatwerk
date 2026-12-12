"""Anonymous usage statistics of the browser version (docs/agents/web-c.md): one row per page load (a "sessie"),
never with the user; after KEEP_DAYS folded into a month's totals. How many people used it is counted with a keyed
code per period (day, week, month) that is dropped once the period is over and counted (stats.data)."""

from django.db import models


class Session(models.Model):
    #: The browser's random id of this page load (upserted: the browser sends its totals every 5 minutes).
    session = models.CharField(max_length=64, unique=True)
    #: When the page load began (first report minus its duration): the session's day, week and month.
    started = models.DateTimeField(db_index=True)
    updated = models.DateTimeField()
    version = models.CharField(max_length=40, blank=True)
    browser = models.CharField(max_length=60, blank=True)
    system = models.CharField(max_length=60, blank=True)
    screen = models.CharField(max_length=30, blank=True)
    duration_s = models.PositiveIntegerField(default=0)
    active_s = models.PositiveIntegerField(default=0)
    play_s = models.PositiveIntegerField(default=0)
    songs = models.PositiveIntegerField(default=0)
    dropouts = models.PositiveIntegerField(default=0)
    load_ms = models.JSONField(default=list)
    #: {feature: how many commands}.
    counters = models.JSONField(default=dict)

    class Meta:
        verbose_name = "sessie"
        verbose_name_plural = "sessies"


class UserMark(models.Model):
    """Someone used the app in `period` ("d2026-12-12", "w2026-50", "m2026-12"): a keyed code, not who. Counted into
    UserCount and deleted when the period is over."""

    period = models.CharField(max_length=12)
    code = models.CharField(max_length=64)

    class Meta:
        constraints = [models.UniqueConstraint(fields=["period", "code"], name="stats_usermark_period_code")]


class UserCount(models.Model):
    """How many people used the app in a period that is over."""

    period = models.CharField(max_length=12, unique=True)
    count = models.PositiveIntegerField(default=0)


class MonthTotal(models.Model):
    """The totals of a month's sessions that were older than KEEP_DAYS (stats.data.aggregate's format)."""

    month = models.CharField(max_length=7, unique=True)  # "2026-12"
    data = models.JSONField(default=dict)
