"""Settings for pytest: debug on, fixed secret, a temporary data folder, no Shiften."""

import atexit
import os
import shutil
import tempfile

os.environ.setdefault("DEBUG", "1")
os.environ.setdefault("SECRET_KEY", "test-secret")
# Only for the import of settings (each test gets its own folder, tests/conftest.py): removed again at the end.
os.environ["DATA_DIR"] = _data = tempfile.mkdtemp(prefix="maatwerk-test-")
atexit.register(shutil.rmtree, _data, ignore_errors=True)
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

# The worker's daily clean-up and nightly backup (tested on their own) would wait on the in-memory test database.
WORKER_DAILY_JOBS = False
