"""Who uses Maatwerk: a user per Google account, made at the first login (accounts.access decides who may in),
the extra access list of Beheer → Toegang, and revue-login's tables."""

from django.contrib.auth.models import AbstractBaseUser, BaseUserManager, PermissionsMixin
from django.db import models
from django.utils import timezone
from revue_login.models import AbstractLoginLink, AbstractMemberSession


def names_from_email(email: str) -> tuple[str, str]:
    """A first guess at a name from an address: lotte.de.smet@… → ("Lotte", "De Smet")."""
    local = email.split("@", 1)[0].removeprefix("revue.")
    parts = [p for p in local.replace("_", ".").replace("-", ".").split(".") if p]
    if not parts:
        return "", ""
    return parts[0].capitalize(), " ".join(p.capitalize() for p in parts[1:])


class UserManager(BaseUserManager):
    use_in_migrations = True

    def create_user(self, email, password=None, **extra):
        if not email:
            raise ValueError("Een gebruiker heeft een e-mailadres nodig")
        email = self.normalize_email(email).lower()
        if not extra.get("first_name"):
            extra["first_name"], last = names_from_email(email)
            extra.setdefault("last_name", last)
        user = self.model(email=email, **extra)
        if password:
            user.set_password(password)
        else:
            user.set_unusable_password()
        user.save(using=self._db)
        return user

    def create_superuser(self, email, password=None, **extra):
        extra.setdefault("is_staff", True)
        extra.setdefault("is_superuser", True)
        extra.setdefault("beheerder", True)
        return self.create_user(email, password, **extra)


class User(AbstractBaseUser, PermissionsMixin):
    """A band member (or anyone with access). Logs in with Google; made at the first login."""

    class Via(models.TextChoices):
        BEHEERDER = "beheerder", "Beheerder"
        LIJST = "lijst", "Toegangslijst"
        SHIFTEN = "shiften", "Werkgroep in Shiften"

    email = models.EmailField("e-mailadres", unique=True)
    first_name = models.CharField("voornaam", max_length=60, blank=True)
    last_name = models.CharField("achternaam", max_length=80, blank=True)
    is_active = models.BooleanField("actief", default=True, help_text="Wie niet actief is, kan niet inloggen.")
    beheerder = models.BooleanField("beheerder", default=False, help_text="Mag pakketten uploaden en toegang geven.")
    is_staff = models.BooleanField("toegang tot Django-admin", default=False)
    google_sub = models.CharField(max_length=64, blank=True, editable=False)
    date_joined = models.DateTimeField("eerste keer", default=timezone.now)
    # How the last login got in, and when that was checked (accounts.access).
    access_via = models.CharField("toegang via", max_length=12, choices=Via.choices, blank=True)
    access_checked_at = models.DateTimeField("toegang nagekeken", null=True, blank=True)

    objects = UserManager()

    USERNAME_FIELD = "email"
    EMAIL_FIELD = "email"
    REQUIRED_FIELDS: list[str] = []

    class Meta:
        ordering = ["first_name", "last_name"]
        verbose_name = "gebruiker"
        verbose_name_plural = "gebruikers"

    def __str__(self):
        return self.full_name

    @property
    def full_name(self) -> str:
        return f"{self.first_name} {self.last_name}".strip() or self.email

    def get_full_name(self):
        return self.full_name

    def get_short_name(self):
        return self.first_name or self.email


class Access(models.Model):
    """An address that may use Maatwerk without being in the werkgroep in Shiften (Beheer → Toegang)."""

    email = models.EmailField("e-mailadres", unique=True)
    note = models.CharField("waarom", max_length=120, blank=True)
    added_by = models.ForeignKey(User, null=True, blank=True, on_delete=models.SET_NULL, related_name="+")
    added_at = models.DateTimeField("toegevoegd op", auto_now_add=True)

    class Meta:
        ordering = ["email"]
        verbose_name = "toegang"
        verbose_name_plural = "toegangslijst"

    def __str__(self):
        return self.email

    def save(self, *args, **kwargs):
        self.email = self.email.strip().lower()
        super().save(*args, **kwargs)


class LoginLink(AbstractLoginLink):
    """A one-time login link (revue_login.logins)."""


class MemberSession(AbstractMemberSession):
    """A logged-in browser, with its user, device and last visit (revue_login.sessions)."""
