from django.conf import settings


def site(request):
    user = getattr(request, "user", None)
    return {
        "dev_login_button": settings.DEV_LOGIN and settings.DEBUG,
        "is_beheerder": bool(user and user.is_authenticated and user.beheerder),
        "git_commit": settings.GIT_COMMIT[:7],
    }
