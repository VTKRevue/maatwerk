"""Every response gets the headers for cross-origin isolation (the browser version needs SharedArrayBuffer), and
every page but the login asks for a login (and notes the visit: the session's last visit, for Beheer → Status)."""

import time

from django.contrib.auth import logout
from django.contrib.auth.views import redirect_to_login
from django.http import JsonResponse

ISOLATION = {
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Embedder-Policy": "require-corp",
    "Cross-Origin-Resource-Policy": "same-origin",
}

# Paths as Django routes them (request.path_info), without the /maatwerk in front.
#: A logged-in visit renews the session's "seen" (revue_login.sessions.SEEN → MemberSession.last_seen) at most this
#: often (s): one small write per active user per minute. It also renews the cookie (a year without a visit).
SEEN_EVERY_S = 60

#: Folders open to everyone (their paths start with these).
PUBLIC_PREFIXES = ("/login/", "/logout/", "/accounts/", "/dev-login/", "/static/", "/privacy/")
#: Single files open to everyone, by their exact path (not a prefix: "/bar.css.x" or "/favicon.svg2" asks for a login):
#: the app's icon (the login page shows it in its tab) and the top bar's CSS, script and font (the privacy page shows
#: the bar before anyone is in, DESIGN "Changes after 0.7.3: one top bar").
PUBLIC_FILES = frozenset({"/healthz", "/favicon.ico", "/favicon.svg", "/favicon.png", "/bar.css", "/bar.js",
                          "/inter-latin.woff2"})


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
        public = request.path_info in PUBLIC_FILES or request.path_info.startswith(PUBLIC_PREFIXES)
        if request.user.is_authenticated and not public:
            from accounts import access

            if not access.recheck(request.user):  # left the werkgroep, taken off the list, switched off
                logout(request)
            else:
                _seen(request)
        if not request.user.is_authenticated and not public:
            if request.path_info.startswith(("/data/", "/api/", "/report", "/log")):
                return JsonResponse({"fout": "Niet ingelogd."}, status=401)
            return redirect_to_login(request.get_full_path())
        return self.get_response(request)


def _seen(request):
    from revue_login.sessions import SEEN

    now = time.time()
    seen = request.session.get(SEEN)
    if not isinstance(seen, (int, float)) or now - seen >= SEEN_EVERY_S:
        request.session[SEEN] = now
