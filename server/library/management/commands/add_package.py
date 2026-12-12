import shutil
import time
from pathlib import Path

from django.core.management.base import BaseCommand, CommandError

from accounts.models import User
from core.models import audit
from library import processing
from library.models import Package


class Command(BaseCommand):
    help = ("Adds a package from a file on the server (when the upload through the proxy is too big or too slow): "
            "copied, checked and handed to the worker, as an upload in Beheer; waits until it is processed.")

    def add_arguments(self, parser):
        parser.add_argument("path")
        parser.add_argument("--door", help="the beheerder's address (for the log)")
        parser.add_argument("--niet-wachten", dest="no_wait", action="store_true",
                            help="return once the worker has it (Beheer shows the rest)")

    def handle(self, path, door=None, no_wait=False, **options):
        src = Path(path)
        if not src.is_file():
            raise CommandError(f"{src} bestaat niet")
        try:
            show = processing.inspect(src)
        except processing.PackageError as e:
            raise CommandError(str(e)) from e
        user = User.objects.filter(email=door.strip().lower()).first() if door else None
        # Processed by the worker (not here: two processes on one package, and the worker's restart would take it
        # back).
        package = Package.objects.create(name=src.name[:255], size=src.stat().st_size, uploaded_by=user,
                                         status=Package.Status.UPLOADING, no_audio=processing.no_audio(show))
        package.folder.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, package.original)
        package.status = Package.Status.WAITING
        package.received = package.size
        package.save(update_fields=["status", "received"])
        audit(user, "pakket", f"Pakket {package.name} toegevoegd op de server: {show.get('title') or show['id']}.")
        if no_wait:
            self.stdout.write("In de wachtrij: Beheer → Pakketten toont de voortgang.")
            return
        self.stdout.write("Wacht op de worker (Ctrl+C stopt het wachten, niet de verwerking)…")
        last = None
        while True:
            package.refresh_from_db()
            if package.status not in (Package.Status.WAITING, Package.Status.BUSY):
                break
            if package.progress != last:
                last = package.progress
                if last:
                    self.stdout.write(last)
            time.sleep(2)
        if package.status != Package.Status.READY:
            raise CommandError(package.error)
        self.stdout.write(f"{show.get('title') or show['id']}: online ({package.songs.count()} nummers)")
