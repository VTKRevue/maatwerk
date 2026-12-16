"""deploy/update.sh: by hand and as Beheer → Versie asks (--if-asked), with fakes for git, docker and curl; the
database copies it makes in a container (DB_COPY: the backup, putting it back, the pruning of the update copies);
deploy/install-updater.sh; and compose.yml's two folders for Beheer → Versie."""

import fcntl
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import time
from datetime import datetime, timedelta
from pathlib import Path

import pytest

from core import updates

SCRIPT = Path(__file__).resolve().parents[1] / "deploy" / "update.sh"
INSTALLER = SCRIPT.parent / "install-updater.sh"
COMPOSE = SCRIPT.parents[1] / "compose.yml"
README = SCRIPT.parents[1] / "README.md"
OLD, NEW = "1" * 40, "3" * 40
AS_ROOT = os.geteuid() == 0

# The checkout is in $FAKE_STATE/tag. Each tag has its commit: v0.7.1 OLD, v0.7.3 NEW, the others one of their own.
FAKE_GIT = """#!/bin/bash
echo "git $*" >>"$FAKE_LOG"
sha() { case "$1" in v0.7.1) echo OLD_SHA ;; v0.7.3) echo NEW_SHA ;; *) printf %s "$1" | sha1sum | cut -c1-40 ;; esac; }
tag_of() {
  local t
  for t in $FAKE_TAGS v0.7.1 $(cat "$FAKE_STATE/tag"); do [ "$(sha "$t")" != "$1" ] || { echo "$t"; return 0; }; done
  return 1
}
case "$*" in
  "fetch --tags --quiet") exit "${FAKE_FETCH_EXIT:-0}" ;;
  "tag -l v* --sort=-v:refname") printf '%s\\n' $FAKE_TAGS ;;
  "describe --tags --exact-match" | "describe --tags --abbrev=0") cat "$FAKE_STATE/tag" ;;  # (HEAD's: before 0.7.3)
  "describe --tags --exact-match "*) tag_of "$4" || exit 128 ;;
  "rev-parse --quiet --verify "*) c="${4%"^{commit}"}"; tag_of "$c" >/dev/null && echo "$c" ;;
  "rev-parse HEAD") sha "$(cat "$FAKE_STATE/tag")" ;;
  "-c advice.detachedHead=false checkout --quiet "*) echo "${@: -1}" >"$FAKE_STATE/tag" ;;
  *) echo "fake git: $*" >&2; exit 1 ;;
esac
""".replace("OLD_SHA", OLD).replace("NEW_SHA", NEW)

# Docker, in server/. What runs is in $FAKE_STATE/running; the commit of web's image (its GIT_COMMIT) in
# $FAKE_STATE/image (none: an image that does not say). "In a container" (python as the app, the database copies
# with the script's own DB_COPY) /data is server/data, and only there is server/data open: for the script itself
# (the host) it is closed, as a folder of uid 10001 is for the checkout's owner.
FAKE_DOCKER = """#!/bin/bash
a="$*"
echo "docker ${a//$'\\n'/ } GIT_COMMIT=${GIT_COMMIT:-}" >>"$FAKE_LOG"
in_container() {  # python ARGS... with /data = server/data
  [ -z "${FAKE_COPY_EXIT:-}" ] || exit "$FAKE_COPY_EXIT"
  local args=() x
  for x in "$@"; do [ "$x" = /data ] && args+=("$PWD/data") || args+=("$x"); done
  chmod 700 data
  "$FAKE_PYTHON" "${args[@]}"
  local rc=$?
  chmod "$FAKE_DATA_MODE" data
  exit $rc
}
case "$a" in
  "compose ps --status running --services") cat "$FAKE_STATE/running" ;;
  "compose exec -T web python -c "*library_package*)  # how many packages the worker has: the next line of busy
    grep -qx web "$FAKE_STATE/running" || exit 1
    n="$(head -n 1 "$FAKE_STATE/busy")"; sed -i 1d "$FAKE_STATE/busy"; echo "${n:-0}"
    chmod 700 data  # the worker and the users go on meanwhile
    [ ! -f data/maatwerk.sqlite3 ] || "$FAKE_PYTHON" -c "import sqlite3; \\
c = sqlite3.connect('data/maatwerk.sqlite3'); c.execute(\\"insert into t values ('tijdens het wachten')\\"); c.commit()"
    chmod "$FAKE_DATA_MODE" data ;;
  "compose exec -T web printenv GIT_COMMIT") grep -qx web "$FAKE_STATE/running" || exit 1
    cat "$FAKE_STATE/image" 2>/dev/null; exit 0 ;;
  "compose exec -T web python "*) grep -qx web "$FAKE_STATE/running" || exit 1; shift 5; in_container "$@" ;;
  "compose run --rm --no-deps -T --entrypoint python web "*) [ -z "${FAKE_RUN_EXIT:-}" ] || exit "$FAKE_RUN_EXIT"
    shift 8; in_container "$@" ;;
  "compose build") [ "$GIT_COMMIT" != OLD_SHA ] || exit "${FAKE_OLD_BUILD_EXIT:-0}"; exit "${FAKE_BUILD_EXIT:-0}" ;;
  "compose up "*) printf 'web\\nworker\\n' >"$FAKE_STATE/running"  # (also when it does not get healthy)
    echo "$GIT_COMMIT" >"$FAKE_STATE/image"
    [ "$GIT_COMMIT" = OLD_SHA ] && exit "${FAKE_OLD_UP_EXIT:-0}"
    if [ -n "${FAKE_NEW_WRITES:-}" ]; then  # the new version writes, then fails
      chmod 700 data
      "$FAKE_PYTHON" -c "import sqlite3; c = sqlite3.connect('data/maatwerk.sqlite3'); \\
c.execute(\\"insert into t values ('van de nieuwe')\\"); c.commit()"
      echo wal >data/maatwerk.sqlite3-wal; echo shm >data/maatwerk.sqlite3-shm
      chmod "$FAKE_DATA_MODE" data
    fi
    exit "${FAKE_UP_EXIT:-0}" ;;
  "compose stop") [ -n "${FAKE_STOP_FAILS:-}" ] || : >"$FAKE_STATE/running" ;;
esac
""".replace("OLD_SHA", OLD)

