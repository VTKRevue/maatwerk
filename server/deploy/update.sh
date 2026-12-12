#!/usr/bin/env bash
# On the server, in a clone of the public repo VTKRevue/maatwerk: install or update the Maatwerk server.
#   server/deploy/update.sh            the newest release (tag v*) whose browser version is published
#   server/deploy/update.sh v0.5.0     that release
# The image takes the browser version of the same release (server/Dockerfile). Before it starts the new version,
# the database is copied to data/backup/; if the new version does not come up healthy, the previous one is put
# back with that copy. Those copies stay 30 days (the newest two always, at most ten).
set -euo pipefail

prune_backups() {  # $1: the backup folder; the update copies by the time in their name, newest first
    local dir="$1" limit f n=0
    limit="maatwerk-$(date -d '30 days ago' +%Y%m%d-%H%M%S)"
    while IFS= read -r f; do
        n=$((n + 1))
        if [ "$n" -gt 10 ] || { [ "$n" -gt 2 ] && [[ "$f" < "$limit" ]]; }; then
            rm -f -- "${dir:?}/${f:?}"
        fi
    done < <(find "$dir" -maxdepth 1 -type f -name 'maatwerk-*.sqlite3' -printf '%f\n' \
             | grep -E '^maatwerk-[0-9]{8}-[0-9]{6}-' | sort -r)
}

# All of it in a function: bash reads a script while it runs, and the checkout below replaces this file.
main() {
cd "$(dirname "$0")/../.."
repo=https://github.com/VTKRevue/maatwerk
git fetch --tags --quiet

published() {  # the release of tag $1 has its browser version (a tag without a finished release does not)
    local v="${1#v}"
    curl -fsIL -o /dev/null "$repo/releases/download/$1/maatwerk-web-$v.tar.gz"
}

if [ -n "${1:-}" ]; then
    tag="$1"
else
    tag=""
    for t in $(git tag -l 'v*' --sort=-v:refname); do
        if published "$t"; then tag="$t"; break; fi
        echo "($t: nog geen release met de browserversie; overgeslagen)"
    done
fi
[ -n "$tag" ] || { echo "Geen release (tag v*) met de browserversie gevonden." >&2; exit 1; }
previous="$(git describe --tags --exact-match 2>/dev/null || git rev-parse HEAD)"

cd server
db=data/maatwerk.sqlite3
backup=""
if [ -f "$db" ]; then
    mkdir -p data/backup
    backup="data/backup/maatwerk-$(date +%Y%m%d-%H%M%S)-voor-$tag.sqlite3"
    if docker compose ps --status running --services 2>/dev/null | grep -qx web; then
        # A consistent copy while the app runs (SQLite's own backup).
        docker compose exec -T web python -c "import sqlite3, sys; s = sqlite3.connect('/data/maatwerk.sqlite3'); \
d = sqlite3.connect('/data/' + sys.argv[1]); s.backup(d); d.close()" "${backup#data/}"
    else
        cp -p "$db" "$backup"
    fi
    echo "Database bewaard: server/$backup"
    prune_backups data/backup
fi

start() {
    git -c advice.detachedHead=false checkout --quiet "$1"
    export GIT_COMMIT="$(git rev-parse HEAD)"
    echo "\$ docker compose up -d --build --wait  ($1)"
    docker compose up -d --build --wait --wait-timeout 300
}

echo "\$ git checkout $tag"
if ! start "$tag"; then
    echo "Maatwerk $tag start niet gezond: terug naar $previous." >&2
    docker compose logs --tail 40 web >&2 || true
    docker compose stop >/dev/null || true
    if [ -n "$backup" ]; then
        cp -p "$backup" "$db"
        rm -f "$db-wal" "$db-shm"
        echo "Database teruggezet van server/$backup." >&2
    fi
    start "$previous"
    echo "Maatwerk draait terug op $previous. Bekijk wat misliep voor je $tag opnieuw probeert." >&2
    exit 1
fi
docker image prune -f --filter label=be.vtk.revue.app=maatwerk >/dev/null || true
echo "Maatwerk $tag draait."
}
if [ "${BASH_SOURCE[0]}" = "$0" ]; then  # not when a test sources it for prune_backups
    main "$@"
    exit
fi
