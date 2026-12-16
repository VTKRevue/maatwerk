"""Django settings for the Maatwerk server (the browser version's login, packages and tracks).

All deploy-specific values come from environment variables (see .env.example). A local `.env` file is read in
development; real environment variables win. Laid out like Revue Shiften's: same login (revue-login), same deploy.
"""

import os
from pathlib import Path
from urllib.parse import urlsplit

BASE_DIR = Path(__file__).resolve().parent.parent


def _load_dotenv(path: Path) -> None:
    if not path.exists():
        return
    for line in path.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        os.environ.setdefault(key.strip(), value.strip().strip('"').strip("'"))


_load_dotenv(BASE_DIR / ".env")


def env(key: str, default: str = "") -> str:
    return os.environ.get(key, default)


def env_bool(key: str, default: bool = False) -> bool:
    return env(key, str(default)).lower() in {"1", "true", "yes", "on"}


def env_list(key: str, default: str = "") -> list[str]:
    return [item.strip() for item in env(key, default).split(",") if item.strip()]


DEBUG = env_bool("DEBUG")
SECRET_KEY = env("SECRET_KEY", "dev-only-insecure-key" if DEBUG else "")
if not SECRET_KEY:
    raise RuntimeError("SECRET_KEY must be set when DEBUG is off")

# Where band members find the app, e.g. https://revue.vtk.be/maatwerk. With a path, the proxy strips it
# (location /maatwerk/ → /) and Django puts it back in front of every url it makes (config.asgi).
SITE_URL = env("SITE_URL", "http://localhost:8000").rstrip("/")
_site = urlsplit(SITE_URL)
FORCE_SCRIPT_NAME = _site.path or None
ALLOWED_HOSTS = env_list("ALLOWED_HOSTS", "localhost,127.0.0.1")
if "127.0.0.1" not in ALLOWED_HOSTS:  # the container healthcheck asks for http://127.0.0.1:8000/healthz
    ALLOWED_HOSTS.append("127.0.0.1")
CSRF_TRUSTED_ORIGINS = env_list("CSRF_TRUSTED_ORIGINS", f"{_site.scheme}://{_site.netloc}")

# revue.vtk.be also serves the website and Shiften: our cookies only go to our own path, under our own names.
SESSION_COOKIE_NAME = "maatwerk_sessionid"
CSRF_COOKIE_NAME = "maatwerk_csrftoken"
CSRF_FAILURE_VIEW = "core.views.csrf_failure"  # JSON for api/…
SESSION_COOKIE_PATH = CSRF_COOKIE_PATH = FORCE_SCRIPT_NAME or "/"
# Log in once: a year without a visit logs out (browsers keep a cookie 400 days at most).
SESSION_COOKIE_AGE = 60 * 60 * 24 * 400
SESSION_SAVE_EVERY_REQUEST = False
SESSION_ENGINE = "revue_login.sessions"

# "Log in as" anyone without Google (revue_login.views.dev_login). Locally with DEBUG; on the server only behind
# a long DEV_LOGIN_PASSWORD, and such a login lasts an hour.
DEV_LOGIN = env_bool("DEV_LOGIN")
DEV_LOGIN_PASSWORD = env("DEV_LOGIN_PASSWORD")
if DEV_LOGIN and not DEBUG and len(DEV_LOGIN_PASSWORD) < 15:
    raise RuntimeError("DEV_LOGIN without DEBUG needs a DEV_LOGIN_PASSWORD of at least 15 characters")

INSTALLED_APPS = [
    "django.contrib.auth",
    "django.contrib.contenttypes",
    "django.contrib.sessions",
    "django.contrib.messages",
    "whitenoise.runserver_nostatic",
    "django.contrib.staticfiles",
    "allauth",
    "allauth.account",
    "allauth.socialaccount",
    "allauth.socialaccount.providers.google",
    "revue_login",
    "core",
    "accounts",
    "library",
    "eigen",
    "meldingen",
    "stats",
]

