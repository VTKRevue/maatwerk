from django.apps import AppConfig


class CoreConfig(AppConfig):
    default_auto_field = "django.db.models.BigAutoField"
    name = "core"
    verbose_name = "Kern"

    def ready(self):
        from . import version  # noqa: F401 (version.STARTED: since when this process runs)
