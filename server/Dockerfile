# The Maatwerk server (W2). Built from the repository's root (server/compose.yml), so that the image takes the
# browser version of exactly this version: Cargo.toml's.

# Stage 1: the browser version, the release asset maatwerk-web-<version>.tar.gz (GitHub Actions builds it with the
# release). WEB_BUNDLE_URL overrides where it comes from (a test build).
FROM python:3.13-slim AS web
ARG WEB_BUNDLE_URL=""
RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml /src/Cargo.toml
RUN set -eu; \
    v="$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version *= *"\([^"]*\)".*/\1/p}' /src/Cargo.toml)"; \
    url="${WEB_BUNDLE_URL:-https://github.com/VTKRevue/maatwerk/releases/download/v$v/maatwerk-web-$v.tar.gz}"; \
    echo "webversie: $url"; mkdir /web && curl -fsSL "$url" | tar -xz --no-same-owner -C /web \
 && test -f /web/index.html && chmod -R a+rX /web

# Stage 2: the Python dependencies. revue-login is a private GitHub repo, fetched over ssh with the read-only
# deploy key compose.yml hands to this build (REVUE_LOGIN_DEPLOY_KEY); git and ssh stay in this stage.
FROM python:3.13-slim AS deps
ENV UV_COMPILE_BYTECODE=1 \
    UV_LINK_MODE=copy
COPY --from=ghcr.io/astral-sh/uv:0.11 /uv /uvx /bin/
RUN apt-get update && apt-get install -y --no-install-recommends git openssh-client \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir -p -m 700 /root/.ssh \
 && echo "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl" \
    > /root/.ssh/known_hosts
WORKDIR /app
COPY server/pyproject.toml server/uv.lock ./
RUN --mount=type=ssh uv sync --frozen --no-dev --no-install-project

# Stage 3: the app, with ffmpeg (the tracks to Opus at upload).
FROM python:3.13-slim
ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    PATH="/app/.venv/bin:$PATH" \
    DATA_DIR=/data \
    WEB_DIR=/app/web \
    WEB_CONCURRENCY=2
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=deps /app/.venv /app/.venv
COPY server/ .
COPY --from=web /web /app/web
RUN chmod -R a+rX /app
RUN SECRET_KEY=build DATA_DIR=/tmp/build-data python manage.py collectstatic --noinput && rm -rf /tmp/build-data

# Run as an unprivileged user; the data folder mounted on /data must belong to uid 10001.
RUN useradd --system --uid 10001 --no-create-home maatwerk && mkdir -p /data && chown maatwerk /data
USER maatwerk
VOLUME /data
EXPOSE 8000
ENTRYPOINT ["/app/deploy/entrypoint.sh"]
LABEL be.vtk.revue.app=maatwerk
# Uvicorn workers (ASGI): a track download streams without holding a worker.
CMD ["gunicorn", "config.asgi:application", "-k", "uvicorn_worker.UvicornWorker", "--bind", "0.0.0.0:8000", "--graceful-timeout", "10", "--access-logfile", "-"]
# Last, so a new version doesn't undo the cached layers above.
ARG GIT_COMMIT=""
ENV GIT_COMMIT=$GIT_COMMIT