MIDDLEWARE = [
    "django.middleware.security.SecurityMiddleware",
    "core.middleware.CrossOriginIsolation",  # before WhiteNoise: its files get the headers too
    "whitenoise.middleware.WhiteNoiseMiddleware",
    "django.contrib.sessions.middleware.SessionMiddleware",
    "django.middleware.common.CommonMiddleware",
    "django.middleware.csrf.CsrfViewMiddleware",
    "django.contrib.auth.middleware.AuthenticationMiddleware",
    "django.contrib.messages.middleware.MessageMiddleware",
    "django.middleware.clickjacking.XFrameOptionsMiddleware",
    "allauth.account.middleware.AccountMiddleware",
    "core.middleware.LoginRequired",
]

ROOT_URLCONF = "config.urls"

TEMPLATES = [
    {
        "BACKEND": "django.template.backends.django.DjangoTemplates",
        "DIRS": [BASE_DIR / "templates"],
        "APP_DIRS": True,
        "OPTIONS": {
            "context_processors": [
                "django.template.context_processors.request",
                "django.contrib.auth.context_processors.auth",
                "django.contrib.messages.context_processors.messages",
                "core.context_processors.site",
            ],
        },
    },
]

WSGI_APPLICATION = "config.wsgi.application"

# The database, the packages and their unpacked shows (library.processing).
DATA_DIR = Path(env("DATA_DIR", str(BASE_DIR / "data")))
DATA_DIR.mkdir(parents=True, exist_ok=True)
# Beheer uploads in chunks of UPLOAD_CHUNK (library.beheer); a larger form upload would go to the data folder.
FILE_UPLOAD_MAX_MEMORY_SIZE = 4 * 1024 * 1024
FILE_UPLOAD_TEMP_DIR = DATA_DIR / "upload-tmp"
FILE_UPLOAD_TEMP_DIR.mkdir(exist_ok=True)
# Largest package accepted (bytes). Beheer uploads it in chunks of UPLOAD_CHUNK bytes (library.beheer): no request
# is larger than that, so a proxy with a small body limit passes them, and a broken upload resumes.
MAX_PACKAGE_BYTES = int(env("MAX_PACKAGE_MB", "5000")) * 1024 * 1024
UPLOAD_CHUNK = 4 * 1024 * 1024
DATA_UPLOAD_MAX_MEMORY_SIZE = 2 * UPLOAD_CHUNK

# The browser version (index.html, main.js, the wasm modules): a release's maatwerk-web bundle, unpacked
# (Dockerfile). Locally: what scripts/web-build.sh staged.
WEB_DIR = Path(env("WEB_DIR", str(BASE_DIR / "web")))
# ffmpeg converts the tracks to Opus at upload (library.processing).
FFMPEG = env("FFMPEG", "ffmpeg")
OPUS_BITRATE = env("OPUS_BITRATE", "160k")
# ffmpeg processes at once while a package is processed (the server is shared: keep a core or two free).
TRANSCODE_JOBS = int(env("TRANSCODE_JOBS", "2"))
# ffmpeg per track at most this long (s): a hung conversion fails the package instead of stopping the queue.
TRANSCODE_TIMEOUT = int(env("TRANSCODE_TIMEOUT", "1800"))
# The worker's daily jobs (core.retention, then core.backup's nightly copy); the tests switch them off.
WORKER_DAILY_JOBS = True
# Kept free on the data disk (bytes) when accepting an upload or unpacking: the database is on the same disk.
DISK_RESERVE = int(env("DISK_RESERVE_MB", "2000")) * 1024 * 1024

GIT_COMMIT = env("GIT_COMMIT")
# Beheer → Versie (core.updates): request/ (the app asks there) and status/ (read only: the host answers there),
# mounted by compose.yml from server/update/.
UPDATE_DIR = Path(env("UPDATE_DIR", "/update"))

DATABASES = {
    "default": {
        "ENGINE": "django.db.backends.sqlite3",
        "NAME": DATA_DIR / "maatwerk.sqlite3",
        "OPTIONS": {
            "transaction_mode": "IMMEDIATE",
            "timeout": 20,
            "init_command": "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;",
        },
    }
}

AUTH_USER_MODEL = "accounts.User"
AUTHENTICATION_BACKENDS = [
    "django.contrib.auth.backends.ModelBackend",
    "allauth.account.auth_backends.AuthenticationBackend",
]
LOGIN_URL = "login"
LOGIN_REDIRECT_URL = "app"
LOGOUT_REDIRECT_URL = "login"

