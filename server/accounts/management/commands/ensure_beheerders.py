from django.conf import settings
from django.core.management.base import BaseCommand

from accounts.models import User


class Command(BaseCommand):
    help = ("Makes the addresses of INITIAL_BEHEERDERS beheerder when they have no user yet (at every start, "
            "deploy/entrypoint.sh). An existing user is left alone: a beheerder switched off in Beheer stays off.")

    def handle(self, *args, **options):
        for email in settings.INITIAL_BEHEERDERS:
            email = email.strip().lower()
            if email and not User.objects.filter(email=email).exists():
                User.objects.create_user(email, beheerder=True, access_via=User.Via.BEHEERDER)
                self.stdout.write(f"{email} is beheerder")
