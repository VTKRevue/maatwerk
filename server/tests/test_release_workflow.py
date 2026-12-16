""".github/workflows/release.yml, job `ci-run`: which CI run's archives the release takes, or why it builds them
itself. Its shell step is taken from the workflow and run with a fake `gh` (jq applies the step's own filters to the
API answers given here) and a fake `sleep`."""

import json
import shutil
import subprocess
import textwrap
from pathlib import Path

import pytest

WORKFLOW = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "release.yml"
SHA = "0e4b162841d2fd064318a387c0bde2685d48970b"

FAKE_GH = """#!/bin/bash
# gh api PATH --jq FILTER: the answer of call n is $FIX/runs.<n>.json, else $FIX/runs.json (none: the API fails)
[ "$1" = api ] && [ "$3" = --jq ] || exit 9
echo "gh api $2" >>"$FIX/calls"
if [[ "$2" == */artifacts ]]; then
  file="$FIX/artifacts.json"
else
  n=$(( $(cat "$FIX/count" 2>/dev/null || echo 0) + 1 ))
  echo "$n" >"$FIX/count"
  file="$FIX/runs.$n.json"
  [ -f "$file" ] || file="$FIX/runs.json"
fi
[ -f "$file" ] || { echo "HTTP 502" >&2; exit 1; }
jq -r "$4" "$file"
"""


def step() -> str:
    """The `run` script of the step with id `find`."""
    lines = WORKFLOW.read_text().splitlines()
    start = next(i for i, line in enumerate(lines) if line.strip() == "- id: find")
    run = next(i for i in range(start, len(lines)) if lines[i].strip() == "run: |")
    indent = len(lines[run]) - len(lines[run].lstrip())
    body = []
    for line in lines[run + 1:]:
        if line.strip() and len(line) - len(line.lstrip()) <= indent:
            break
        body.append(line)
    return textwrap.dedent("\n".join(body)) + "\n"


def runs(*states, run_id=7):
    """The API's list of runs: (status, conclusion) for runs number 1, 2, …; the last has id run_id."""
    return {"total_count": len(states), "workflow_runs": [
        {"id": run_id - len(states) + 1 + i, "run_number": i + 1, "status": s, "conclusion": c, "head_sha": SHA}
        for i, (s, c) in enumerate(states)]}


def artifacts(*names, expired=()):
    return {"artifacts": [{"name": n, "expired": n in expired} for n in names]}


NONE = runs()
DONE = runs(("completed", "success"))
ALL = artifacts("windows", "linux", "web")


@pytest.fixture
def find(tmp_path):
    if not shutil.which("jq"):
        pytest.skip("needs jq")
    bin_ = tmp_path / "bin"
    bin_.mkdir()
    (bin_ / "gh").write_text(FAKE_GH)
    (bin_ / "sleep").write_text('#!/bin/bash\necho "sleep $*" >>"$FIX/calls"\n')
    for f in bin_.iterdir():
        f.chmod(0o755)
    script = tmp_path / "find.sh"
    script.write_text(step())

    def run(answers: dict, art=None):
        """answers: {n: runs} per call (0: every other call); art: the artifacts. Returns (run-id, notice, calls)."""
        fix = tmp_path / "fix"
        fix.mkdir()
        for n, answer in answers.items():
            (fix / (f"runs.{n}.json" if n else "runs.json")).write_text(json.dumps(answer))
        if art is not None:
            (fix / "artifacts.json").write_text(json.dumps(art))
        out = tmp_path / "out"
        r = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", str(script)],  # as `shell: bash`
                           capture_output=True, text=True, timeout=60, check=False,
                           env={"PATH": f"{bin_}:/usr/bin:/bin", "FIX": str(fix), "GITHUB_OUTPUT": str(out),
                                "GITHUB_REPOSITORY": "VTKRevue/maatwerk", "GITHUB_SHA": SHA})
        assert r.returncode == 0, r.stderr
        [notice] = [line for line in r.stdout.splitlines() if line.startswith("::notice::")]
        calls = (fix / "calls").read_text().splitlines()
        return out.read_text().strip().removeprefix("run-id="), notice.removeprefix("::notice::"), calls

    return run


def test_ci_run_done(find):
    rid, notice, calls = find({0: DONE}, ALL)
    assert rid == "7" and notice == "Using the archives of CI run 7."
    api = "gh api repos/VTKRevue/maatwerk/actions"
    assert calls == [f"{api}/workflows/ci.yml/runs?event=push&branch=main&head_sha={SHA}", f"{api}/runs/7/artifacts"]


def test_ci_run_still_running_is_waited_for(find):
    rid, notice, calls = find({1: runs(("queued", None)), 2: runs(("in_progress", None)), 0: DONE}, ALL)
    assert rid == "7" and calls.count("sleep 30") == 2


def test_main_and_the_tag_pushed_together(find):
    """CI's run is not there yet at the first polls."""
    rid, notice, calls = find({1: NONE, 2: NONE, 3: NONE, 4: runs(("queued", None)), 0: DONE}, ALL)
    assert rid == "7" and notice == "Using the archives of CI run 7." and calls.count("sleep 30") == 4


def test_no_ci_run_at_all(find):
    rid, notice, calls = find({0: NONE})
    assert rid == "" and notice == f"Building the archives here (no CI run for {SHA} on main)."
    assert calls.count("sleep 30") == 4 and len([c for c in calls if c.startswith("gh")]) == 5


@pytest.mark.parametrize("answers, art, why", [
    ({0: runs(("completed", "failure"))}, ALL, "CI run 7: failure"),
    ({0: runs(("completed", "cancelled"))}, ALL, "CI run 7: cancelled"),
    ({0: DONE}, artifacts("linux", "web", "windows", expired=("web",)), "CI run 7 has artifacts 'linux windows'"),
    ({0: DONE}, artifacts("linux", "web", "windows", "extra"), "CI run 7 has artifacts 'extra linux web windows'"),
    ({0: DONE}, None, "CI run 7 has artifacts '?'"),
    ({}, None, "the CI runs could not be listed"),
    ({0: runs(("in_progress", None))}, None, "CI still runs after an hour"),
])
def test_anything_else_builds_here(find, answers, art, why):
    rid, notice, _ = find(answers, art)
    assert rid == "" and notice == f"Building the archives here ({why})."


def test_the_newest_of_two_runs(find):
    rid, _, _ = find({0: runs(("completed", "failure"), ("completed", "success"), run_id=9)}, ALL)
    assert rid == "9"
