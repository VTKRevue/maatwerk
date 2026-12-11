from django.conf import settings
from django.core.management.base import BaseCommand

from accounts.models import User


class Command(BaseCommand):
    help = "Makes the addresses of INITIAL_BEHEERDERS beheerder (at every start, deploy/entrypoint.sh)."

    def handle(self, *args, **options):
        for email in settings.INITIAL_BEHEERDERS:
            email = email.strip().lower()
            user = User.objects.filter(email=email).first() or User.objects.create_user(email)
            if not user.beheerder or not user.is_active:
                user.beheerder = user.is_active = True
                user.save(update_fields=["beheerder", "is_active"])
                self.stdout.write(f"{email} is beheerder")
