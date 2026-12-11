import time

from django.core.management.base import BaseCommand

from library import beheer, processing
from library.models import Package


class Command(BaseCommand):
    help = "Processes uploaded packages one by one (the compose service 'worker'); --once: until none is waiting."

    def add_arguments(self, parser):
        parser.add_argument("--once", action="store_true")

    def handle(self, *args, once=False, **options):
        # A package that was busy when the worker stopped starts again.
        Package.objects.filter(status=Package.Status.BUSY).update(status=Package.Status.WAITING, progress="")
        while True:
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
