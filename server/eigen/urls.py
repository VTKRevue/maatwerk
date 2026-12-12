from django.urls import path

from . import api, views

urlpatterns = [
    path("api/ik", api.ik, name="api_ik"),
    path("api/eigen", api.items, name="api_eigen"),
    path("api/eigen/<path:key>", api.item, name="api_eigen_item"),
    path("mijn-gegevens/", views.mijn_gegevens, name="mijn_gegevens"),
    path("mijn-gegevens/download/", views.download, name="mijn_gegevens_download"),
    path("mijn-gegevens/wissen/", views.wipe_view, name="mijn_gegevens_wissen"),
    path("mijn-gegevens/account-verwijderen/", views.remove_view, name="mijn_gegevens_verwijderen"),
]
