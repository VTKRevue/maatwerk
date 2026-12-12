from django.http import HttpResponse, JsonResponse
from django.shortcuts import render
from django.views.csrf import csrf_failure as django_csrf_failure


def healthz(request):
    return HttpResponse("ok", content_type="text/plain")


def privacy(request):
    """What Maatwerk keeps, why, how long, who sees it (public: also linked from the login page)."""
    return render(request, "privacy.html", {"tab": "privacy"})


def csrf_failure(request, reason=""):
    """A refused CSRF check: JSON for the browser version's api/…, Django's page elsewhere."""
    if request.path_info.startswith("/api/"):
        return JsonResponse({"fout": "De beveiligingscode (CSRF) ontbreekt of klopt niet. Herlaad de pagina."},
                            status=403)
    return django_csrf_failure(request, reason)
