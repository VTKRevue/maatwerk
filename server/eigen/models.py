"""A user's own layer of the browser version (W3): their copy of each song, EQ presets, keymap, last session.
One row per store key (eigen.keys); nobody but the user reads it (not even beheerders)."""

from django.conf import settings
from django.db import models


class Item(models.Model):
    user = models.ForeignKey(settings.AUTH_USER_MODEL, on_delete=models.CASCADE, related_name="items")
    key = models.CharField(max_length=300)
    text = models.TextField()
    #: Bytes of `text` in UTF-8 (the per-user limit).
    size = models.PositiveIntegerField(default=0)
    #: The ETag of api/eigen/<key>: higher at every write and never repeated, also after a restored backup (the
    #: clock in microseconds, eigen.api._next_version; items of before started at 1 and went up by one).
    version = models.PositiveBigIntegerField(default=1)
    updated = models.DateTimeField()

    class Meta:
        ordering = ["key"]
        constraints = [models.UniqueConstraint(fields=["user", "key"], name="eigen_item_user_key")]
        verbose_name = "eigen gegeven"
        verbose_name_plural = "eigen gegevens"

    def __str__(self):
        return self.key
