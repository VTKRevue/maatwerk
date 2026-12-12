"""Meldingen: a problem or an idea a band member sends from the browser version, and its crash reports
(docs/agents/web-c.md). Beheer → Meldingen lists them; the user's own are in Mijn gegevens."""

from django.conf import settings
from django.db import models


class Melding(models.Model):
    class Kind(models.TextChoices):
        PROBLEEM = "probleem", "probleem"
        IDEE = "idee", "idee"
        CRASH = "crash", "crash"

    class Status(models.TextChoices):
        OPEN = "open", "open"
        OPGELOST = "opgelost", "opgelost"

    kind = models.CharField(max_length=10, choices=Kind.choices)
    #: SET_NULL: removing an account keeps its meldingen without a name.
    user = models.ForeignKey(settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL,
                             related_name="meldingen")
    title = models.CharField(max_length=200, blank=True)
    text = models.TextField()
    #: What the browser sent along (the dialog's list; a crash report as a whole).
    environment = models.JSONField(default=dict, blank=True)
    #: File name under DATA_DIR/meldingen/ ("" = none).
    screenshot = models.CharField(max_length=40, blank=True)
    created = models.DateTimeField(auto_now_add=True, db_index=True)
    status = models.CharField(max_length=10, choices=Status.choices, default=Status.OPEN)
    resolved_by = models.ForeignKey(settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL,
                                    related_name="+")
    resolved_at = models.DateTimeField(null=True, blank=True)
    #: Beheer's own note.
    note = models.TextField(blank=True)
    #: Crashes with the same message share this (Beheer groups them); "" for the others.
    group = models.CharField(max_length=300, blank=True, db_index=True)

    class Meta:
        ordering = ["-created"]
        verbose_name = "melding"
        verbose_name_plural = "meldingen"

    def __str__(self):
        return f"#{self.pk} {self.kind}: {self.heading}"

    @property
    def heading(self) -> str:
        """The title, else the start of the text (one line)."""
        if self.title:
            return self.title
        first = (self.text.strip().splitlines() or [""])[0]
        return first if len(first) <= 80 else first[:79] + "…"

    @property
    def from_name(self) -> str:
        return self.user.full_name if self.user_id and self.user else ""

    @property
    def screenshot_path(self):
        return folder() / self.screenshot if self.screenshot else None


class Seen(models.Model):
    """When a beheerder last opened Beheer → Meldingen ("nieuw" in api/ik counts what came after)."""

    user = models.OneToOneField(settings.AUTH_USER_MODEL, on_delete=models.CASCADE, related_name="+")
    at = models.DateTimeField()


def folder():
    return settings.DATA_DIR / "meldingen"
