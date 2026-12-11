"""Who may use Maatwerk (WEB-CONCEPT §10): the beheerders, the addresses of Beheer → Toegang, and the members of
the werkgroepen SHIFTEN_WERKGROEPEN in Shiften (asked at every login). A user who was let in through Shiften keeps
in while Shiften cannot be reached; a user made inactive in Beheer never gets in."""

import time
from dataclasses import dataclass

from django.conf import settings
from django.utils import timezone

from . import shiften
from .models import Access, User, names_from_email

# One login asks several times in a row (allauth, then the refusal check): Shiften is asked once per address in
# this many seconds.
CACHE_S = 60
_cache: dict[str, tuple[float, "Decision"]] = {}


@dataclass(frozen=True)
class Decision:
    allowed: bool
    via: str = ""
    first_name: str = ""
    last_name: str = ""


def decide(email: str) -> Decision:
    """Whether `email` (lower case) may in, and how."""
    now = time.monotonic()
    hit = _cache.get(email)
    if hit and now - hit[0] < CACHE_S:
        return hit[1]
    decision = _decide(email)
    _cache[email] = (now, decision)
    return decision


def forget(email: str | None = None) -> None:
    """Drops the cached answers (an access added or removed, tests)."""
    if email is None:
        _cache.clear()
    else:
        _cache.pop(email, None)


def _decide(email: str) -> Decision:
    user = User.objects.filter(email=email).first()
    if user is not None and not user.is_active:
        return Decision(False)
    found = shiften.member(email)
    # Shiften's name for whoever it knows, also when they get in another way (an address guesses it wrong:
    # lotte.desmet → "Desmet" for "De Smet").
    names = (found.get("first_name") or "", found.get("last_name") or "") if isinstance(found, dict) else ("", "")
    if (user is not None and user.beheerder) or email in [b.lower() for b in settings.INITIAL_BEHEERDERS]:
        return Decision(True, User.Via.BEHEERDER, *names)
    if Access.objects.filter(email=email).exists():
        return Decision(True, User.Via.LIJST, *names)
    if found is shiften.UNREACHABLE:
        if user is not None and user.access_via == User.Via.SHIFTEN:
            return Decision(True, User.Via.SHIFTEN)
        return Decision(False)
    if found and set(found.get("werkgroepen") or []) & set(settings.SHIFTEN_WERKGROEPEN):
        return Decision(True, User.Via.SHIFTEN, *names)
    return Decision(False)


def user_for(email: str) -> User | None:
    """The user behind `email` if they may in: made at the first login, with the name Shiften knows (else one
    guessed from the address); `access_via` follows the decision."""
    d = decide(email)
    if not d.allowed:
        return None
    user = User.objects.filter(email=email).first()
    if user is None:
        first, last = (d.first_name, d.last_name) if d.first_name else names_from_email(email)
        user = User.objects.create_user(email, first_name=first, last_name=last)
    changed = []
    if user.access_via != d.via:
        user.access_via = d.via
        changed.append("access_via")
    if d.first_name and (user.first_name, user.last_name) != (d.first_name, d.last_name):
        user.first_name, user.last_name = d.first_name, d.last_name
        changed += ["first_name", "last_name"]
    user.access_checked_at = timezone.now()
    user.save(update_fields=[*changed, "access_checked_at"])
    return user
