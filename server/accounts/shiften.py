"""Asks Revue Shiften whether an address is a member, and of which werkgroepen (Shiften's /api/lid/, with the key
both apps share: SHIFTEN_API_KEY here, MAATWERK_API_KEY there)."""

import logging

import requests
from django.conf import settings

log = logging.getLogger(__name__)

#: Shiften did not answer (down, slow, wrong key): neither yes nor no.
UNREACHABLE = object()


def member(email: str):
    """Shiften's member with this address: {"first_name", "last_name", "werkgroepen": [slug, …]}; None when it has
    none (or no key is set); UNREACHABLE when it could not tell."""
    if not settings.SHIFTEN_API_KEY:
        return None
    try:
        r = requests.get(
            f"{settings.SHIFTEN_URL}/api/lid/",
            params={"email": email},
            headers={"Authorization": f"Bearer {settings.SHIFTEN_API_KEY}"},
            timeout=4,
        )
    except requests.RequestException as e:
        log.warning("Shiften niet bereikbaar: %s", e)
        return UNREACHABLE
    if r.status_code == 404:
        return None
    if r.status_code != 200:
        log.warning("Shiften antwoordde %s op /api/lid/", r.status_code)
        return UNREACHABLE
    try:
        data = r.json()
    except ValueError:
        return UNREACHABLE
    return data if isinstance(data, dict) else UNREACHABLE
