"""Every response gets the headers for cross-origin isolation (the browser version needs SharedArrayBuffer), and
every page but the login asks for a login."""

from django.conf import settings
from django.shortcuts import redirect
from django.urls import reverse

ISOLATION = {
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Embedder-Policy": "require-corp",
    "Cross-Origin-Resource-Policy": "same-origin",
}

# Paths as Django routes them (request.path_info), without the /maatwerk in front.
PUBLIC_PREFIXES = ("/login/", "/logout/", "/accounts/", "/dev-login/", "/static/", "/healthz", "/favicon.ico")


class CrossOriginIsolation:
    def __init__(self, get_response):
        self.get_response = get_response

    def __call__(self, request):
        response = self.get_response(request)
        for k, v in ISOLATION.items():
            response.headers.setdefault(k, v)
        return response


class LoginRequired:
    def __init__(self, get_response):
        self.get_response = get_response

    def __call__(self, request):
        if not request.user.is_authenticated and not request.path_info.startswith(PUBLIC_PREFIXES):
            if request.path_info.startswith("/data/") or request.path_info.startswith("/api/"):
                from django.http import JsonResponse

                return JsonResponse({"error": "Niet ingelogd."}, status=401)
            return redirect(f"{reverse(settings.LOGIN_URL)}?next={request.get_full_path()}")
        return self.get_response(request)
