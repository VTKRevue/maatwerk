"""deploy/update.sh's pruning of the update copies (data/backup/maatwerk-<time>-voor-<tag>.sqlite3): 30 days, the
newest two always, at most ten; the nightly copies and other files untouched."""

import subprocess
from datetime import datetime, timedelta
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "deploy" / "update.sh"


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
