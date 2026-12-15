import logging
import time

from django.conf import settings
from django.core.management.base import BaseCommand

from core import backup, retention
from library import beheer, processing

#: While idle, the content files no kept package refers to any more (a package deleted in Beheer) go this often.
COLLECT_EVERY = 60


class Command(BaseCommand):
    help = ("Processes uploaded packages one by one (the compose service 'worker') and makes the nightly backup of "
            "the database (core.backup) after the daily clean-up (core.retention); --once: until none is waiting.")

    def add_arguments(self, parser):
        parser.add_argument("--once", action="store_true")

    def handle(self, *args, once=False, **options):
        log = logging.getLogger(__name__)
        # A package that was busy when the worker stopped starts again (or fails after a few tries).
        processing.requeue_interrupted()
        # Packages from before the changes were kept get theirs once (data/index.json's `wijzigingen`).
        try:
            processing.fill_changes()
        except Exception:  # noqa: BLE001: the packages matter more than their list of changes
            log.exception("wijzigingen van oude pakketten")
        collected = None
        while True:
            if settings.WORKER_DAILY_JOBS:  # off in the tests: their database lives in memory, inside a transaction
                retention.daily()  # first: the backup then has the clean database
                backup.nightly()
            beheer.remove_abandoned()
            package = processing.next_waiting()
            if package is None:
                # Only here: never while a package is being processed (its references are not written yet).
                if once or collected is None or time.monotonic() - collected >= COLLECT_EVERY:
                    try:
                        processing.collect_content()
                    except Exception:  # noqa: BLE001: the packages matter more
                        log.exception("audio opruimen in data/a/")
                    collected = time.monotonic()
                if once:
                    return
                time.sleep(2)
                continue
            self.stdout.write(f"pakket {package.pk}: {package.name}")
            processing.process(package)
            collected = None  # what it replaced (or what a failed one left) goes once none is waiting
            package.refresh_from_db()
            self.stdout.write(f"pakket {package.pk}: {package.get_status_display()} {package.error}")
