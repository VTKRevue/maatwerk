from django.conf import settings


def site(request):
    user = getattr(request, "user", None)
    beheerder = bool(user and user.is_authenticated and user.beheerder)
    new = 0
    if beheerder:  # the Meldingen tab's count
        from meldingen.api import new_for

        new = new_for(user).count()
    return {
        "dev_login_button": settings.DEV_LOGIN and settings.DEBUG,
        "is_beheerder": beheerder,
        "new_meldingen": new,
        "git_commit": settings.GIT_COMMIT[:7],
    }
