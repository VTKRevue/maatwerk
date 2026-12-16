#!/usr/bin/env bash
# On the server, in a clone of the public repo VTKRevue/maatwerk: install or update the Maatwerk server.
#   server/deploy/update.sh             the newest release (tag v*) whose browser version is published
#   server/deploy/update.sh v0.5.0      that release
#   server/deploy/update.sh --if-asked  what maatwerk-update.service runs (deploy/install-updater.sh): when Beheer →
#                                       Versie asked, the newest published release, if it is newer than what runs
# The image takes the browser version of the same release (server/Dockerfile). It is built first; packages the worker
# is processing or has waiting are finished then (at most WORKER_WAIT_MAX seconds; after that the worker starts them
# again once the new version runs). Right before the new version starts, the database is copied to data/backup/; if
# it does not come up healthy, the previous one (what web ran, not what was checked out: what_runs) is built again and
# put back with that copy; if that does not start either, the log says so. Those copies stay 30 days (the newest two
# always, at most ten). A build that fails changes nothing: the previous version keeps running. Each step has a time
# limit (core/updates.py's STOPPED counts on them). One update at a time: a second one waits for the first.
#
# Every file in data/ belongs to the app (uid 10001), so the database or data/backup may be links: the copies are
# made inside a container, as the app (DB_COPY), never here. A link there reaches only what the app could anyway.
#
# Beheer → Versie and --if-asked talk through two folders in server/update/ (the checkout owner's, not mounted
# itself; deploy/install-updater.sh makes them; server/core/updates.py is the other side):
#   request/   the app's (mounted read-write at /update/request): it asks with an empty file. A request says nothing
#              but "update": which release is decided here. --if-asked only looks whether the folder is empty and
#              empties it (find -delete: links themselves, never followed); it never opens, reads or follows
#              anything in it.
#   status/    the checkout owner's (mounted read-only at /update/status): written here only.
#              status       key=value lines about the last update: state (busy, done, failed), started, finished, tag
#              update.log   its output
# Under systemd --if-asked runs as root; git and the update itself run as the owner of this checkout, as by hand.
set -euo pipefail

repo=https://github.com/VTKRevue/maatwerk
: "${WORKER_WAIT_MAX:=900}" "${WORKER_WAIT_STEP:=10}"
# The packages being processed or waiting, counted in the running app's database (the image's own Python; read only).
COUNT_BUSY="import sqlite3; c = sqlite3.connect('file:/data/maatwerk.sqlite3?mode=ro', uri=True); \
print(c.execute(\"select count(*) from library_package where status in ('bezig', 'wachtend')\").fetchone()[0])"
# The database copies, in a container as the app: python -c "$DB_COPY" WHAT DATA NAME (DATA: /data there).
#   backup NAME    a consistent copy (SQLite's own backup, also while the app runs) as backup/NAME; says "bewaard"
#                  (or "geen databank" when there is none: then no copy). Then the update copies pruned: by the time
#                  in their name, 30 days, the newest two always, at most ten (other files untouched); a prune that
#                  fails is only a warning (on stderr): the copy is there.
#   restore NAME   backup/NAME back as the database (with the app stopped): first copied next to it, then its -wal
#                  and -shm removed (a copy that is missing or fails leaves all of them as they were), then in place
# Here, not a file in the image: it must be the one this script was written for (a checkout replaces the files).
DB_COPY='
import datetime, os, re, shutil, sqlite3, sys
what, data, name = sys.argv[1:4]
if os.path.basename(name) != name or not name.endswith(".sqlite3"):
    sys.exit(f"geen naam voor een kopie: {name!r}")
db, folder = os.path.join(data, "maatwerk.sqlite3"), os.path.join(data, "backup")
copy = os.path.join(folder, name)
if what == "backup":
    if not os.path.isfile(db):
        print("geen databank")
        sys.exit()
    os.makedirs(folder, exist_ok=True)
    source, target = sqlite3.connect(db), sqlite3.connect(copy)
    source.backup(target)
    target.close()
    source.close()
    print("bewaard", flush=True)
    limit = "maatwerk-" + (datetime.datetime.now() - datetime.timedelta(days=30)).strftime("%Y%m%d-%H%M%S")
    try:
        copies = sorted((e.name for e in os.scandir(folder) if e.is_file(follow_symlinks=False)
                         and re.fullmatch(r"maatwerk-[0-9]{8}-[0-9]{6}-.*\.sqlite3", e.name)), reverse=True)
        for n, old in enumerate(copies, 1):
            if n > 10 or (n > 2 and old < limit):
                os.remove(os.path.join(folder, old))
    except OSError as e:
        print(f"(oude kopieën in backup/ niet opgekuist: {e})", file=sys.stderr)
