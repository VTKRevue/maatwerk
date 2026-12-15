"""Who may log in to Maatwerk (revue_login's policy, REVUE_LOGIN_POLICY): accounts.access."""

from revue_login.policy import Policy

from core.models import audit

from . import access
from .models import User


class MaatwerkLogin(Policy):
    def user_for_email(self, email):
        return access.user_for(email)

    def not_allowed(self, email):
        groups = access.werkgroepen_text()
        if access.decide(email).unsure:
            return (f"Maatwerk kan nu niet nagaan of {email} in {groups or 'een werkgroep'} zit: de ledenlijst van de "
                    "Revue is nu niet bereikbaar. Probeer het later opnieuw, of vraag een beheerder om je toe te voegen.")
        return (f"{email} heeft geen toegang tot Maatwerk{f': het is voor {groups}' if groups else ''}. "
                "Vraag een beheerder om je toe te voegen.")

    def name(self, user):
        return user.full_name

    def dev_login_users(self):
        return User.objects.filter(is_active=True)

    def audit(self, actor, action, text):
        audit(actor, action, text)

    def google_login(self, user, uid, copy=None):
        if user.google_sub != uid:
            user.google_sub = uid
            user.save(update_fields=["google_sub"])
        if copy is not None:
            copy.google_sub = uid
