"""deploy/update.sh: by hand and as Beheer → Versie asks (--if-asked), with fakes for git, docker and curl; and its
pruning of the update copies (data/backup/maatwerk-<time>-voor-<tag>.sqlite3): 30 days, the newest two always, at
most ten; the nightly copies and other files untouched."""

import fcntl
import os
import re
import shutil
import subprocess
import time
from datetime import datetime, timedelta
from pathlib import Path

import pytest

from core import updates

SCRIPT = Path(__file__).resolve().parents[1] / "deploy" / "update.sh"
OLD, NEW = "1" * 40, "3" * 40

FAKE_GIT = """#!/bin/bash
echo "git $*" >>"$FAKE_LOG"
case "$*" in
  "fetch --tags --quiet") ;;
  "tag -l v* --sort=-v:refname") printf '%s\\n' $FAKE_TAGS ;;
  "describe --tags --exact-match" | "describe --tags --abbrev=0") cat "$FAKE_STATE/tag" ;;
  "rev-parse HEAD") if [ "$(cat "$FAKE_STATE/tag")" = v0.7.1 ]; then echo OLD_SHA; else echo NEW_SHA; fi ;;
  "-c advice.detachedHead=false checkout --quiet "*) echo "${@: -1}" >"$FAKE_STATE/tag" ;;
  *) echo "fake git: $*" >&2; exit 1 ;;
esac
""".replace("OLD_SHA", OLD).replace("NEW_SHA", NEW)

FAKE_DOCKER = """#!/bin/bash
echo "docker $* GIT_COMMIT=${GIT_COMMIT:-}" >>"$FAKE_LOG"
case "$*" in
  "compose ps --status running --services") printf 'web\\nworker\\n' ;;
  "compose exec -T web python -c "*library_package*)  # how many packages the worker has: the next line of busy
    n="$(head -n 1 "$FAKE_STATE/busy")"; sed -i 1d "$FAKE_STATE/busy"; echo "${n:-0}"
    echo "+ written while waiting" >>data/maatwerk.sqlite3 ;;  # the worker and the users go on meanwhile
  "compose exec -T web python -c "*backup*) cp data/maatwerk.sqlite3 "data/${@: -1}" ;;  # /data is server/data
  "compose build") exit "${FAKE_BUILD_EXIT:-0}" ;;
  "compose up "*) [ "$GIT_COMMIT" = OLD_SHA ] || exit "${FAKE_UP_EXIT:-0}" ;;
esac
""".replace("OLD_SHA", OLD)

FAKE_CURL = """#!/bin/bash
echo "curl $*" >>"$FAKE_LOG"
for t in $FAKE_PUBLISHED; do
  case "$*" in *"/releases/download/$t/maatwerk-web-${t#v}.tar.gz"*) exit 0 ;; esac
done
exit 22
"""

# Root, simulated (the tests run as a normal user): `id -u` says 0, so update.sh takes its root paths; setpriv (as_app)
# and runuser (as_owner) only note what they were asked and run it. While a command runs "as the app", what only root
# may reach (FAKE_ROOT_ONLY) is closed, as it is for uid 10001 on the server: a link in data/update/ that root
# followed itself would reach it, one the app followed cannot.
FAKE_ID = """#!/bin/bash
[ "$*" = -u ] && { echo 0; exit 0; }
exit 1
"""

FAKE_SETPRIV = """#!/bin/bash
a="$*"
echo "setpriv ${a//$'\\n'/ } (in $PWD)" >>"$FAKE_LOG"  # (one line each)
while [ "$1" != -- ]; do shift; done
shift
chmod 000 "$FAKE_ROOT_ONLY"
"$@"
rc=$?
chmod 700 "$FAKE_ROOT_ONLY"
exit $rc
"""

FAKE_RUNUSER = """#!/bin/bash
echo "runuser $*" >>"$FAKE_LOG"
while [ "$1" != -- ]; do shift; done
shift
exec "$@"
"""