FAKE_CURL = """#!/bin/bash
echo "curl $*" >>"$FAKE_LOG"
for t in $FAKE_PUBLISHED; do
  case "$*" in *"/releases/download/$t/maatwerk-web-${t#v}.tar.gz"*) exit 0 ;; esac
done
exit 22
"""

# Root, simulated (the tests run as a normal user): `id -u` says 0, so update.sh takes its root paths; runuser
# (as_owner) only notes what it was asked and runs it. setpriv must never be asked.
FAKE_ID = """#!/bin/bash
[ "$*" = -u ] && { echo 0; exit 0; }
exit 1
"""

FAKE_RUNUSER = """#!/bin/bash
echo "runuser $*" >>"$FAKE_LOG"
while [ "$1" != -- ]; do shift; done
shift
exec "$@"
"""

FAKE_SETPRIV = """#!/bin/bash
echo "setpriv $*" >>"$FAKE_LOG"
exit 1
"""

# What the script does to files itself (the host), noted: it must never be in data/.
NOTED = ("cp", "mv", "rm", "ln", "mkdir", "touch", "find", "tee", "chown")


def noting(name: str) -> str:
    return f'#!/bin/bash\necho "host {name} $*" >>"$FAKE_LOG"\nexec {shutil.which(name)} "$@"\n'


def database(path: Path, *rows: str):
    c = sqlite3.connect(path)
    c.execute("create table if not exists t (x text)")
    c.executemany("insert into t values (?)", [(r,) for r in rows])
    c.commit()
    c.close()


def rows(path: Path) -> list[str]:
    c = sqlite3.connect(path)
    try:
        return [r for (r,) in c.execute("select x from t")]
    finally:
        c.close()