elif what == "restore":
    shutil.copyfile(copy, db + ".terug")
    for suffix in ("-wal", "-shm"):
        try:
            os.remove(db + suffix)
        except FileNotFoundError:
            pass
    os.replace(db + ".terug", db)
else:
    sys.exit(f"onbekend: {what!r}")
'

published() {  # the release of tag $1 has its browser version (a tag without a finished release does not)
    local v="${1#v}"
    curl -fsIL --max-time 60 -o /dev/null "$repo/releases/download/$1/maatwerk-web-$v.tar.gz"
}

newest() {  # the first of "$@" (tags, newest first) whose release is published; the ones skipped on stderr
    local t
    for t in "$@"; do
        if published "$t"; then
            echo "$t"
            return 0
        fi
        echo "($t: nog geen release met de browserversie; overgeslagen)" >&2
    done
    return 1
}

runs() {  # in server/: the service $1 runs
    docker compose ps --status running --services 2>/dev/null | grep -qx "$1"
}

app_run() {  # in server/: python "$@" as the app, in a container of its own (--entrypoint: not the image's)
    timeout 600 docker compose run --rm --no-deps -T --entrypoint python web "$@"
}

app_python() {  # in server/: python "$@" as the app: in the running web, else in a container of its own
    if runs web; then
        timeout 600 docker compose exec -T web python "$@"
    else
        app_run "$@"
    fi
}

# In the checkout's root, "$@" before each command (as_owner, or nothing): the release that runs (its tag, else its
# commit), from the running web's GIT_COMMIT (checkout below); HEAD's only when web does not run or does not say. Not
# HEAD itself: an update that stopped half-way (a lost terminal, a failed run of an older script) can leave another
# release checked out than the one that runs.
what_runs() {
    local commit
    commit="$(cd server && "$@" timeout 60 docker compose exec -T web printenv GIT_COMMIT 2>/dev/null)" || commit=""
    if ! [[ "$commit" =~ ^[0-9a-f]{40}$ ]] || ! "$@" git rev-parse --quiet --verify "$commit^{commit}" >/dev/null; then
        commit="$("$@" git rev-parse HEAD)"
    fi
    "$@" git describe --tags --exact-match "$commit" 2>/dev/null || echo "$commit"
}

wait_for_worker() {  # in server/: until the worker has nothing to do, at most WORKER_WAIT_MAX seconds
    local n waited=0
    runs worker || return 0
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
local tag previous backup said
local -a tags=()
exec 9<.
if ! flock -n 9; then
    echo "Er loopt al een update; wacht tot die klaar is…"
    flock 9
fi
timeout 300 git fetch --tags --quiet

if [ -n "${1:-}" ]; then
    tag="$1"
else
    mapfile -t tags < <(git tag -l 'v*' --sort=-v:refname)
    tag="$(newest "${tags[@]}")" || { echo "Geen release (tag v*) met de browserversie gevonden." >&2; exit 1; }
fi
previous="$(what_runs)"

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

backup="maatwerk-$(date +%Y%m%d-%H%M%S)-voor-$tag.sqlite3"
said="$(app_python -c "$DB_COPY" backup /data "$backup")" || said=""
case "${said##*$'\n'}" in
    bewaard) echo "Database bewaard: server/data/backup/$backup" ;;
    "geen databank") backup="" ;;
    *)
        checkout "$previous"
        echo "De database kon niet bewaard worden: niet bijgewerkt, $previous draait gewoon verder." >&2
        exit 1
        ;;
esac

if ! start "$tag"; then
    echo "Maatwerk $tag start niet gezond: terug naar $previous." >&2
    docker compose logs --tail 40 web >&2 || true
    docker compose stop >/dev/null || true
    if [ -n "$backup" ]; then
        if runs web; then  # (never put back under a running app)
            checkout "$previous"
            echo "Maatwerk $tag stopt niet: de database is niet teruggezet. Stop het (docker compose stop), zet" \
                "server/data/backup/$backup terug (server/README.md, Terugzetten) en start dan $previous met" \
                "docker compose up -d." >&2
            exit 1
        fi
        if ! app_run -c "$DB_COPY" restore /data "$backup"; then
            checkout "$previous"
            echo "De database kon niet teruggezet worden: Maatwerk staat stil. Zet server/data/backup/$backup terug" \
                "(server/README.md, Terugzetten) en start dan $previous met docker compose up -d." >&2
            exit 1
        fi
        echo "Database teruggezet van server/data/backup/$backup." >&2
    fi
    checkout "$previous"
    echo "\$ docker compose build  ($previous)"  # (its image may be gone: docker image prune after it ran)
    if ! timeout 1800 docker compose build || ! start "$previous"; then
        docker compose logs --tail 40 web >&2 || true
        echo "Ook $previous start niet: Maatwerk staat stil. Bekijk wat misliep (in server/: docker compose logs" \
            "web), start het daarna met docker compose up -d ($previous staat klaar) of werk met de hand bij naar" \
            "een andere versie (server/deploy/update.sh vX.Y.Z)." >&2
        exit 1
    fi
    echo "Maatwerk draait terug op $previous. Bekijk wat misliep voor je $tag opnieuw probeert." >&2
    exit 1
