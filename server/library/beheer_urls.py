from django.urls import path
from django.views.generic import RedirectView

from . import beheer

urlpatterns = [
    path("", RedirectView.as_view(pattern_name="beheer_packages"), name="beheer"),
    path("pakketten/", beheer.packages, name="beheer_packages"),
    path("pakketten/<int:pk>/verwijderen/", beheer.delete_package, name="beheer_delete_package"),
    path("toegang/", beheer.access_list, name="beheer_access"),
    path("toegang/<int:pk>/weg/", beheer.remove_access, name="beheer_remove_access"),
    path("gebruikers/<int:pk>/", beheer.edit_user, name="beheer_edit_user"),
    path("logboek/", beheer.log, name="beheer_log"),
]
