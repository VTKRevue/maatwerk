#!/usr/bin/env bash
# On the server, in a clone of the public repo VTKRevue/maatwerk: install or update the Maatwerk server.
#   server/deploy/update.sh            the newest release (tag v*)
#   server/deploy/update.sh v0.5.0     that release
# The image takes the browser version of the same release (server/Dockerfile).
set -euo pipefail
cd "$(dirname "$0")/../.."
git fetch --tags --quiet
tag="${1:-$(git tag -l 'v*' --sort=-v:refname | head -n1)}"
[ -n "$tag" ] || { echo "Geen release (tag v*) gevonden." >&2; exit 1; }
echo "\$ git checkout $tag"
git -c advice.detachedHead=false checkout --quiet "$tag"
cd server
export GIT_COMMIT="$(git rev-parse HEAD)"
echo "\$ docker compose up -d --build --wait"
docker compose up -d --build --wait --wait-timeout 300
docker image prune -f --filter label=be.vtk.revue.app=maatwerk >/dev/null || true
echo "Maatwerk $tag draait."