@pytest.fixture
def server(tmp_path):
    """A checkout running v0.7.1 (server/data with a database, server/update as the installer makes it), and fakes
    that note what they got in log."""
    if not shutil.which("flock"):
        pytest.skip("needs flock (util-linux)")
    root, bin_, state = tmp_path / "maatwerk", tmp_path / "bin", tmp_path / "state"
    (root / "server" / "deploy").mkdir(parents=True)
    shutil.copy(SCRIPT, root / "server" / "deploy" / "update.sh")
    data = root / "server" / "data"
    data.mkdir()
    database(data / "maatwerk.sqlite3", "voor de update")
    for name in ("request", "status"):
        (root / "server" / "update" / name).mkdir(parents=True)
    bin_.mkdir()
    state.mkdir()
    (state / "tag").write_text("v0.7.1\n")
    (state / "busy").write_text("")
    (state / "running").write_text("web\nworker\n")
    root_bin, root_only = tmp_path / "root-bin", tmp_path / "root-only"
    root_bin.mkdir()
    root_only.mkdir(mode=0o700)
    fakes = [(bin_, "git", FAKE_GIT), (bin_, "docker", FAKE_DOCKER), (bin_, "curl", FAKE_CURL),
             (root_bin, "id", FAKE_ID), (root_bin, "runuser", FAKE_RUNUSER), (root_bin, "setpriv", FAKE_SETPRIV)]
    fakes += [(bin_, name, noting(name)) for name in NOTED]
    for folder, name, text in fakes:
        (folder / name).write_text(text)
        (folder / name).chmod(0o755)
    closed = "700" if AS_ROOT else "000"  # (root would pass a closed folder anyway)
    env = {**os.environ, "PATH": f"{bin_}:{os.environ['PATH']}", "FAKE_LOG": str(tmp_path / "log"),
           "FAKE_STATE": str(state), "FAKE_TAGS": "v0.7.3 v0.7.2 v0.7.1", "FAKE_PUBLISHED": "v0.7.1 v0.7.2 v0.7.3",
           "WORKER_WAIT_STEP": "0", "FAKE_PYTHON": sys.executable, "FAKE_DATA_MODE": closed}

    class Server:
        asked = root / "server" / "update" / "request"
        folder = root / "server" / "update" / "status"
        db = data / "maatwerk.sqlite3"
        root_dir = root
        busy = state / "busy"
        checkout = state / "tag"
        image = state / "image"
        only_root = root_only

        def __init__(self):
            self.data = data

        def run(self, *args, as_root=False, umask=None, **extra):
            path = {"PATH": f"{root_bin}:{env['PATH']}"} if as_root else {}
            command = [str(root / "server" / "deploy" / "update.sh"), *args]
            if umask:
                command = ["bash", "-c", f'umask {umask}; exec "$0" "$@"', *command]
            data.chmod(int(closed, 8))
            try:
                return subprocess.run(command,
                                      env={**env, **path, **extra}, check=False, capture_output=True, text=True,
                                      timeout=60)
            finally:
                data.chmod(0o700)

        def popen(self, *args):
            return subprocess.Popen([str(root / "server" / "deploy" / "update.sh"), *args], env=env, text=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

        def log(self) -> list[str]:
            path = tmp_path / "log"
            return path.read_text().splitlines() if path.exists() else []

        def docker(self) -> list[str]:
            return [line for line in self.log() if line.startswith("docker ")]

        def host(self) -> list[str]:
            return [line for line in self.log() if line.startswith("host ")]

        def running(self) -> str:
            return (state / "tag").read_text().strip()

        def fields(self) -> dict:
            return dict(line.partition("=")[::2] for line in (self.folder / "status").read_text().splitlines())

        def update_log(self) -> str:
            return (self.folder / "update.log").read_text()

        def backups(self) -> list[Path]:
            folder = data / "backup"
            return sorted(folder.iterdir()) if folder.exists() else []

    s = Server()
    yield s
    data.chmod(0o700)
    root_only.chmod(0o700)  # (a failed test may leave them closed)
    # The host never touches a file in data/ itself, in any test.
    assert not [line for line in s.host() if "/data" in line or " data" in line], s.host()


def up(commit):
    return f"docker compose up -d --build --wait --wait-timeout 300 GIT_COMMIT={commit}"


ASK = "docker compose exec -T web printenv GIT_COMMIT GIT_COMMIT="  # which release runs (no change)


# --- --if-asked: the request ----------------------------------------------------------------------------------------

def test_if_asked_does_nothing_unasked(server):
    assert server.run("--if-asked").returncode == 0
    assert [line for line in server.log() if not line.startswith("host find ")] == []
    assert not (server.folder / "status").exists()


def test_if_asked_does_nothing_without_the_folders(server):
    shutil.rmtree(server.root_dir / "server" / "update")
    assert server.run("--if-asked").returncode == 0 and server.log() == []


def test_if_asked_installs_the_newest_release(server, db, settings):
    (server.asked / updates.REQUEST).write_text("")  # what the app makes
    r = server.run("--if-asked")
    assert r.returncode == 0, r.stdout + r.stderr
    assert server.running() == "v0.7.3" and os.listdir(server.asked) == []
    assert server.fields()["state"] == "done" and server.fields()["tag"] == "v0.7.3"
    log = server.update_log()
    assert "Nieuwste release: v0.7.3 (nu v0.7.1)." in log
    assert "Database bewaard: server/data/backup/maatwerk-" in log and "Maatwerk v0.7.3 draait." in log
    docker = server.docker()
    assert docker.index(f"docker compose build GIT_COMMIT={NEW}") < docker.index(up(NEW))

    # What the app makes of it, reading status/ where compose.yml mounts it.
    settings.UPDATE_DIR = server.folder.parent
    s = updates.status(fetch=False)
    assert s.asked_at is None and s.run.state == "done" and s.run.tag == "v0.7.3" and "draait" in s.run.log


def test_if_asked_takes_the_newest_published_release_and_says_which(server):
    """The request says nothing: what is newest when the server acts counts (also one newer than the page showed)."""
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked", FAKE_TAGS="v0.8.0 v0.7.4 v0.7.3 v0.7.1", FAKE_PUBLISHED="v0.7.1 v0.7.3 v0.7.4")
    assert r.returncode == 0, r.stdout + r.stderr
    log = server.update_log()
    assert "(v0.8.0: nog geen release met de browserversie; overgeslagen)" in log
    assert "Nieuwste release: v0.7.4 (nu v0.7.1)." in log and server.running() == "v0.7.4"
    assert server.fields()["tag"] == "v0.7.4"


@pytest.mark.parametrize("kind", ["file with text", "link to a root-only file", "link to a fifo", "directory", "fifo",
                                  "several"])
def test_if_asked_never_reads_the_request(server, tmp_path, kind):
    """Whatever the app put in request/ only means "update": not read, not followed; the folder ends up empty."""
    secret, fifo = server.only_root / "secret.env", server.only_root / "fifo"
    secret.write_text("SECRET_KEY=s3cr3t\n")
    os.mkfifo(fifo)  # opened for reading, it would never end
    request = server.asked / "x"
    if kind == "file with text":
        request.write_text("v0.6.0\n")
    elif kind == "link to a root-only file":
        request.symlink_to(secret)
    elif kind == "link to a fifo":
        request.symlink_to(fifo)
    elif kind == "directory":
        request.mkdir()
        (request / "binnen").symlink_to(secret)
        (request / "y").write_text("v0.6.0\n")
    elif kind == "fifo":
        os.mkfifo(request)
    else:
        for i in range(3):
            (server.asked / f"r{i}").write_text("")
        (server.asked / "link").symlink_to(server.only_root)
    r = server.run("--if-asked", as_root=True)  # (only_root stays open: a read of the fifo would hang)
    assert r.returncode == 0, r.stdout + r.stderr
    assert os.listdir(server.asked) == [] and server.running() == "v0.7.3" and server.fields()["state"] == "done"
    assert secret.read_text() == "SECRET_KEY=s3cr3t\n" and sorted(os.listdir(server.only_root)) == ["fifo",
                                                                                                    "secret.env"]
    assert "s3cr3t" not in server.update_log() + r.stdout + r.stderr and "v0.6.0" not in server.update_log()
    # What touched request/: two finds (empty?, then -delete), nothing else (no cat, stat, head, chown, ...).
    assert [line.split(" ", 2)[1] for line in server.host() if "update/request" in line] == ["find", "find"]
    assert [line for line in server.host() if "update/request" in line][1].endswith(" -mindepth 1 -delete")


def test_as_root_no_setpriv_and_runuser_for_git_docker_and_the_update(server):
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked", as_root=True)
    assert r.returncode == 0, r.stdout + r.stderr
    assert not [line for line in server.log() if line.startswith("setpriv")]
    runuser = [line.split(" -- ", 1)[1] for line in server.log() if line.startswith("runuser ")]
    assert [c.split(" ", 2)[2] for c in runuser] == [
        "timeout 300 git fetch --tags --quiet", "timeout 60 docker compose exec -T web printenv GIT_COMMIT",
        "git rev-parse HEAD", f"git describe --tags --exact-match {OLD}", "git tag -l v* --sort=-v:refname",
        f"{server.root_dir}/server/deploy/update.sh v0.7.3"]
    assert all(c.startswith("env HOME=") for c in runuser)
    script = SCRIPT.read_text()
    assert "setpriv" not in script and script.count("runuser") == 1 and "data/update" not in script


def test_the_app_sees_busy_before_the_request_is_gone(server):
    """The status says busy first, then the request goes: the page never shows a button in between."""
    (server.asked / updates.REQUEST).write_text("")
    server.run("--if-asked")
    host = server.host()
    first_status = next(i for i, line in enumerate(host) if line.startswith("host mv ") and "update/status" in line)
    delete = next(i for i, line in enumerate(host) if line.endswith("-mindepth 1 -delete"))
    assert first_status < delete


def test_the_status_is_written_whole_and_readable(server):
    (server.asked / updates.REQUEST).write_text("")
    server.run("--if-asked", umask="077")
    assert sorted(os.listdir(server.folder)) == ["status", "update.log"]  # no status.tmp left
    for name in ("status", "update.log"):
        assert (server.folder / name).stat().st_mode & 0o044 == 0o044  # the app (another uid) reads them


# --- --if-asked: only forward ---------------------------------------------------------------------------------------

@pytest.mark.parametrize("running, tags", [("v0.7.3", "v0.7.3 v0.7.2 v0.7.1"), ("v0.7.10", "v0.7.9 v0.7.2"),
                                           ("v0.7.3", "v0.7.4-rc1 v0.7.3 latest")])
def test_nothing_newer_means_you_have_the_newest(server, running, tags):
    (server.root_dir.parent / "state" / "tag").write_text(running + "\n")
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked", FAKE_TAGS=tags, FAKE_PUBLISHED=tags)
    assert r.returncode == 0, r.stdout + r.stderr
    assert f"Je hebt de nieuwste versie al ({running})." in server.update_log()
    assert server.fields()["state"] == "done" and server.fields()["tag"] == running
    assert server.docker() == [ASK] and not [line for line in server.log() if line.startswith("curl ")]
    assert server.running() == running and os.listdir(server.asked) == []


def test_if_asked_compares_versions_as_numbers(server):
    (server.root_dir.parent / "state" / "tag").write_text("v0.7.9\n")
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked", FAKE_TAGS="v0.7.10 v0.7.9", FAKE_PUBLISHED="v0.7.10")
    assert r.returncode == 0, r.stdout + r.stderr
    assert server.running() == "v0.7.10"


def test_if_asked_refuses_when_it_cannot_tell_what_runs(server):
    (server.root_dir.parent / "state" / "tag").write_text("\n")
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked")
    assert r.returncode != 0 and "Geweigerd: niet duidelijk welke versie draait" in server.update_log()
    assert server.fields()["state"] == "failed" and server.docker() == [ASK]


@pytest.mark.parametrize("by_hand", [True, False])
def test_what_runs_is_what_web_says_not_the_checkout(server, by_hand):
    """An update that stopped half-way (a lost terminal during the build, or 0.7.2's prune failing after "Database
    bewaard") leaves v0.7.3 checked out while v0.7.1 still runs."""
    server.checkout.write_text("v0.7.3\n")
    server.image.write_text(OLD + "\n")
    if by_hand:  # v0.7.3 does not start: back to v0.7.1, not to the checkout
        r = server.run("v0.7.3", FAKE_UP_EXIT="1")
        assert r.returncode == 1 and "start niet gezond: terug naar v0.7.1." in r.stderr
        assert "Maatwerk draait terug op v0.7.1." in r.stderr
        assert server.running() == "v0.7.1" and server.docker()[-1] == up(OLD)
    else:  # Beheer → Versie: v0.7.3 is newer than what runs
        (server.asked / updates.REQUEST).write_text("")
        r = server.run("--if-asked")
        assert r.returncode == 0, r.stdout + r.stderr
        assert "Nieuwste release: v0.7.3 (nu v0.7.1)." in server.update_log()
        assert server.running() == "v0.7.3" and up(NEW) in server.docker()


@pytest.mark.parametrize("says", ["", "v0.6.0", "-q", OLD[:39], "f" * 40])
def test_what_web_does_not_say_clearly_is_heads(server, says):
    """Nothing, no commit, or one this checkout does not have: HEAD's (here v0.7.2), as when web does not run."""
    server.checkout.write_text("v0.7.2\n")
    server.image.write_text(says + "\n")
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "Nieuwste release: v0.7.3 (nu v0.7.2)." in server.update_log()


def test_newer_tags_without_a_release_fail(server):
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked", FAKE_PUBLISHED="v0.7.1")
    assert r.returncode != 0
    assert "Geen nieuwere release met de browserversie gevonden; v0.7.1 draait gewoon verder." in server.update_log()
    assert server.fields()["state"] == "failed" and "tag" not in server.fields() and server.docker() == [ASK]


def test_a_fetch_that_fails_says_so(server):
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked", FAKE_FETCH_EXIT="1")
    assert r.returncode != 0 and "Mislukt: git fetch." in server.update_log()
    assert server.fields()["state"] == "failed" and os.listdir(server.asked) == []


def test_without_a_status_folder_the_request_still_goes(server):
    shutil.rmtree(server.folder)
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked")
    assert r.returncode != 0 and "install-updater.sh" in r.stderr
    assert os.listdir(server.asked) == [] and server.docker() == []


# --- The update ------------------------------------------------------------------------------------------------------

def test_a_release_that_does_not_start_goes_back_with_the_database(server, db, settings):
    """The copy is put back in a container of its own (nothing runs then), never with cp on the host."""
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked", FAKE_UP_EXIT="1")
    assert r.returncode != 0
    assert server.running() == "v0.7.1" and server.fields()["state"] == "failed"
    log = server.update_log()
    assert "start niet gezond: terug naar v0.7.1" in log and "Database teruggezet van server/data/backup/" in log
    docker = server.docker()
    [restore] = [i for i, line in enumerate(docker) if " restore /data " in line]
    assert docker[restore].startswith("docker compose run --rm --no-deps -T --entrypoint python web -c ")
    stop = docker.index(f"docker compose stop GIT_COMMIT={NEW}")
    build = docker.index(f"docker compose build GIT_COMMIT={OLD}")  # (its image may be gone)
    assert docker.index(up(NEW)) < stop < restore < build < docker.index(up(OLD))
    settings.UPDATE_DIR = server.folder.parent
    assert updates.status(fetch=False).run.state == "failed"


def test_putting_the_database_back(server):
    """What the new version wrote is gone, and so are its -wal and -shm (they would not fit the copy)."""
    r = server.run("v0.7.3", FAKE_UP_EXIT="1", FAKE_NEW_WRITES="1")
    assert r.returncode == 1
    # (first: SQLite itself removes a -wal it does not use when it opens the database)
    assert sorted(os.listdir(server.data)) == ["backup", "maatwerk.sqlite3"]
    [backup] = server.backups()
    assert rows(server.db) == rows(backup) == ["voor de update", "tijdens het wachten"]  # not "van de nieuwe"
    assert "Maatwerk draait terug op v0.7.1." in r.stderr


def test_a_database_that_cannot_be_put_back_leaves_it_stopped(server):
    r = server.run("v0.7.3", FAKE_UP_EXIT="1", FAKE_RUN_EXIT="1")
    assert r.returncode == 1 and "De database kon niet teruggezet worden: Maatwerk staat stil." in r.stderr
    assert server.running() == "v0.7.1" and up(OLD) not in server.docker()


@pytest.mark.parametrize("fails", ["FAKE_OLD_BUILD_EXIT", "FAKE_OLD_UP_EXIT"])
def test_a_previous_release_that_does_not_start_either_says_so(server, fails):
    (server.asked / updates.REQUEST).write_text("")
    r = server.run("--if-asked", FAKE_UP_EXIT="1", **{fails: "1"})
    assert r.returncode != 0 and server.fields()["state"] == "failed"
    log = server.update_log()
    assert "Database teruggezet van server/data/backup/" in log
    assert "Ook v0.7.1 start niet: Maatwerk staat stil." in log and "docker compose up -d" in log
    assert "Maatwerk draait terug" not in log and server.running() == "v0.7.1"
    assert (up(OLD) in server.docker()) == (fails == "FAKE_OLD_UP_EXIT")


def test_the_database_is_never_put_back_beside_a_running_web(server):
    """The new version does not stop: then nothing is put back (and never with exec, in that running web)."""
    r = server.run("v0.7.3", FAKE_UP_EXIT="1", FAKE_STOP_FAILS="1")
    assert r.returncode == 1 and "Maatwerk v0.7.3 stopt niet: de database is niet teruggezet." in r.stderr
    assert not [line for line in server.docker() if " restore " in line] and up(OLD) not in server.docker()
    assert server.running() == "v0.7.1"


def test_the_backup_is_taken_in_the_running_app_right_before_the_new_version_starts(server):
    server.busy.write_text("1\n0\n")
    r = server.run("v0.7.3")
    assert r.returncode == 0, r.stdout + r.stderr
    [backup] = server.backups()
    assert re.fullmatch(r"maatwerk-[0-9]{8}-[0-9]{6}-voor-v0\.7\.3\.sqlite3", backup.name)
    # What the app wrote while the worker finished is in it.
    assert rows(backup) == ["voor de update", "tijdens het wachten", "tijdens het wachten"]
    docker = server.docker()
    [copy] = [i for i, line in enumerate(docker) if " backup /data " in line]
    assert docker[copy].startswith("docker compose exec -T web python -c ")  # web runs: in it
    assert docker.index(f"docker compose build GIT_COMMIT={NEW}") < max(
        i for i, line in enumerate(docker) if "library_package" in line) < copy < docker.index(up(NEW))


def test_the_backup_without_a_running_app(server):
    (server.root_dir.parent / "state" / "running").write_text("")
    r = server.run("v0.7.3")
    assert r.returncode == 0, r.stdout + r.stderr
    [copy] = [line for line in server.docker() if " backup /data " in line]
    assert copy.startswith("docker compose run --rm --no-deps -T --entrypoint python web -c ")
    [backup] = server.backups()
    assert rows(backup) == ["voor de update"]


def test_no_database_no_copy(server):
    server.db.unlink()
    r = server.run("v0.7.3")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "Database bewaard" not in r.stdout and server.backups() == []


def test_a_backup_that_fails_changes_nothing(server):
    r = server.run("v0.7.3", FAKE_COPY_EXIT="1")
    assert r.returncode == 1 and "De database kon niet bewaard worden: niet bijgewerkt, v0.7.1 draait" in r.stderr
    assert server.running() == "v0.7.1" and up(NEW) not in server.docker()


def test_the_update_waits_for_the_worker(server):
    server.busy.write_text("2\n1\n0\n")  # two packages, then one, then none
    (server.asked / updates.REQUEST).write_text("")
    assert server.run("--if-asked").returncode == 0
    docker = server.docker()
    counts = [i for i, line in enumerate(docker) if "library_package" in line]
    assert len(counts) == 3 and docker.index(f"docker compose build GIT_COMMIT={NEW}") < counts[0] < counts[-1] < \
        docker.index(up(NEW))
    assert "Wacht tot de worker klaar is: 2 pakket(ten)" in server.update_log()


def test_the_wait_for_the_worker_has_a_limit(server):
    server.busy.write_text("1\n" * 100)
    r = server.run("v0.7.3", WORKER_WAIT_MAX="0")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "toch verder" in r.stdout and server.running() == "v0.7.3"


def test_by_hand_as_before(server):
    r = server.run()
    assert r.returncode == 0, r.stdout + r.stderr
    assert server.running() == "v0.7.3" and "Maatwerk v0.7.3 draait." in r.stdout
    assert os.listdir(server.folder) == []  # by hand: no state for Beheer
    r = server.run("v0.7.2", FAKE_PUBLISHED="v0.7.3")  # a release by hand: as asked, not checked; back too
    assert r.returncode == 0 and server.running() == "v0.7.2"
    assert server.run("--iets").returncode == 2


def test_one_update_at_a_time(server):
    fd = os.open(server.root_dir, os.O_RDONLY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)  # another update is busy
        proc = server.popen("v0.7.3")
        time.sleep(1.5)
        assert proc.poll() is None and server.docker() == []
    finally:
        os.close(fd)
    out, _ = proc.communicate(timeout=60)
    assert proc.returncode == 0 and "Er loopt al een update" in out and server.running() == "v0.7.3"


def test_a_build_that_fails_changes_nothing(server):
    r = server.run("v0.7.3", FAKE_BUILD_EXIT="1")
    assert r.returncode == 1 and "Maatwerk v0.7.3 bouwt niet; v0.7.1 draait gewoon verder." in r.stderr
    assert server.running() == "v0.7.1"
    assert server.docker() == [ASK, f"docker compose build GIT_COMMIT={NEW}"]  # no backup, stop, nothing started
    assert rows(server.db) == ["voor de update"] and server.backups() == []


def test_the_host_never_copies_a_database_file():
    """The copies are DB_COPY's, in a container; the script itself names no file in data/."""
    shell = re.sub(r"(?s)\nDB_COPY='.*?\n'\n", "\n", SCRIPT.read_text())
    shell = re.sub(r'\nCOUNT_BUSY=".*\\\n.*"\n', "\n", shell)  # (in the container too)
    code = [line for line in shell.splitlines() if not line.lstrip().startswith(("#", "echo "))]
    assert not [line for line in code
                if re.search(r"\bdata/|\$db\b|\bcp\b", line) and "server/data/backup/" not in line]
    assert "DB_COPY" in shell and len(re.findall(r'-c "\$DB_COPY" (backup|restore) /data ', shell)) == 2


def test_stopped_counts_on_the_limits_of_each_step():
    """Beheer → Versie calls a busy update stopped after updates.STOPPED; the service itself has no limit, so that
    must be longer than the longest update: each step's limit, twice (an update by hand may run first)."""
    script = SCRIPT.read_text()
    timeouts = sorted(int(s) for s in re.findall(r"\btimeout (\d+) ", script))
    # which release runs (by --if-asked and by the update: one line), the fetch (by both), the copy (exec or run: one
    # of both), the build (the new release, and the previous one on the way back)
    assert timeouts == [60, 300, 300, 600, 600, 1800, 1800]
    published = [int(s) for s in re.findall(r"--max-time (\d+)", script)]
    assert published == [60]
    worker = int(re.search(r"WORKER_WAIT_MAX:=(\d+)", script)[1])
    started = 2 * [int(re.search(r"--wait-timeout (\d+)", script)[1])]  # the new version, and back
    copies = [600, 600]  # the backup and putting it back (app_python's two lines are one or the other)
    longest = 2 * 60 + 300 + published[0] + 300 + 2 * 1800 + worker + sum(copies) + sum(started)
    assert updates.STOPPED.total_seconds() >= 2 * longest
    assert "TimeoutStartSec=infinity" in INSTALLER.read_text()


def test_the_script_parses():
    subprocess.run(["bash", "-n", str(SCRIPT)], check=True)
    subprocess.run(["bash", "-n", str(INSTALLER)], check=True)


# --- DB_COPY: the copies in the container --------------------------------------------------------------------------

def db_copy(*args) -> subprocess.CompletedProcess:
    code = subprocess.run(["bash", "-c", 'source "$1"; printf %s "$DB_COPY"', "_", str(SCRIPT)], check=True,
                          capture_output=True, text=True).stdout
    return subprocess.run([sys.executable, "-c", code, *args], capture_output=True, text=True, check=False,
                          timeout=60)  # (a copy onto the database itself would wait for its own lock forever)


def db_copy_failing_removes(*args) -> subprocess.CompletedProcess:
    """DB_COPY where every os.remove fails (a copy the app may not remove)."""
    code = subprocess.run(["bash", "-c", 'source "$1"; printf %s "$DB_COPY"', "_", str(SCRIPT)], check=True,
                          capture_output=True, text=True).stdout
    failing = ("import os\ndef remove(path):\n    raise PermissionError(13, 'Permission denied', path)\n"
               "os.remove = remove\n")
    return subprocess.run([sys.executable, "-c", failing + code, *args], capture_output=True, text=True,
                          check=False, timeout=60)


def copy(folder: Path, days_ago: float, tag="v0.5.0") -> str:
    name = f"maatwerk-{datetime.now() - timedelta(days=days_ago):%Y%m%d-%H%M%S}-voor-{tag}.sqlite3"
    (folder / name).write_bytes(b"x")
    return name


@pytest.fixture
def data(tmp_path):
    data = tmp_path / "data"
    (data / "backup").mkdir(parents=True)
    database(data / "maatwerk.sqlite3", "nu")
    return data


def now(tag="v0.7.3") -> str:
    return f"maatwerk-{datetime.now():%Y%m%d-%H%M%S}-voor-{tag}.sqlite3"


def test_update_copies_go_after_30_days_but_the_newest_two_stay(data):
    backup = data / "backup"
    old = [copy(backup, d) for d in (40, 50, 60)]
    others = ["nacht-20200101.sqlite3", "maatwerk-kapot.sqlite3", "notities.txt"]
    for name in others:
        (backup / name).write_bytes(b"x")
    first = now()
    assert db_copy("backup", str(data), first).stdout == "bewaard\n"
    assert sorted(p.name for p in backup.iterdir()) == sorted([first, old[0]] + others)
    assert rows(backup / first) == ["nu"]
    young = [copy(backup, d, "v0.6.0") for d in (1, 29)]
    second = now("v0.7.4")
    assert db_copy("backup", str(data), second).returncode == 0
    assert sorted(p.name for p in backup.iterdir()) == sorted([second, first] + young + others)


def test_at_most_ten_copies(data):
    names = [copy(data / "backup", d / 10) for d in range(1, 13)]
    newest = now()
    assert db_copy("backup", str(data), newest).returncode == 0
    assert sorted(p.name for p in (data / "backup").iterdir()) == sorted([newest] + names[:9])


def test_a_prune_that_fails_is_only_a_warning(data):
    """The copy is there: "bewaard" (update.sh goes on), and a warning."""
    names = [copy(data / "backup", d) for d in range(1, 13)]
    newest = now()
    r = db_copy_failing_removes("backup", str(data), newest)
    assert r.returncode == 0 and r.stdout == "bewaard\n", r.stderr
    assert "oude kopieën in backup/ niet opgekuist" in r.stderr and "Permission denied" in r.stderr
    assert sorted(p.name for p in (data / "backup").iterdir()) == sorted([newest] + names)
    assert rows(data / "backup" / newest) == ["nu"]


def test_pruning_leaves_links_alone(data, tmp_path):
    (tmp_path / "elders.sqlite3").write_bytes(b"x")
    link = data / "backup" / "maatwerk-20200101-000000-voor-v0.1.0.sqlite3"
    link.symlink_to(tmp_path / "elders.sqlite3")
    for d in (40, 50):
        copy(data / "backup", d)
    assert db_copy("backup", str(data), now()).returncode == 0
    assert link.is_symlink() and (tmp_path / "elders.sqlite3").read_bytes() == b"x"


def test_no_database_no_copy_in_db_copy(data):
    (data / "maatwerk.sqlite3").unlink()
    r = db_copy("backup", str(data), now())
    assert r.returncode == 0 and r.stdout == "geen databank\n" and os.listdir(data / "backup") == []


def test_putting_a_copy_back_in_db_copy(data):
    name = now()
    assert db_copy("backup", str(data), name).returncode == 0
    database(data / "maatwerk.sqlite3", "later")
    (data / "maatwerk.sqlite3-wal").write_bytes(b"wal")
    (data / "maatwerk.sqlite3-shm").write_bytes(b"shm")
    r = db_copy("restore", str(data), name)
    assert r.returncode == 0, r.stderr
    assert sorted(os.listdir(data)) == ["backup", "maatwerk.sqlite3"]  # (before SQLite opens it: see above)
    assert rows(data / "maatwerk.sqlite3") == ["nu"]


def test_a_copy_that_is_not_there_leaves_the_database_as_it_was(data):
    """Copied first, then -wal and -shm removed: a missing copy changes nothing (no database without its -wal)."""
    (data / "maatwerk.sqlite3-wal").write_bytes(b"wal")
    (data / "maatwerk.sqlite3-shm").write_bytes(b"shm")
    r = db_copy("restore", str(data), now())
    assert r.returncode != 0 and "No such file" in r.stderr
    assert sorted(os.listdir(data)) == ["backup", "maatwerk.sqlite3", "maatwerk.sqlite3-shm", "maatwerk.sqlite3-wal"]
    assert (data / "maatwerk.sqlite3-wal").read_bytes() == b"wal" and rows(data / "maatwerk.sqlite3") == ["nu"]


@pytest.mark.parametrize("name", ["../maatwerk.sqlite3", "backup/x.sqlite3", "x.txt", "/etc/x.sqlite3"])
def test_db_copy_takes_only_a_name(data, name):
    for what in ("backup", "restore"):
        assert db_copy(what, str(data), name).returncode != 0
    assert rows(data / "maatwerk.sqlite3") == ["nu"] and os.listdir(data / "backup") == []


# --- README: what the user runs in the container ---------------------------------------------------------------------

def readme_sh(start: str, data: Path) -> subprocess.CompletedProcess:
    """Runs the sh -c '…' script of README's command that starts with `start`, with /data = data (sh: the image's
    is dash; here dash if there is one)."""
    m = re.search(re.escape(start) + r"[^'\n]* -c '([^']*)'", README.read_text())
    assert m, start
    script = m[1].replace("/data", str(data))
    return subprocess.run([shutil.which("dash") or "sh", "-c", script], capture_output=True, text=True, timeout=60,
                          check=False)


def pruned_by_072(folder: Path) -> list[str]:
    """What 0.7.2's update.sh would remove on the host (where it may not) after its own new copy: its prune_backups,
    by the time in their names, regular files: past the tenth, and past the second when older than 30 days."""
    when = datetime.now()
    (folder / f"maatwerk-{when:%Y%m%d-%H%M%S}-voor-v0.7.3.sqlite3").write_bytes(b"x")
    limit = f"maatwerk-{when - timedelta(days=30):%Y%m%d-%H%M%S}"
    names = sorted((p.name for p in folder.iterdir() if p.is_file() and not p.is_symlink()
                    and re.match(r"maatwerk-[0-9]{8}-[0-9]{6}-.*\.sqlite3$", p.name)), reverse=True)
    return [name for n, name in enumerate(names, 1) if n > 10 or (n > 2 and name < limit)]


@pytest.mark.parametrize("days, kept", [
    (range(1, 13), range(1, 10)),  # twelve young ones: the newest nine
    ([1, 5, 35, 40, 50], [1, 5]),  # old ones go
    ([40, 50, 60], [40]),          # the newest stays, however old
    ([], []),
])
def test_the_readme_cleans_up_for_072_before_the_update_to_073(tmp_path, days, kept):
    folder = tmp_path / "backup"
    folder.mkdir()
    names = {d: copy(folder, d + 0.01) for d in days}
    others = ["nacht-20200101.sqlite3", "maatwerk-kapot.sqlite3", "notities.txt"]
    for name in others:
        (folder / name).write_bytes(b"x")
    (tmp_path / "elders").write_bytes(b"x")
    (folder / "maatwerk-20200101-000000-voor-v0.1.0.sqlite3").symlink_to(tmp_path / "elders")
    r = readme_sh("docker compose exec web", tmp_path)
    assert r.returncode == 0, r.stderr
    link = ["maatwerk-20200101-000000-voor-v0.1.0.sqlite3"] if not days else []  # (a copy, the oldest: the link goes)
    assert sorted(p.name for p in folder.iterdir()) == sorted([names[d] for d in kept] + others + link)
    assert pruned_by_072(folder) == []
    assert (tmp_path / "elders").read_bytes() == b"x"


@pytest.mark.parametrize("name", ["nacht-20270314.sqlite3", None])
def test_the_readme_puts_a_copy_back_with_a_safety_copy_and_its_wal(tmp_path, name):
    data = tmp_path / "server-data"  # (/data)
    (data / "backup").mkdir(parents=True)
    database(data / "maatwerk.sqlite3", "nu")
    (data / "maatwerk.sqlite3-wal").write_bytes(b"wal")
    (data / "maatwerk.sqlite3-shm").write_bytes(b"shm")
    if name:
        database(data / "backup" / name, "die nacht")
    r = readme_sh("docker compose run --rm --no-deps --entrypoint", data)
    assert (data / "maatwerk-kapot.sqlite3-wal").read_bytes() == b"wal"  # (before SQLite opens it: see above)
    if name:
        assert r.returncode == 0, r.stderr
        assert sorted(os.listdir(data)) == ["backup", "maatwerk-kapot.sqlite3", "maatwerk-kapot.sqlite3-wal",
                                           "maatwerk.sqlite3"]
        assert rows(data / "maatwerk.sqlite3") == ["die nacht"]
    else:  # no such copy: the database and its -wal and -shm as they were
        assert r.returncode != 0
        assert (data / "maatwerk.sqlite3-wal").read_bytes() == b"wal"
        assert (data / "maatwerk.sqlite3-shm").exists() and rows(data / "maatwerk.sqlite3") == ["nu"]
    assert rows(data / "maatwerk-kapot.sqlite3") == ["nu"]


# --- install-updater.sh -------------------------------------------------------------------------------------------

@pytest.fixture
def installer(tmp_path):
    root, bin_ = tmp_path / "maatwerk", tmp_path / "bin"
    (root / "server" / "deploy").mkdir(parents=True)
    shutil.copy(INSTALLER, root / "server" / "deploy")
    (root / "server" / "data").mkdir()
    (tmp_path / "units").mkdir()
    bin_.mkdir()
    for name, text in (("id", FAKE_ID), ("chown", '#!/bin/bash\necho "chown $*" >>"$FAKE_LOG"\n'),
                       ("systemctl", '#!/bin/bash\necho "systemctl $*" >>"$FAKE_LOG"\n')):
        (bin_ / name).write_text(text)
        (bin_ / name).chmod(0o755)

    class Installer:
        server = root / "server"
        units = tmp_path / "units"

        def run(self):
            return subprocess.run([str(root / "server" / "deploy" / "install-updater.sh")], capture_output=True,
                                  text=True, timeout=60, check=False,
                                  env={**os.environ, "PATH": f"{bin_}:{os.environ['PATH']}",
                                       "FAKE_LOG": str(tmp_path / "log"), "UNIT_DIR": str(tmp_path / "units")})

        def log(self):
            path = tmp_path / "log"
            return path.read_text().splitlines() if path.exists() else []

    return Installer()


@pytest.mark.skipif(AS_ROOT, reason="never as real root: it would install the units")
def test_the_installer_makes_the_folders_and_the_units(installer):
    r = installer.run()
    assert r.returncode == 0, r.stderr
    s, me = installer.server, f"{os.getuid()}:{os.getgid()}"
    for d in ("update", "update/request", "update/status"):
        assert (s / d).is_dir() and (s / d).stat().st_mode & 0o777 == 0o755
    assert installer.log() == [
        f"chown -h {me} {s}/update {s}/update/status", f"chown -h 10001:10001 {s}/update/request",
        "systemctl daemon-reload", "systemctl enable maatwerk-update.path", "systemctl restart maatwerk-update.path"]
    path = (installer.units / "maatwerk-update.path").read_text()
    service = (installer.units / "maatwerk-update.service").read_text()
    assert f"DirectoryNotEmpty={s}/update/request\n" in path and "PathExists" not in path
    assert f"ExecStart={s}/deploy/update.sh --if-asked\n" in service and "TimeoutStartSec=infinity" in service
    # A request the app makes over and over: at most ten updates an hour (then the path unit stops too).
    unit = service.split("[Service]")[0]
    assert "\nStartLimitIntervalSec=1h\n" in unit and "\nStartLimitBurst=10\n" in unit
    assert installer.run().returncode == 0  # again (after an update that changed it): the same


@pytest.mark.skipif(AS_ROOT, reason="never as real root: it would install the units")
@pytest.mark.parametrize("which", ["update", "update/request", "update/status"])
@pytest.mark.parametrize("what", ["link", "file"])
def test_the_installer_refuses_what_is_no_folder(installer, tmp_path, which, what):
    (tmp_path / "elders").mkdir()
    target = installer.server / which
    target.parent.mkdir(parents=True, exist_ok=True)
    if what == "link":
        target.symlink_to(tmp_path / "elders")
    else:
        target.write_text("")
    r = installer.run()
    assert r.returncode == 1 and f"{which} is geen gewone map" in r.stderr
    assert installer.log() == [] and os.listdir(installer.units) == []  # no chown, no unit


# --- compose.yml ---------------------------------------------------------------------------------------------------

def service(name: str) -> dict:
    """A service in compose.yml (a small reader for this file's plain block style): its one-line settings as text
    (a flow list as a list), and its `volumes`."""
    found, where = {"volumes": []}, []
    for raw in COMPOSE.read_text().splitlines():
        line = re.sub(r"\s+#.*$", "", raw)
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        indent = len(line) - len(line.lstrip())
        while where and where[-1][0] >= indent:
            where.pop()
        text = line.strip()
        keys = [k for _, k in where]
        if keys == ["services", name, "volumes"] and text.startswith("- "):
            found["volumes"].append(text[2:].strip().strip('"'))
            continue
        if text.endswith(":") or re.match(r"[\w-]+:\s*(&\w+)?$", text):
            where.append((indent, text.split(":")[0]))
        elif keys == ["services", name] and (m := re.fullmatch(r"([\w-]+):\s*(.*)", text)):
            value = m[2]
            if value.startswith("[") and value.endswith("]"):
                value = [v.strip().strip('"') for v in value[1:-1].split(",")]
            found[m[1]] = value
    return found


def volumes(name: str) -> list[str]:
    return service(name)["volumes"]


def test_compose_mounts_the_two_folders_for_the_web_only():
    web = volumes("web")
    assert "./update/request:/update/request" in web  # read-write: the app asks there
    assert "./update/status:/update/status:ro" in web  # read-only: only the host writes there
    assert len([v for v in web if "update" in v]) == 2 and "./data:/data" in web
    assert not [v for v in volumes("worker") if "update" in v] and volumes("worker") == ["./data:/data"]


@pytest.mark.parametrize("name", ["web", "worker"])
def test_compose_gives_the_app_no_privileges(name):
    """No capabilities (the app runs as uid 10001, owns what it writes, listens on 8000), no setuid, a bound on
    processes; no memory limit (a big package needs it)."""
    s = service(name)
    assert s["cap_drop"] == ["ALL"] and "cap_add" not in s
    assert s["security_opt"] == ["no-new-privileges:true"] and "privileged" not in s
    assert s["pids_limit"] == "512" and not {"mem_limit", "memswap_limit", "deploy"} & set(s)
    assert s["init"] == "true" and "user" not in s  # (the image's USER, not root)


def test_the_app_looks_where_compose_mounts():
    from django.conf import settings

    from config import settings as defaults

    assert str(defaults.UPDATE_DIR) == "/update" and settings.UPDATE_DIR is not None
