#!/bin/sh
set -e
# The web container migrates; the worker (SKIP_MIGRATE=1) just starts.
if [ "$SKIP_MIGRATE" != "1" ]; then
  python manage.py migrate --noinput
  python manage.py ensure_beheerders
fi
exec "$@"