# --- Logging in: revue-login (Google, links, sessions), shared with Shiften -------------------------------------
ALLOWED_EMAIL_DOMAINS = env_list("ALLOWED_EMAIL_DOMAINS", "vtk.be")
# These addresses become beheerder at every start (comma-separated): they upload packages and manage access.
INITIAL_BEHEERDERS = env_list("INITIAL_BEHEERDERS")
# Who may in, besides the beheerders and the list in Beheer → Toegang: the members of Beheer → Toegang's werkgroepen
# in Shiften (asked at login through Shiften's /api/lid/, with the shared key MAATWERK_API_KEY in both .env files;
# Beheer's dropdown lists Shiften's /api/werkgroepen/). SHIFTEN_WERKGROEPEN is only the starting value: the
# werkgroepen table is filled from it once, at the first migrate (accounts 0003); from then on Beheer decides.
SHIFTEN_URL = env("SHIFTEN_URL", "https://revue.vtk.be/shiften").rstrip("/")
SHIFTEN_API_KEY = env("SHIFTEN_API_KEY")
SHIFTEN_WERKGROEPEN = env_list("SHIFTEN_WERKGROEPEN", "muziek")

REVUE_LOGIN_POLICY = "accounts.login.MaatwerkLogin"
REVUE_LOGIN_LINK_MODEL = "accounts.LoginLink"
REVUE_LOGIN_SESSION_MODEL = "accounts.MemberSession"
ACCOUNT_ADAPTER = "revue_login.google.AccountAdapter"
SOCIALACCOUNT_ADAPTER = "revue_login.google.SocialAccountAdapter"
ACCOUNT_USER_MODEL_USERNAME_FIELD = None
ACCOUNT_LOGIN_METHODS = {"email"}
ACCOUNT_SIGNUP_FIELDS = ["email*"]
ACCOUNT_EMAIL_VERIFICATION = "none"
ACCOUNT_DEFAULT_HTTP_PROTOCOL = "https" if SITE_URL.startswith("https") else "http"
ACCOUNT_LOGOUT_ON_GET = False
SOCIALACCOUNT_ONLY = True
SOCIALACCOUNT_EMAIL_AUTHENTICATION = True
SOCIALACCOUNT_EMAIL_AUTHENTICATION_AUTO_CONNECT = True
SOCIALACCOUNT_STORE_TOKENS = False
SOCIALACCOUNT_PROVIDERS = {
    "google": {
        "APPS": [{"client_id": env("GOOGLE_CLIENT_ID"), "secret": env("GOOGLE_CLIENT_SECRET"), "key": ""}],
        "SCOPE": ["profile", "email"],
        "AUTH_PARAMS": {
            "prompt": "select_account",
            **({"hd": ALLOWED_EMAIL_DOMAINS[0]} if len(ALLOWED_EMAIL_DOMAINS) == 1 else {}),
        },
    }
}

LANGUAGE_CODE = "nl-be"
TIME_ZONE = "Europe/Brussels"
USE_I18N = True
USE_TZ = True

# Absolute: under ASGI Django would prefix a relative STATIC_URL before the first request sets the script prefix.
STATIC_URL = f"{FORCE_SCRIPT_NAME or ''}/static/"
STATIC_ROOT = Path(env("STATIC_ROOT", str(BASE_DIR / "staticfiles")))
STATICFILES_DIRS = [BASE_DIR / "static"]
STORAGES = {
    "default": {"BACKEND": "django.core.files.storage.FileSystemStorage"},
    "staticfiles": {
        "BACKEND": (
            "django.contrib.staticfiles.storage.StaticFilesStorage"
            if DEBUG
            else "whitenoise.storage.CompressedManifestStaticFilesStorage"
        )
    },
}

DEFAULT_AUTO_FIELD = "django.db.models.BigAutoField"

if not DEBUG:
    SECURE_PROXY_SSL_HEADER = ("HTTP_X_FORWARDED_PROTO", "https")
    SESSION_COOKIE_SECURE = SITE_URL.startswith("https")
    CSRF_COOKIE_SECURE = SITE_URL.startswith("https")
    SILENCED_SYSTEM_CHECKS = ["security.W004", "security.W008"]

LOGGING = {
    "version": 1,
    "disable_existing_loggers": False,
    "handlers": {"console": {"class": "logging.StreamHandler"}},
    "root": {"handlers": ["console"], "level": "INFO"},
}
