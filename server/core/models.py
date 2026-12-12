from django.conf import settings
from django.db import models


class AuditLog(models.Model):
    """What happened: logins, refusals, uploads, access changes, backups (Beheer → Logboek)."""

    at = models.DateTimeField("wanneer", auto_now_add=True, db_index=True)
    actor = models.ForeignKey(settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL,
                              related_name="+")
    #: The actor's name when it was written: the line stays readable after the account is removed.
    actor_name = models.CharField("wie", max_length=150, blank=True)
    action = models.CharField("wat", max_length=20)
    text = models.CharField("tekst", max_length=500)

    class Meta:
        ordering = ["-at"]
        verbose_name = "logboekregel"
        verbose_name_plural = "logboek"

    def __str__(self):
        return f"{self.at:%Y-%m-%d %H:%M} {self.action}: {self.text}"


def audit(actor, action: str, text: str) -> None:
    name = (actor.full_name if actor is not None else "")[:150]
    AuditLog.objects.create(actor=actor, actor_name=name, action=action, text=text[:500])
