"""Who may log in: beheerders, the access list, werkgroep Muziek in Shiften (WEB-CONCEPT §10)."""

import time
from unittest import mock
from urllib.parse import parse_qs, urlsplit

import jwt
import pytest
from revue_login.google import refusal_reason

from accounts import access, shiften
from accounts.models import Access, User
from core.models import AuditLog

CLIENT_ID = "test.apps.googleusercontent.com"


def shiften_says(answer):
    return mock.patch.object(shiften, "member", return_value=answer)


def test_beheerders_and_the_access_list_get_in(db, settings):
    settings.INITIAL_BEHEERDERS = ["sofie@vtk.be"]
    with shiften_says(None):
        assert refusal_reason("sofie@vtk.be") is None
        assert User.objects.get(email="sofie@vtk.be").access_via == User.Via.BEHEERDER
        assert "geen toegang" in refusal_reason("lotte@vtk.be")
        Access.objects.create(email="Lotte@vtk.be", note="dirigent")
        access.forget()
        assert refusal_reason("lotte@vtk.be") is None
        lotte = User.objects.get(email="lotte@vtk.be")
        assert (lotte.first_name, lotte.access_via) == ("Lotte", User.Via.LIJST)


def test_werkgroep_muziek_in_shiften_gets_in_with_its_name(db):
    with shiften_says({"first_name": "Arne", "last_name": "Willems", "werkgroepen": ["muziek", "decor"]}):
        assert refusal_reason("arne.w@vtk.be") is None
    arne = User.objects.get(email="arne.w@vtk.be")
    assert (arne.full_name, arne.access_via) == ("Arne Willems", User.Via.SHIFTEN)
    access.forget()
    with shiften_says({"first_name": "Jonas", "last_name": "W", "werkgroepen": ["decor"]}):
        assert "werkgroep Muziek" in refusal_reason("jonas@vtk.be")
    assert not User.objects.filter(email="jonas@vtk.be").exists()


def test_when_shiften_is_down_only_who_got_in_through_it_before_gets_in(db, make_user):
    make_user("arne@vtk.be", access_via=User.Via.SHIFTEN)
    with shiften_says(shiften.UNREACHABLE):
        assert refusal_reason("arne@vtk.be") is None
        assert refusal_reason("nieuw@vtk.be") is not None


def test_someone_switched_off_never_gets_in(db, make_user):
    make_user("lotte@vtk.be", is_active=False)
    Access.objects.create(email="lotte@vtk.be")
    with shiften_says({"first_name": "L", "werkgroepen": ["muziek"]}):
        assert refusal_reason("lotte@vtk.be") is not None


def test_leaving_the_werkgroep_ends_access_at_the_next_login(db):
    with shiften_says({"first_name": "Arne", "werkgroepen": ["muziek"]}):
        assert refusal_reason("arne@vtk.be") is None
    access.forget()
    with shiften_says({"first_name": "Arne", "werkgroepen": []}):
        assert refusal_reason("arne@vtk.be") is not None


def test_the_shiften_client_asks_with_the_key(settings):
    settings.SHIFTEN_API_KEY = "geheim"
    settings.SHIFTEN_URL = "https://revue.vtk.be/shiften"
    ok = mock.Mock(status_code=200)
    ok.json.return_value = {"first_name": "A", "werkgroepen": ["muziek"]}
    with mock.patch("requests.get", return_value=ok) as get:
        assert shiften.member("a@vtk.be")["werkgroepen"] == ["muziek"]
    url, kwargs = get.call_args[0][0], get.call_args[1]
    assert url == "https://revue.vtk.be/shiften/api/lid/"
    assert kwargs["headers"]["Authorization"] == "Bearer geheim" and kwargs["params"] == {"email": "a@vtk.be"}
    with mock.patch("requests.get", return_value=mock.Mock(status_code=404)):
        assert shiften.member("a@vtk.be") is None
    with mock.patch("requests.get", return_value=mock.Mock(status_code=500)):
        assert shiften.member("a@vtk.be") is shiften.UNREACHABLE
    settings.SHIFTEN_API_KEY = ""
    assert shiften.member("a@vtk.be") is None


@pytest.fixture
def google(settings):
    g = settings.SOCIALACCOUNT_PROVIDERS["google"]
    settings.SOCIALACCOUNT_PROVIDERS = {**settings.SOCIALACCOUNT_PROVIDERS,
                                        "google": {**g, "APPS": [{"client_id": CLIENT_ID, "secret": "s", "key": ""}]}}


def google_login(client, email):
    to_google = client.post("/accounts/google/login/")
    state = parse_qs(urlsplit(to_google["Location"]).query)["state"][0]
    id_token = jwt.encode({
        "iss": "https://accounts.google.com", "aud": CLIENT_ID, "sub": "4242",
        "iat": int(time.time()), "exp": int(time.time()) + 600,
        "email": email, "email_verified": True, "hd": "vtk.be", "given_name": "Arne",
    }, "x" * 32, algorithm="HS256")
    token = mock.Mock(status_code=200, headers={"content-type": "application/json"})
    token.json.return_value = {"access_token": "a", "expires_in": 3600, "id_token": id_token}
    with mock.patch("requests.Session.request", return_value=token):
        return client.get("/accounts/google/login/callback/", {"state": state, "code": "c"})


def test_a_first_google_login_of_a_muziek_member_makes_the_user(client, db, google):
    with shiften_says({"first_name": "Arne", "last_name": "Willems", "werkgroepen": ["muziek"]}):
        response = google_login(client, "arne@vtk.be")
    assert response.status_code == 302 and response["Location"] == "/"
    arne = User.objects.get(email="arne@vtk.be")
    assert arne.google_sub == "4242" and arne.full_name == "Arne Willems"
    assert AuditLog.objects.filter(actor=arne, action="ingelogd").exists()


def test_a_google_login_without_access_is_refused_and_logged(client, db, google):
    with shiften_says(None):
        response = google_login(client, "vreemde@vtk.be")
    assert response["Location"] == "/login/"
    assert "geen toegang tot Maatwerk" in client.get("/login/").content.decode()
    assert AuditLog.objects.filter(action="geweigerd").exists()
    assert not User.objects.filter(email="vreemde@vtk.be").exists()


def test_ensure_beheerders(db, settings):
    from django.core.management import call_command

    settings.INITIAL_BEHEERDERS = ["Sofie@vtk.be"]
    call_command("ensure_beheerders")
    assert User.objects.get(email="sofie@vtk.be").beheerder


def test_a_beheerder_gets_the_name_shiften_knows(db, settings, make_user):
    settings.INITIAL_BEHEERDERS = ["lotte.desmet@vtk.be"]
    make_user("lotte.desmet@vtk.be", beheerder=True)  # named from the address: "Lotte Desmet"
    with shiften_says({"first_name": "Lotte", "last_name": "De Smet", "werkgroepen": ["it"]}):
        assert refusal_reason("lotte.desmet@vtk.be") is None
    lotte = User.objects.get(email="lotte.desmet@vtk.be")
    assert (lotte.full_name, lotte.access_via) == ("Lotte De Smet", User.Via.BEHEERDER)
    # Shiften down: the name stays.
    access.forget()
    with shiften_says(shiften.UNREACHABLE):
        assert refusal_reason("lotte.desmet@vtk.be") is None
    assert User.objects.get(email="lotte.desmet@vtk.be").full_name == "Lotte De Smet"