fi
docker image prune -f --filter label=be.vtk.revue.app=maatwerk >/dev/null || true
echo "Maatwerk $tag draait."
}

as_owner() {  # as the owner of this checkout (root under systemd: git with their safe.directory, docker as by hand)
    local owner
    owner="$(stat -c %U "${top:?}")"
    if [ "$(id -u)" = 0 ] && [ "$owner" != root ]; then
        runuser -u "$owner" -- env HOME="$(getent passwd "$owner" | cut -d: -f6)" "$@"
    else
        "$@"
    fi
}

write_status() {  # write_status LINE...: replaces server/update/status/status at once (the app never reads half)
    printf '%s\n' "$@" >server/update/status/status.tmp
    mv -f -- server/update/status/status.tmp server/update/status/status
}

newer() {  # tag $2 is newer than tag $1
    [ "$1" != "$2" ] && [ "$(printf '%s\n' "$1" "$2" | sort -V | tail -n 1)" = "$2" ]
}

asked() {  # $1: this script, $2: when asked; the newest published release, if newer than what runs; writes the status
    local started="$2" current t tag state=done
    local -a tags=() later=()
    echo "Bijwerken gevraagd uit Beheer → Versie."
    if ! as_owner timeout 300 git fetch --tags --quiet; then
        echo "Mislukt: git fetch."
        write_status state=failed "started=$started" "finished=$(date -Iseconds)"
        return 1
    fi
    current="$(what_runs as_owner)" || current=""
    if ! [[ "$current" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "Geweigerd: niet duidelijk welke versie draait (${current:-geen tag}); werk met de hand bij."
        write_status state=failed "started=$started" "finished=$(date -Iseconds)"
        return 1
    fi
    mapfile -t tags < <(as_owner git tag -l 'v*' --sort=-v:refname)
    for t in "${tags[@]}"; do  # only forward: a request never puts an older release back (by hand it can)
        if [[ "$t" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] && newer "$current" "$t"; then later+=("$t"); fi
    done
    if [ "${#later[@]}" = 0 ]; then
        echo "Je hebt de nieuwste versie al ($current)."
        write_status state=done "started=$started" "finished=$(date -Iseconds)" "tag=$current"
        return 0
    fi
    if ! tag="$(newest "${later[@]}")"; then
        echo "Geen nieuwere release met de browserversie gevonden; $current draait gewoon verder."
        write_status state=failed "started=$started" "finished=$(date -Iseconds)"
        return 1
    fi
    echo "Nieuwste release: $tag (nu $current)."
    write_status state=busy "started=$started" "tag=$tag"
    as_owner "$1" "$tag" || state=failed
    write_status "state=$state" "started=$started" "finished=$(date -Iseconds)" "tag=$tag"
    [ "$state" = done ]
}

if_asked() {  # $1: this script; Beheer → Versie's request, if there is one
    local asked=server/update/request answer=server/update/status started rc
    [ -d "$asked" ] && [ ! -L "$asked" ] || return 0  # (deploy/install-updater.sh not run: nothing can ask)
    [ -n "$(find "$asked" -mindepth 1 -maxdepth 1 -printf x -quit)" ] || return 0  # nothing asked
    umask 022  # (the app reads the status)
    started="$(date -Iseconds)"
    if [ ! -d "$answer" ] || [ -L "$answer" ]; then
        find "$asked" -mindepth 1 -delete || true
        echo "Geen map server/update/status: voer sudo server/deploy/install-updater.sh uit." >&2
        return 1
    fi
    write_status state=busy "started=$started"  # first: the app sees busy before the request is gone
    find "$asked" -mindepth 1 -delete || echo "(server/update/request is niet helemaal leeg)" >&2
    : >"$answer/update.log"
    set +e  # (asked writes the status itself, also when it fails)
    asked "$1" "$started" 2>&1 | tee -a -- "$answer/update.log"
    rc="${PIPESTATUS[0]}"
    set -e
    return "$rc"
}

main() {
    local self
    self="$(readlink -f "$0")"
    cd "$(dirname "$self")/../.."
    top="$PWD"  # (as_owner: whose checkout)
    case "${1:-}" in
        --if-asked) if_asked "$self" ;;
        -*) echo "Gebruik: server/deploy/update.sh [vX.Y.Z | --if-asked]" >&2; exit 2 ;;
        *) update "$@" ;;
    esac
}
if [ "${BASH_SOURCE[0]}" = "$0" ]; then  # not when a test sources it for DB_COPY
    main "$@"
    exit
fi
