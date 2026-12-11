from django.urls import include, path, re_path

from core.views import healthz
from library import views

urlpatterns = [
    path("", views.app, name="app"),
    path("healthz", healthz, name="healthz"),
    path("data/index.json", views.index_json, name="index_json"),
    path("data/<str:dir>/<path:path>", views.data_file, name="data_file"),
    path("pakket/<int:pk>/", views.download_package, name="download_package"),
    path("beheer/", include("library.beheer_urls")),
    path("", include("revue_login.urls")),  # login/, login/link/…, logout/, dev-login/, accounts/ (Google)
    # Last: the browser version's own files (mw_web.js, the wasm modules, …), next to its page. Only names with an
    # extension: "beheer" without its slash must fall through to APPEND_SLASH's redirect, not to a missing file.
    re_path(r"^(?P<name>[A-Za-z0-9_-]+\.[A-Za-z0-9.]+)$", views.web_file, name="web_file"),
]