@pytest.fixture
def server(tmp_path):
    """A checkout running v0.7.1 (server/data with a database), and fakes that note what they got in log."""
    if not shutil.which("flock"):
        pytest.skip("needs flock (util-linux)")
    root, bin_, state = tmp_path / "maatwerk", tmp_path / "bin", tmp_path / "state"
    (root / "server" / "deploy").mkdir(parents=True)
    shutil.copy(SCRIPT, root / "server" / "deploy" / "update.sh")
    (root / "server" / "data" / "update").mkdir(parents=True)  # the app made it
    (root / "server" / "data" / "maatwerk.sqlite3").write_bytes(b"db")
    bin_.mkdir()
    state.mkdir()
    (state / "tag").write_text("v0.7.1\n")
    (state / "busy").write_text("")
    root_bin, root_only = tmp_path / "root-bin", tmp_path / "root-only"
    root_bin.mkdir()
    root_only.mkdir(mode=0o700)
    for folder, name, text in ((bin_, "git", FAKE_GIT), (bin_, "docker", FAKE_DOCKER), (bin_, "curl", FAKE_CURL),
                               (root_bin, "id", FAKE_ID), (root_bin, "setpriv", FAKE_SETPRIV),
                               (root_bin, "runuser", FAKE_RUNUSER)):
        (folder / name).write_text(text)
        (folder / name).chmod(0o755)
    env = {**os.environ, "PATH": f"{bin_}:{os.environ['PATH']}", "FAKE_LOG": str(tmp_path / "log"),
           "FAKE_STATE": str(state), "FAKE_TAGS": "v0.7.3 v0.7.2 v0.7.1", "FAKE_PUBLISHED": "v0.7.1 v0.7.2 v0.7.3",
           "WORKER_WAIT_STEP": "0", "FAKE_ROOT_ONLY": str(root_only)}

    class Server:
        folder = root / "server" / "data" / "update"
        data = root / "server" / "data"

        def run(self, *args, as_root=False, **extra):
            path = {"PATH": f"{root_bin}:{env['PATH']}"} if as_root else {}
            return subprocess.run([str(root / "server" / "deploy" / "update.sh"), *args], env={**env, **path, **extra},
                                  check=False, capture_output=True, text=True, timeout=60)

        def popen(self, *args):
            return subprocess.Popen([str(root / "server" / "deploy" / "update.sh"), *args], env=env, text=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

        def log(self) -> list[str]:
            path = tmp_path / "log"
            return path.read_text().splitlines() if path.exists() else []

        def docker(self) -> list[str]:
            return [line for line in self.log() if line.startswith("docker ")]

        def running(self) -> str:
            return (state / "tag").read_text().strip()

        def fields(self) -> dict:
            return dict(line.partition("=")[::2] for line in (self.folder / "status").read_text().splitlines())

        def as_app(self) -> list[str]:
            """What ran as the app (setpriv), checked to be in data/update/ as the owner of data/."""
            data, where = self.data.stat(), os.path.realpath(self.folder)
            done = []
            for line in self.log():
                if line.startswith("setpriv "):
                    ids, _, rest = line.removeprefix("setpriv ").partition(" -- ")
                    command, _, cwd = rest.rpartition(" (in ")
                    assert ids == f"--reuid={data.st_uid} --regid={data.st_gid} --clear-groups", line
                    assert cwd == f"{where})", line
                    done.append(command)
            return done

        root_dir = root
        busy = state / "busy"
        only_root = root_only

    yield Server()
    root_only.chmod(0o700)  # (a failed test may leave it closed)


def test_if_asked_does_nothing_unasked(server):
    assert server.run("--if-asked").returncode == 0
    assert server.log() == [] and not (server.folder / "status").exists()


def test_if_asked_installs_the_release_asked_for(server, db, settings):
    (server.folder / "request").write_text("v0.7.3\n")
    r = server.run("--if-asked")
    assert r.returncode == 0, r.stdout + r.stderr
    assert server.running() == "v0.7.3" and not (server.folder / "request").exists()
    assert server.fields()["state"] == "done" and server.fields()["tag"] == "v0.7.3"
    log = (server.folder / "update.log").read_text()
    assert "Database bewaard: server/data/backup/maatwerk-" in log and "Maatwerk v0.7.3 draait." in log
    docker = server.docker()
    assert docker.index(f"docker compose build GIT_COMMIT={NEW}") < docker.index(
        f"docker compose up -d --build --wait --wait-timeout 300 GIT_COMMIT={NEW}")

    # What the app makes of it.
    settings.DATA_DIR = server.data
    run = updates.status(fetch=False).run
    assert run.state == "done" and run.tag == "v0.7.3" and run.took is not None and "draait" in run.log


@pytest.mark.parametrize("asked", ["v0.7.3; rm -rf /", "../v0.7.3", "v0.7", "v0.7.3-rc1", "latest", "", "v0.7.3 v0.7.2",
                                   "$(touch /tmp/x)v0.7.3"])
def test_if_asked_refuses_what_is_not_a_version(server, asked):
    (server.folder / "request").write_text(asked + "\n")
    r = server.run("--if-asked")
    assert r.returncode != 0 and "Geweigerd:" in r.stderr
    assert server.fields()["state"] == "failed" and "Geweigerd:" in (server.folder / "update.log").read_text()
    assert not (server.folder / "request").exists()
    assert server.running() == "v0.7.1" and server.log() == []  # not even git or curl


def test_if_asked_refuses_a_release_that_is_not_published(server):
    (server.folder / "request").write_text("v0.7.4\n")
    r = server.run("--if-asked")
    assert r.returncode != 0
    assert "Geweigerd: v0.7.4 is geen release met de browserversie." in (server.folder / "update.log").read_text()
    assert server.fields()["state"] == "failed" and server.running() == "v0.7.1" and server.docker() == []


def test_a_release_that_does_not_start_goes_back(server, db, settings):
    (server.folder / "request").write_text("v0.7.3\n")
    r = server.run("--if-asked", FAKE_UP_EXIT="1")
    assert r.returncode != 0
    assert server.running() == "v0.7.1" and server.fields()["state"] == "failed"
    log = (server.folder / "update.log").read_text()
    assert "start niet gezond: terug naar v0.7.1" in log and "Database teruggezet" in log
    settings.DATA_DIR = server.data
    assert updates.status(fetch=False).run.state == "failed"


def test_the_update_waits_for_the_worker(server):
    server.busy.write_text("2\n1\n0\n")  # two packages, then one, then none
    (server.folder / "request").write_text("v0.7.3\n")
    assert server.run("--if-asked").returncode == 0
    docker = server.docker()
    counts = [i for i, line in enumerate(docker) if "library_package" in line]
    up = docker.index(f"docker compose up -d --build --wait --wait-timeout 300 GIT_COMMIT={NEW}")
    assert len(counts) == 3 and docker.index(f"docker compose build GIT_COMMIT={NEW}") < counts[0] < counts[-1] < up
    assert "Wacht tot de worker klaar is: 2 pakket(ten)" in (server.folder / "update.log").read_text()


def test_the_wait_for_the_worker_has_a_limit(server):
    server.busy.write_text("1\n" * 100)
    r = server.run("v0.7.3", WORKER_WAIT_MAX="0")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "toch verder" in r.stdout and server.running() == "v0.7.3"


def test_by_hand_as_before(server):
    r = server.run()
    assert r.returncode == 0, r.stdout + r.stderr
    assert server.running() == "v0.7.3" and "Maatwerk v0.7.3 draait." in r.stdout
    assert not (server.folder / "status").exists()  # by hand: no state for Beheer
    r = server.run("v0.7.2", FAKE_PUBLISHED="v0.7.3")  # a release by hand: as asked, not checked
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


@pytest.mark.parametrize("kind", ["directory", "fifo", "symbolic link"])
def test_if_asked_refuses_a_request_that_is_not_a_file(server, tmp_path, kind):
    request, elsewhere = server.folder / "request", tmp_path / "elders"
    elsewhere.write_text("v0.7.3\n")
    if kind == "directory":
        request.mkdir()
        (request / "x").write_text("v0.7.3\n")
    elif kind == "fifo":
        os.mkfifo(request)  # read, it would never end
    else:
        request.symlink_to(elsewhere)
    r = server.run("--if-asked")
    assert r.returncode != 0 and not os.path.lexists(request) and elsewhere.read_text() == "v0.7.3\n"
    log = (server.folder / "update.log").read_text()
    assert f"Geweigerd: data/update/request is geen gewoon bestand ({kind})." in log
    assert server.fields()["state"] == "failed" and server.running() == "v0.7.1" and server.log() == []


@pytest.mark.parametrize("running, asked", [("v0.7.1", "v0.7.1"), ("v0.7.1", "v0.7.0"), ("v0.7.1", "v0.6.9"),
                                            ("v0.7.10", "v0.7.9"), ("", "v0.7.3")])
def test_if_asked_only_goes_forward(server, running, asked):
    (server.root_dir.parent / "state" / "tag").write_text(running + "\n")
    (server.folder / "request").write_text(asked + "\n")
    r = server.run("--if-asked")
    assert r.returncode != 0 and server.docker() == []
    assert f"Geweigerd: {asked} is niet nieuwer dan wat draait ({running or 'onbekend'})." in r.stderr
    assert server.fields()["state"] == "failed"


def test_if_asked_compares_versions_as_numbers(server):
    (server.root_dir.parent / "state" / "tag").write_text("v0.7.9\n")
    (server.folder / "request").write_text("v0.7.10\n")
    r = server.run("--if-asked", FAKE_PUBLISHED="v0.7.10")
    assert r.returncode == 0, r.stdout + r.stderr
    assert server.running() == "v0.7.10"


def test_a_build_that_fails_changes_nothing(server):
    r = server.run("v0.7.3", FAKE_BUILD_EXIT="1")
    assert r.returncode == 1 and "Maatwerk v0.7.3 bouwt niet; v0.7.1 draait gewoon verder." in r.stderr
    assert server.running() == "v0.7.1"
    assert server.docker() == [f"docker compose build GIT_COMMIT={NEW}"]  # no backup, no stop, nothing started
    assert (server.data / "maatwerk.sqlite3").read_bytes() == b"db" and not (server.data / "backup").exists()


def test_the_backup_is_taken_right_before_the_new_version_starts(server):
    server.busy.write_text("1\n0\n")
    r = server.run("v0.7.3")
    assert r.returncode == 0, r.stdout + r.stderr
    [backup] = (server.data / "backup").iterdir()
    assert backup.read_text().count("+ written while waiting") == 2  # what the app wrote while the worker finished
    docker = server.docker()
    copy = next(i for i, line in enumerate(docker) if "backup" in line)
    assert docker.index(f"docker compose build GIT_COMMIT={NEW}") < max(
        i for i, line in enumerate(docker) if "library_package" in line) < copy < docker.index(
        f"docker compose up -d --build --wait --wait-timeout 300 GIT_COMMIT={NEW}")


# --- As root (under systemd), simulated: root never reads or writes in data/update/ itself ---------------------------

def test_as_root_the_app_reads_and_writes_data_update(server):
    (server.folder / "request").write_text("v0.7.3\n")
    r = server.run("--if-asked", as_root=True)
    assert r.returncode == 0, r.stdout + r.stderr
    assert server.running() == "v0.7.3" and server.fields()["state"] == "done"
    assert "Maatwerk v0.7.3 draait." in (server.folder / "update.log").read_text()
    done = server.as_app()
    assert done[0].endswith("stat -c %F -- request")
    assert done[1:3] == ["timeout 10 head -c 100 -- request", "rm -rf -- request"]
    assert sum("status.tmp" in c for c in done) == 2 and sum("tee update.log" in c for c in done) == 1
    assert len(done) == 6
    runuser = [line for line in server.log() if line.startswith("runuser ")]  # git and the update: as the owner
    assert len(runuser) == 2 and "git describe --tags --abbrev=0" in runuser[0] and runuser[1].endswith(
        "/server/deploy/update.sh v0.7.3")


def test_as_root_links_in_data_update_reach_nothing(server):
    """The reviewer's probe: links the app put in data/update/ to files only root may read or write."""
    victims = {"update.log": "passwd", "status.tmp": "cron", "status": "status", "request": "secret.env"}
    for name, victim in victims.items():
        (server.only_root / victim).write_text(f"only root: {victim} SECRET_KEY=s3cr3t\n")
        (server.folder / name).symlink_to(server.only_root / victim)
    r = server.run("--if-asked", as_root=True)
    assert r.returncode != 0
    for victim in victims.values():
        assert (server.only_root / victim).read_text() == f"only root: {victim} SECRET_KEY=s3cr3t\n"
    log, status = (server.folder / "update.log").read_text(), (server.folder / "status").read_text()
    assert "Geweigerd: data/update/request is geen gewoon bestand (symbolic link)." in log
    assert "s3cr3t" not in log + status + r.stdout + r.stderr and server.fields()["state"] == "failed"
    assert not os.path.lexists(server.folder / "request") and not os.path.lexists(server.folder / "status.tmp")
    assert not (server.folder / "update.log").is_symlink() and not (server.folder / "status").is_symlink()
    assert len(server.as_app()) == len(server.log()) == 4  # stat, rm, the log, the status; not even git


def test_as_root_a_linked_data_update_is_not_read(server):
    """data/update/ itself a link (the app owns data/) to a folder only root may use."""
    (server.only_root / "request").write_text("v0.7.3\n")
    shutil.rmtree(server.folder)
    server.folder.symlink_to(server.only_root)
    r = server.run("--if-asked", as_root=True)
    assert r.returncode == 0  # nothing the app can see is asked
    assert os.listdir(server.only_root) == ["request"] and (server.only_root / "request").read_text() == "v0.7.3\n"
    assert [line for line in server.log() if not line.startswith("setpriv ")] == [] and server.running() == "v0.7.1"


def test_as_root_never_as_root_in_data_update(server, tmp_path):
    """data/ of root (not as installed): as_app would be root itself, so it refuses."""
    bin_ = tmp_path / "stat-bin"
    bin_.mkdir()
    (bin_ / "stat").write_text(f'#!/bin/bash\n[ "$*" = "-c %u:%g server/data" ] && {{ echo 0:0; exit 0; }}\n'
                               f'exec {shutil.which("stat")} "$@"\n')
    (bin_ / "stat").chmod(0o755)
    (server.folder / "request").write_text("v0.7.3\n")
    r = server.run("--if-asked", as_root=True, PATH=f"{bin_}:{tmp_path / 'root-bin'}:{tmp_path / 'bin'}:"
                   f"{os.environ['PATH']}")
    assert r.returncode != 0 and "server/data is van root" in r.stderr
    assert server.log() == [] and (server.folder / "request").exists()  # nothing read, nothing run


def test_as_root_without_setpriv_runuser(server, tmp_path):
    """The fallback: runuser with the name of data/'s owner."""
    bin_ = tmp_path / "only"
    bin_.mkdir()
    for name in ("stat", "getent", "cut", "cat"):
        (bin_ / name).symlink_to(shutil.which(name))
    for name, text in (("id", FAKE_ID), ("runuser", FAKE_RUNUSER)):
        (bin_ / name).write_text(text)
        (bin_ / name).chmod(0o755)
    (server.folder / "request").write_text("v0.7.3\n")
    r = subprocess.run([shutil.which("bash"), "-c", 'source "$1"; cd "$2"; as_app cat request', "_", str(SCRIPT),
                        str(server.root_dir)], env={"PATH": str(bin_), "FAKE_LOG": str(tmp_path / "log")},
                       capture_output=True, text=True, timeout=60, check=False)
    assert r.returncode == 0 and r.stdout == "v0.7.3\n", r.stderr
    owner = subprocess.run(["id", "-un"], capture_output=True, text=True, check=True).stdout.strip()
    assert server.log() == [f"runuser -u {owner} -- cat request"]


def test_stopped_counts_on_the_limits_of_each_step():
    """Beheer → Versie calls a busy update stopped after updates.STOPPED; the service itself has no limit, so that
    must be longer than the longest update: each step's limit, twice (an update by hand may run first)."""
    script = SCRIPT.read_text()
    limits = [int(s) for s in re.findall(r"\btimeout (\d+) ", script) + re.findall(r"--max-time (\d+)", script)]
    limits += [int(re.search(r"WORKER_WAIT_MAX:=(\d+)", script)[1])]
    limits += 2 * [int(re.search(r"--wait-timeout (\d+)", script)[1])]  # the new version, and back
    assert len(limits) == 7
    assert updates.STOPPED.total_seconds() >= 2 * sum(limits)
    assert "TimeoutStartSec=infinity" in (SCRIPT.parent / "install-updater.sh").read_text()


@pytest.mark.skipif(os.geteuid() == 0, reason="never as real root: it would install the units")
def test_the_installer_refuses_a_linked_data_update(tmp_path):
    root, bin_ = tmp_path / "maatwerk", tmp_path / "bin"
    (root / "server" / "deploy").mkdir(parents=True)
    shutil.copy(SCRIPT.parent / "install-updater.sh", root / "server" / "deploy")
    (root / "server" / "data").mkdir()
    (tmp_path / "elders").mkdir()
    (root / "server" / "data" / "update").symlink_to(tmp_path / "elders")
    bin_.mkdir()
    for name, text in (("id", FAKE_ID), ("chown", '#!/bin/bash\necho "chown $*" >>"$FAKE_LOG"\n'),
                       ("systemctl", '#!/bin/bash\necho "systemctl $*" >>"$FAKE_LOG"\n')):
        (bin_ / name).write_text(text)
        (bin_ / name).chmod(0o755)
    r = subprocess.run([str(root / "server" / "deploy" / "install-updater.sh")], capture_output=True, text=True,
                       env={**os.environ, "PATH": f"{bin_}:{os.environ['PATH']}", "FAKE_LOG": str(tmp_path / "log")},
                       timeout=60, check=False)
    assert r.returncode == 1 and "update is geen gewone map" in r.stderr
    assert not (tmp_path / "log").exists()  # no chown, no unit


def prune(folder: Path):
    subprocess.run(["bash", "-c", 'source "$1"; prune_backups "$2"', "_", str(SCRIPT), str(folder)], check=True)


def copy(folder: Path, days_ago: float, tag="v0.5.0") -> str:
    name = f"maatwerk-{datetime.now() - timedelta(days=days_ago):%Y%m%d-%H%M%S}-voor-{tag}.sqlite3"
    (folder / name).write_bytes(b"x")
    return name


def test_the_script_parses():
    subprocess.run(["bash", "-n", str(SCRIPT)], check=True)


def test_update_copies_go_after_30_days_but_the_newest_two_stay(tmp_path):
    tmp_path = tmp_path / "backup"
    tmp_path.mkdir()
    old = [copy(tmp_path, d) for d in (40, 50, 60)]
    others = ["nacht-20200101.sqlite3", "maatwerk-kapot.sqlite3", "notities.txt"]
    for name in others:
        (tmp_path / name).write_bytes(b"x")
    prune(tmp_path)
    assert sorted(p.name for p in tmp_path.iterdir()) == sorted(old[:2] + others)
    young = [copy(tmp_path, d, "v0.6.0") for d in (1, 29)]
    prune(tmp_path)
    assert sorted(p.name for p in tmp_path.iterdir()) == sorted(young + others)


def test_at_most_ten_copies(tmp_path):
    tmp_path = tmp_path / "backup"
    tmp_path.mkdir()
    names = [copy(tmp_path, d / 10) for d in range(12)]
    prune(tmp_path)
    assert sorted(p.name for p in tmp_path.iterdir()) == sorted(names[:10])
