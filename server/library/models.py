"""The shows the band plays, as the beheerder uploads them: one package (.maatwerkpakket from the desktop app) per
version; the newest ready one is the show's current version (library.processing)."""

from django.conf import settings
from django.db import models


class Show(models.Model):
    """A show (`pakket.json`'s `show.id`): the per-user layers are keyed by it, so it stays across packages."""

    key = models.CharField("id", max_length=100, unique=True)
    title = models.CharField("titel", max_length=200)
    current = models.ForeignKey("Package", null=True, blank=True, on_delete=models.SET_NULL, related_name="+",
                                verbose_name="huidige versie")
    #: The première (Beheer → Pakketten; data/index.json's `premiere`, for the start screen's "nog 9 dagen").
    premiere = models.DateField("première", null=True, blank=True)

    class Meta:
        ordering = ["title"]
        verbose_name = "show"
        verbose_name_plural = "shows"

    def __str__(self):
        return self.title


class Package(models.Model):
    """One uploaded package: kept as it came (for whoever wants the desktop app), and unpacked with its tracks as
    Opus for the browser version (DATA_DIR/packages/<pk>/)."""

    class Status(models.TextChoices):
        UPLOADING = "uploaden", "Wordt geüpload"
        WAITING = "wachtend", "Wacht op verwerking"
        BUSY = "bezig", "Bezig"
        READY = "klaar", "Klaar"
        FAILED = "mislukt", "Mislukt"
        OLD = "oud", "Vervangen"

    show = models.ForeignKey(Show, null=True, blank=True, on_delete=models.CASCADE, related_name="packages")
    name = models.CharField("bestandsnaam", max_length=255)
    size = models.BigIntegerField("grootte", default=0)
    #: Bytes of `original` received so far while uploading in chunks (library.beheer).
    received = models.BigIntegerField("ontvangen", default=0)
    uploaded_by = models.ForeignKey(settings.AUTH_USER_MODEL, null=True, on_delete=models.SET_NULL, related_name="+")
    uploaded_at = models.DateTimeField("geüpload op", auto_now_add=True)
    created = models.CharField("gemaakt op (desktop)", max_length=40, blank=True)
    app_version = models.CharField("versie desktop-app", max_length=40, blank=True)
    last_song = models.CharField(max_length=100, blank=True)
    status = models.CharField(max_length=10, choices=Status.choices, default=Status.WAITING)
    progress = models.CharField("voortgang", max_length=200, blank=True)
    error = models.TextField("fout", blank=True)
    finished_at = models.DateTimeField(null=True, blank=True)
    served_bytes = models.BigIntegerField("grootte voor de browser", default=0)
    #: A package "zonder audio" (pakket.json `show.package.zonder_audio`): for the server only, the desktop app
    #: refuses it.
    no_audio = models.BooleanField("zonder audio", default=False)
    #: While uploading: the file's modification time as the browser gives it (a resumed upload is of the same file).
    upload_key = models.CharField(max_length=40, blank=True)
    #: Times the worker started processing it (processing.MAX_ATTEMPTS).
    attempts = models.PositiveSmallIntegerField(default=0)
    #: Per song what the changes are compared on (processing.summarise; `{"fout": …}` when the original could not
    #: be read), and what changed against the show's package before it (processing.compare: data/index.json's
    #: `wijzigingen`). Both None until computed.
    summary = models.JSONField(null=True, blank=True)
    changes = models.JSONField("wijzigingen", null=True, blank=True)

    class Meta:
        ordering = ["-uploaded_at"]
        verbose_name = "pakket"
        verbose_name_plural = "pakketten"

    def __str__(self):
        return self.name

    @property
    def folder(self):
        return settings.DATA_DIR / "packages" / str(self.pk)

    @property
    def original(self):
        """The package as it was uploaded."""
        return self.folder / "pakket.maatwerkpakket"

    @property
    def root(self):
        """The unpacked show, with its tracks as Opus."""
        return self.folder / "show"

    @property
    def dir(self) -> str:
        """The show's folder in the browser version's URLs (`data/<dir>/…`, data/index.json): new per package, so
        every file can be cached for good."""
        return f"p{self.pk}"


class Song(models.Model):
    """A song of a package, for the song list (data/index.json)."""

    package = models.ForeignKey(Package, on_delete=models.CASCADE, related_name="songs")
    key = models.CharField(max_length=100)
    number = models.PositiveSmallIntegerField(null=True, blank=True)
    title = models.CharField(max_length=200)
    artist = models.CharField(max_length=200, blank=True)
    path = models.CharField("songbestand", max_length=500)
    order = models.PositiveSmallIntegerField(default=0)

    class Meta:
        ordering = ["order"]

    def __str__(self):
        return self.title
