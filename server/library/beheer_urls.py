from django.urls import path
from django.views.generic import RedirectView

from core import beheer as versie
from meldingen import beheer as meldingen
from stats import beheer as stats

from . import beheer

urlpatterns = [
    path("", RedirectView.as_view(pattern_name="beheer_packages"), name="beheer"),
    path("pakketten/", beheer.packages, name="beheer_packages"),
    path("pakketten/<int:pk>/verwijderen/", beheer.delete_package, name="beheer_delete_package"),
    path("shows/<int:pk>/premiere/", beheer.set_premiere, name="beheer_set_premiere"),
    path("pakketten/upload/", beheer.upload_start, name="beheer_upload_start"),
    path("pakketten/upload/<int:pk>/deel/", beheer.upload_chunk, name="beheer_upload_chunk"),
    path("pakketten/upload/<int:pk>/klaar/", beheer.upload_done, name="beheer_upload_done"),
    path("toegang/", beheer.access_list, name="beheer_access"),
    path("toegang/<int:pk>/weg/", beheer.remove_access, name="beheer_remove_access"),
    path("toegang/werkgroepen/", beheer.add_werkgroep, name="beheer_add_werkgroep"),
    path("toegang/werkgroepen/<int:pk>/weg/", beheer.remove_werkgroep, name="beheer_remove_werkgroep"),
    path("gebruikers/<int:pk>/", beheer.edit_user, name="beheer_edit_user"),
    path("logboek/", beheer.log, name="beheer_log"),
    path("status/", beheer.status_page, name="beheer_status"),
    path("meldingen/", meldingen.meldingen_list, name="beheer_meldingen"),
    path("meldingen/<int:pk>/", meldingen.melding_detail, name="beheer_melding"),
    path("meldingen/<int:pk>/status/", meldingen.melding_status, name="beheer_melding_status"),
    path("meldingen/<int:pk>/notitie/", meldingen.melding_note, name="beheer_melding_note"),
    path("meldingen/<int:pk>/verwijderen/", meldingen.melding_delete, name="beheer_melding_delete"),
    path("meldingen/<int:pk>/schermafbeelding.png", meldingen.melding_screenshot, name="beheer_melding_screenshot"),
    path("meldingen/<int:pk>/melding.json", meldingen.melding_json, name="beheer_melding_json"),
    path("statistieken/", stats.stats_page, name="beheer_stats"),
    path("versie/", versie.versie, name="beheer_versie"),
    path("versie/status/", versie.versie_status, name="beheer_versie_status"),
    path("versie/bijwerken/", versie.bijwerken, name="beheer_bijwerken"),
    path("versie/intrekken/", versie.intrekken, name="beheer_intrekken"),
]
