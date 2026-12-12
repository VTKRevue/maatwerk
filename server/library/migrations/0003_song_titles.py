"""Songs without a title of their own were listed under their id (a hash): give them the name the desktop app shows
(library.processing.song_title), read again from the unpacked song file."""

import json
from pathlib import Path

from django.conf import settings
from django.db import migrations


def retitle(apps, schema_editor):
    from library.processing import song_title

    Song = apps.get_model("library", "Song")
    for song in Song.objects.select_related("package"):
        f = Path(settings.DATA_DIR) / "packages" / str(song.package_id) / "show" / song.path
        try:
            project = json.loads(f.read_text())
        except (OSError, ValueError):
            continue
        title = song_title(project, song.path)
        if title and title != song.title:
            song.title = title
            song.save(update_fields=["title"])


class Migration(migrations.Migration):
    dependencies = [("library", "0002_chunked_upload")]
    operations = [migrations.RunPython(retitle, migrations.RunPython.noop)]
