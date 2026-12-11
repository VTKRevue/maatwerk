"""ASGI entry point (gunicorn + uvicorn workers): a track download streams without holding a worker."""

import os

from django.conf import settings
from django.core.asgi import get_asgi_application

os.environ.setdefault("DJANGO_SETTINGS_MODULE", "config.settings")


def mounted(app):
    """At revue.vtk.be/maatwerk the proxy passes /maatwerk/x on as /x, but Django's ASGI handler wants the path it
    lives at (FORCE_SCRIPT_NAME) still in front. Put it back when it's missing (as Shiften does)."""

    async def application(scope, receive, send):
        prefix, path = settings.FORCE_SCRIPT_NAME, scope.get("path", "")
        if prefix and scope["type"] == "http" and path != prefix and not path.startswith(prefix + "/"):
            scope = {**scope, "path": prefix + path}
        await app(scope, receive, send)

    return application


application = mounted(get_asgi_application())
