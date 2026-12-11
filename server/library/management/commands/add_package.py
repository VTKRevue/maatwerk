import shutil
from pathlib import Path

from django.core.management.base import BaseCommand, CommandError

from accounts.models import User
from core.models import audit
from library import processing
from library.models import Package


class Command(BaseCommand):
    help = ("Adds a package from a file on the server (when the upload through the proxy is too big or too slow): "
            "copied, checked and processed at once, as an upload in Beheer.")

    def add_arguments(self, parser):
        parser.add_argument("path")
        parser.add_argument("--door", help="the beheerder's address (for the log)")

    def handle(self, path, door=None, **options):
        src = Path(path)
        if not src.is_file():
            raise CommandError(f"{src} bestaat niet")
        try:
            show = processing.inspect(src)
        except processing.PackageError as e:
            raise CommandError(str(e)) from e
        user = User.objects.filter(email=door.lower()).first() if door else None
        package = Package.objects.create(name=src.name[:255], size=src.stat().st_size, uploaded_by=user,
                                         status=Package.Status.BUSY)
        package.folder.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, package.original)
        audit(user, "pakket", f"Pakket {package.name} toegevoegd op de server: {show.get('title') or show['id']}.")
        processing.process(package)
        package.refresh_from_db()
        if package.status != Package.Status.READY:
            raise CommandError(package.error)
        self.stdout.write(f"{show.get('title') or show['id']}: online ({package.songs.count()} nummers)")
