#!/usr/bin/env bash
# On the server, in a clone of the public repo VTKRevue/maatwerk: install or update the Maatwerk server.
#   server/deploy/update.sh             the newest release (tag v*) whose browser version is published
#   server/deploy/update.sh v0.5.0      that release
#   server/deploy/update.sh --if-asked  what maatwerk-update.service runs (deploy/install-updater.sh): the release
#                                       Beheer → Versie asked for, if it asked and it is newer than what runs
# The image takes the browser version of the same release (server/Dockerfile). It is built first; packages the worker
# is processing or has waiting are finished then (at most WORKER_WAIT_MAX seconds; after that the worker starts them
# again once the new version runs). Right before the new version starts, the database is copied to data/backup/; if
# it does not come up healthy, the previous one is put back with that copy. Those copies stay 30 days (the newest two
# always, at most ten). A build that fails changes nothing: the previous version keeps running. Each step has a time
# limit (core/updates.py's STOPPED counts on them). One update at a time: a second one waits for the first.
#
# The app and --if-asked only talk through files in server/data/update/ (server/core/updates.py reads them):
#   request      the app asks for an update: one line, the tag (validated here, and it must be a published release
#                newer than what runs); this script removes it
#   status       key=value lines about the last update: state (busy, done, failed), started, finished, tag
#   update.log   its output
# Under systemd --if-asked runs as root; the update itself runs as the owner of this checkout, exactly as by hand.
# Root never reads or writes in data/update/ itself: that is done as the app, which owns it (as_app).
set -euo pipefail

repo=https://github.com/VTKRevue/maatwerk
: "${WORKER_WAIT_MAX:=900}" "${WORKER_WAIT_STEP:=10}"
# The packages being processed or waiting, counted in the running app's database (the image's own Python; read only).
COUNT_BUSY="import sqlite3; c = sqlite3.connect('file:/data/maatwerk.sqlite3?mode=ro', uri=True); \
print(c.execute(\"select count(*) from library_package where status in ('bezig', 'wachtend')\").fetchone()[0])"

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

published() {  # the release of tag $1 has its browser version (a tag without a finished release does not)
    local v="${1#v}"
    curl -fsIL --max-time 60 -o /dev/null "$repo/releases/download/$1/maatwerk-web-$v.tar.gz"
}

wait_for_worker() {  # in server/: until the worker has nothing to do, at most WORKER_WAIT_MAX seconds
    local n waited=0
    docker compose ps --status running --services 2>/dev/null | grep -qx worker || return 0
    while :; do
        n="$(docker compose exec -T web python -c "$COUNT_BUSY" 2>/dev/null)" || n=""
        if ! [[ "$n" =~ ^[0-9]+$ ]]; then
            echo "(kon niet nakijken of de worker iets verwerkt; verder)"
            return 0
        fi
        [ "$n" -gt 0 ] || return 0
        if [ "$waited" -ge "$WORKER_WAIT_MAX" ]; then
            echo "De worker is na $waited s nog bezig ($n pakket(ten)): toch verder; hij begint ze opnieuw na de update."
            return 0
        fi
        [ "$waited" -gt 0 ] || echo "Wacht tot de worker klaar is: $n pakket(ten) in verwerking of wachtend…"
        sleep "$WORKER_WAIT_STEP"
        waited=$((waited + WORKER_WAIT_STEP))
    done
}

checkout() {  # in server/: $1, a tag or commit; GIT_COMMIT for the image (Beheer → Versie shows it)
    git -c advice.detachedHead=false checkout --quiet "$1"
    GIT_COMMIT="$(git rev-parse HEAD)"
    export GIT_COMMIT
}

start() {  # in server/: what is checked out ($1 says which); after `docker compose build` its build is cached (seconds)
    echo "\$ docker compose up -d --build --wait  ($1)"
    docker compose up -d --build --wait --wait-timeout 300
}

# All of it in functions: bash reads a script while it runs, and the checkout below replaces this file.
update() {
exec 9<.
if ! flock -n 9; then
    echo "Er loopt al een update; wacht tot die klaar is…"
    flock 9
fi
timeout 300 git fetch --tags --quiet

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
echo "\$ git checkout $tag"
checkout "$tag"
echo "\$ docker compose build  ($tag)"
if ! timeout 1800 docker compose build; then
    checkout "$previous"
    echo "Maatwerk $tag bouwt niet; $previous draait gewoon verder." >&2
    exit 1
fi
wait_for_worker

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

if ! start "$tag"; then
    echo "Maatwerk $tag start niet gezond: terug naar $previous." >&2
    docker compose logs --tail 40 web >&2 || true
    docker compose stop >/dev/null || true
    if [ -n "$backup" ]; then
        cp -p "$backup" "$db"
        rm -f "$db-wal" "$db-shm"
        echo "Database teruggezet van server/$backup." >&2
    fi
    checkout "$previous"
    start "$previous"
    echo "Maatwerk draait terug op $previous. Bekijk wat misliep voor je $tag opnieuw probeert." >&2
    exit 1
fi
docker image prune -f --filter label=be.vtk.revue.app=maatwerk >/dev/null || true
echo "Maatwerk $tag draait."
}

