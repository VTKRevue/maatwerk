"""Who may use Maatwerk (WEB-CONCEPT §10, §11): the beheerders, the addresses of Beheer → Toegang, and the members
of Beheer → Toegang's werkgroepen in Shiften (asked at every login, and again once a day while logged in:
`recheck`). An address or werkgroep with an end date ("tot en met") counts until that day ends. A user who was let
in through Shiften keeps in while Shiften cannot be reached, for GRACE after Shiften last said yes (while their
werkgroep still counts); a user made inactive in Beheer never gets in."""

import time
from dataclasses import dataclass
from datetime import timedelta

from django.utils import timezone

from . import shiften
from .models import Access, User, Werkgroep, names_from_email

# One login asks several times in a row (allauth, then the refusal check): Shiften is asked once per address in
# this many seconds.
CACHE_S = 60
_cache: dict[str, tuple[float, "Decision"]] = {}
#: A logged-in user's access is decided again after this long (someone who left the band, or was taken off the
#: list, is out within a day: the session itself lasts a year).
RECHECK = timedelta(hours=24)
#: While Shiften cannot be reached, a user it let in before keeps in this long after its last yes.
GRACE = timedelta(days=30)


@dataclass(frozen=True)
class Decision:
    allowed: bool
    via: str = ""
    #: With via SHIFTEN: the werkgroep's slug that let them in.
    werkgroep: str = ""
    first_name: str = ""
    last_name: str = ""
    #: Allowed only because Shiften could not be asked (the grace), or refused because of that.
    unsure: bool = False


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


def active_werkgroepen() -> list[Werkgroep]:
    """The werkgroepen whose members may in now (by name), those past their end date left out."""
    return [w for w in Werkgroep.objects.all() if not w.expired]


def werkgroepen_text(groups: list[Werkgroep] | None = None) -> str:
    """ "de werkgroep Muziek", "de werkgroepen Muziek en IT" ("" when none counts): for the refusal and Beheer."""
    names = [w.name for w in (active_werkgroepen() if groups is None else groups)]
    if not names:
        return ""
    if len(names) == 1:
        return f"de werkgroep {names[0]}"
    return f"de werkgroepen {', '.join(names[:-1])} en {names[-1]}"


def _decide(email: str) -> Decision:
    user = User.objects.filter(email=email).first()
    if user is not None and not user.is_active:
        return Decision(False)
    # Local first: a beheerder or someone on the list gets in also while Shiften is down (shiften.member then
    # answers at once, see BREAK_S); Shiften is still asked, for the name and the other address.
    listed = Access.objects.filter(email=email).first()
    via = (User.Via.BEHEERDER if user is not None and user.beheerder
           else User.Via.LIJST if listed is not None and not listed.expired else None)
    groups = [w.slug for w in active_werkgroepen()]
    if via is None and not groups:
        return Decision(False)
    found = shiften.member(email)
    # Shiften knows "x@" and "revue.x@" as one member: a user made inactive under the other address stays out.
    other = found.get("email") if isinstance(found, dict) else None
    if isinstance(other, str) and other.strip().lower() != email:
        if User.objects.filter(email=other.strip().lower(), is_active=False).exists():
            return Decision(False)
    # Shiften's name for whoever it knows, also when they get in another way (an address guesses it wrong:
    # lotte.desmet → "Desmet" for "De Smet").
    known = found if isinstance(found, dict) else {}
    names = {"first_name": known.get("first_name") or "", "last_name": known.get("last_name") or ""}
    if via is not None:
        return Decision(True, via, **names)
    if found is shiften.UNREACHABLE:
        # The grace, only while the werkgroep that let them in still counts ("" = from before werkgroepen were
        # stored: any).
        if (user is not None and user.access_via == User.Via.SHIFTEN and user.access_checked_at is not None
                and timezone.now() - user.access_checked_at < GRACE
                and (user.access_werkgroep in groups if user.access_werkgroep else bool(groups))):
            return Decision(True, User.Via.SHIFTEN, werkgroep=user.access_werkgroep, unsure=True)
        return Decision(False, unsure=True)
    if found:
        member_of = set(found.get("werkgroepen") or [])
        for slug in groups:
            if slug in member_of:
                return Decision(True, User.Via.SHIFTEN, werkgroep=slug, **names)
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
    if user.access_werkgroep != d.werkgroep:
        user.access_werkgroep = d.werkgroep
        changed.append("access_werkgroep")
    if d.first_name and (user.first_name, user.last_name) != (d.first_name, d.last_name):
        user.first_name, user.last_name = d.first_name, d.last_name
        changed += ["first_name", "last_name"]
    if not d.unsure:  # the grace counts from the last time Shiften (or the list) said yes
        user.access_checked_at = timezone.now()
        changed.append("access_checked_at")
    if changed:
        user.save(update_fields=changed)
    return user


def recheck(user: User) -> bool:
    """Whether a logged-in `user` may still in: decided again (see RECHECK) when their last check is older than
    RECHECK. Beheerders and the list are local and cheap; Shiften is asked once a day per user (while it is down: see
    shiften.BREAK_S and CACHE_S, so a user in the grace costs no wait per request)."""
    if not user.is_active:
        return False
    checked = user.access_checked_at
    if checked is not None and timezone.now() - checked < RECHECK:
        return True
    hit = _cache.get(user.email)
    if not (hit and hit[1].unsure):  # while Shiften cannot tell, its last answer stands for CACHE_S
        forget(user.email)
    return user_for(user.email) is not None


def werkgroep_removed(slug: str) -> int:
    """Who got in through werkgroep `slug` (or through Shiften before werkgroepen were stored) is decided again at
    their next request (the middleware's recheck; no grace: access_checked_at is cleared). Returns how many."""
    forget()
    return (User.objects.filter(access_via=User.Via.SHIFTEN, access_werkgroep__in=[slug, ""])
            .update(access_checked_at=None))


def via_text(user: User, werkgroepen: dict[str, Werkgroep], listed: dict[str, Access]) -> str:
    """How `user` got in, for Beheer's user list: "beheerder", "via Muziek", "via de lijst (tot 15 maart)".
    `werkgroepen` by slug, `listed` (the access list) by address."""
    def until(d):
        today = timezone.localdate()
        when = f"{d.day} {MONTHS[d.month - 1]}{'' if d.year == today.year else f' {d.year}'}"
        return f" (verlopen op {when})" if d < today else f" (tot {when})"

    if user.access_via == User.Via.BEHEERDER:
        return "beheerder"
    if user.access_via == User.Via.LIJST:
        a = listed.get(user.email)
        return "via de lijst" + (until(a.until) if a is not None and a.until else "")
    if user.access_via == User.Via.SHIFTEN:
        w = werkgroepen.get(user.access_werkgroep)
        if w is None:
            return f"via {user.access_werkgroep}" if user.access_werkgroep else "via Shiften"
        return f"via {w.name}" + (until(w.until) if w.until else "")
    return ""


MONTHS = ["januari", "februari", "maart", "april", "mei", "juni", "juli", "augustus", "september", "oktober",
          "november", "december"]
