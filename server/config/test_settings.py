"""Settings for pytest: debug on, fixed secret, a temporary data folder, no Shiften."""

import os
import tempfile

os.environ.setdefault("DEBUG", "1")
os.environ.setdefault("SECRET_KEY", "test-secret")
os.environ["DATA_DIR"] = tempfile.mkdtemp(prefix="maatwerk-test-")
os.environ.setdefault("ALLOWED_EMAIL_DOMAINS", "vtk.be")

from .settings import *  # noqa: E402,F403

PASSWORD_HASHERS = ["django.contrib.auth.hashers.MD5PasswordHasher"]
DEV_LOGIN = False
DEV_LOGIN_PASSWORD = ""
SHIFTEN_API_KEY = ""
INITIAL_BEHEERDERS = []
TRANSCODE_JOBS = 2
# ffmpeg: FFMPEG, else MW_FFMPEG (scripts/env.sh: a workstation whose own ffmpeg is broken), else the PATH's.
if "FFMPEG" not in os.environ and os.environ.get("MW_FFMPEG"):
    FFMPEG = os.environ["MW_FFMPEG"]
# pytest runs with DEBUG off: WhiteNoise finds the static files without collectstatic.
WHITENOISE_USE_FINDERS = True
