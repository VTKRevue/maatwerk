import logging
import time

from django.conf import settings
from django.core.management.base import BaseCommand

from core import backup, retention
from library import beheer, processing


class Command(BaseCommand):
    help = ("Processes uploaded packages one by one (the compose service 'worker') and makes the nightly backup of "
            "the database (core.backup) after the daily clean-up (core.retention); --once: until none is waiting.")

    def add_arguments(self, parser):
        parser.add_argument("--once", action="store_true")

    def handle(self, *args, once=False, **options):
        # A package that was busy when the worker stopped starts again (or fails after a few tries).
        processing.requeue_interrupted()
        # Packages from before the changes were kept get theirs once (data/index.json's `wijzigingen`).
        try:
            processing.fill_changes()
        except Exception:  # noqa: BLE001: the packages matter more than their list of changes
            logging.getLogger(__name__).exception("wijzigingen van oude pakketten")
        while True:
            if settings.WORKER_DAILY_JOBS:  # off in the tests: their database lives in memory, inside a transaction
                retention.daily()  # first: the backup then has the clean database
                backup.nightly()
            beheer.remove_abandoned()
            package = processing.next_waiting()
            if package is None:
                if once:
                    return
                time.sleep(2)
                continue
            self.stdout.write(f"pakket {package.pk}: {package.name}")
            processing.process(package)
            package.refresh_from_db()
            self.stdout.write(f"pakket {package.pk}: {package.get_status_display()} {package.error}")
