from django.urls import include, path, re_path

from core.views import healthz, privacy
from library import views
from meldingen import api as meldingen_api
from stats import api as stats_api

urlpatterns = [
    path("", views.app, name="app"),
    path("healthz", healthz, name="healthz"),
    path("data/index.json", views.index_json, name="index_json"),
    re_path(r"^data/a/(?P<name>[^/]+)$", views.content_file, name="content_file"),  # before data/<dir>/…
    path("data/<str:dir>/<path:path>", views.data_file, name="data_file"),
    path("pakket/<int:pk>/", views.download_package, name="download_package"),
    path("report", views.report, name="report"),  # the browser version's crash and debug reports
    path("log", views.log, name="log"),
    path("api/melding", meldingen_api.melding, name="api_melding"),
    path("api/statistiek", stats_api.statistiek, name="api_statistiek"),
    path("beheer/", include("library.beheer_urls")),
    path("privacy/", privacy, name="privacy"),
    # The help page (web extras phase E): help/ and its files, one level, names with an extension only.
    path("help/", views.help_file, name="help"),
    re_path(r"^help/(?P<name>[A-Za-z0-9_-]+\.[A-Za-z0-9]+)$", views.help_file, name="help_file"),
    path("", include("eigen.urls")),  # api/ik, api/eigen/…, mijn-gegevens/
    path("", include("revue_login.urls")),  # login/, login/link/…, logout/, dev-login/, accounts/ (Google)
    # Last: the browser version's own files (mw_web.js, the wasm modules, …), next to its page. Only names with an
    # extension: "beheer" without its slash must fall through to APPEND_SLASH's redirect, not to a missing file.
    re_path(r"^(?P<name>[A-Za-z0-9_-]+\.[A-Za-z0-9.]+)$", views.web_file, name="web_file"),
]