as_app() {  # as the app, in server/data/update/: runs "$@" there as the owner of server/data (uid 10001)
    # Root only goes in (cd: the app may not pass the folders above it, a home folder say); every read, write and rm
    # there is the app's own, so a link the app put there reaches nothing the app could not reach itself.
    local ids
    ids="$(stat -c %u:%g server/data)" || return 1
    (
        cd -P -- ./server/data/update || exit 1
        if [ "$(id -u)" != 0 ]; then
            exec "$@"
        elif [ "${ids%:*}" = 0 ]; then
            echo "server/data is van root; de app (uid 10001) hoort er eigenaar van te zijn (server/README.md)." >&2
            exit 1
        elif command -v setpriv >/dev/null; then
            exec setpriv --reuid="${ids%:*}" --regid="${ids#*:}" --clear-groups -- "$@"
        else
            name="$(getent passwd "${ids%:*}" | cut -d: -f1)" || name=""
            [ -n "$name" ] || { echo "Geen setpriv, en uid ${ids%:*} heeft geen naam voor runuser." >&2; exit 1; }
            exec runuser -u "$name" -- "$@"
        fi
    )
}

write_status() {  # write_status LINE...: replaces data/update/status at once, so the app never reads half of it
    # (links there are removed: mv would look where they point)
    as_app sh -c 'rm -f status.tmp && { [ ! -L status ] || rm -f status; } && printf "%s\n" "$@" >status.tmp \
        && mv -f -- status.tmp status' sh "$@"
}

log() {  # its input into data/update/update.log, and on (to the journal)
    as_app sh -c 'rm -f update.log && exec tee update.log'
}

as_owner() {  # as the owner of this checkout (root under systemd: git with their safe.directory, docker as by hand)
    local owner
    owner="$(stat -c %U .)"
    if [ "$(id -u)" = 0 ] && [ "$owner" != root ]; then
        runuser -u "$owner" -- env HOME="$(getent passwd "$owner" | cut -d: -f6)" "$@"
    else
        "$@"
    fi
}

if_asked() {  # $1: this script; Beheer → Versie's request, if there is one
    local kind tag="" shown current started state=done
    kind="$(as_app sh -c '[ ! -e request ] && [ ! -L request ] || LC_ALL=C stat -c %F -- request')" || return 1
    [ -n "$kind" ] || return 0  # nothing asked
    if [ "$kind" = "regular file" ] || [ "$kind" = "regular empty file" ]; then
        IFS= read -r tag < <(as_app timeout 10 head -c 100 -- request) || true  # its first line, at most 100 bytes
        tag="${tag//[[:space:]]/}"
    fi
    as_app rm -rf -- request || true
    started="$(date -Iseconds)"
    shown="${tag//[^A-Za-z0-9._-]/?}"
    refuse() {
        echo "Geweigerd: $1" | log >&2
        write_status state=failed "started=$started" "finished=$(date -Iseconds)" "tag=${shown:0:40}"
        return 1
    }
    case "$kind" in
        "regular file" | "regular empty file") ;;
        *) refuse "data/update/request is geen gewoon bestand ($kind)."; return 1 ;;
    esac
    [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { refuse "'${shown:0:40}' is geen versie (vX.Y.Z)."; return 1; }
    # Only forward: a request never puts an older release back (by hand, update.sh vX still can).
    current="$(as_owner git describe --tags --abbrev=0 2>/dev/null)" || current=""
    if [ -z "$current" ] || [ "$tag" = "$current" ] \
        || [ "$(printf '%s\n' "$current" "$tag" | sort -V | tail -n 1)" != "$tag" ]; then
        refuse "$tag is niet nieuwer dan wat draait (${current:-onbekend})."
        return 1
    fi
    write_status state=busy "started=$started" "tag=$tag"
    published "$tag" || { refuse "$tag is geen release met de browserversie."; return 1; }
    set +e  # (the update in a process of its own; it stops at its first error itself)
    as_owner "$1" "$tag" 2>&1 | log
    [ "${PIPESTATUS[0]}" = 0 ] || state=failed
    set -e
    write_status "state=$state" "started=$started" "finished=$(date -Iseconds)" "tag=$tag"
    [ "$state" = done ]
}

main() {
    local self
    self="$(readlink -f "$0")"
    cd "$(dirname "$self")/../.."
    case "${1:-}" in
        --if-asked) if_asked "$self" ;;
        -*) echo "Gebruik: server/deploy/update.sh [vX.Y.Z | --if-asked]" >&2; exit 2 ;;
        *) update "$@" ;;
    esac
}
if [ "${BASH_SOURCE[0]}" = "$0" ]; then  # not when a test sources it for prune_backups
    main "$@"
    exit
fi
