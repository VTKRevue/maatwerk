#!/usr/bin/env python3
"""Load test of the Maatwerk server (W2): N band members at once open the app and load a song.

Each simulated member logs in (dev-login: the server must run with DEV_LOGIN=1, so locally or on a test
instance), fetches the page, the app's files, data/index.json and then every track of one song, five at a time as
the browser does (crates/mw-web: the song file, its stems manifest, the original and the stems). Reports per
member the time to the first track and to the whole song, the errors, the bytes, and the server's CPU time when
--pid is given (gunicorn's master: its workers are counted too).

Usage: scripts/loadtest.py [--url http://localhost:8768] [--users 10] [--song rosanna] [--pid N]
"""
import argparse
import concurrent.futures as cf
import json
import os
import re
import statistics
import sys
import threading
import time
from urllib.parse import quote

import requests

APP_FILES = ["main.js", "mw_web.js", "mw_web_bg.wasm", "mw_web_engine.wasm", "engine-worker.js", "output-worklet.js"]


def cpu_seconds(pid):
    """User + system CPU of `pid` and its children (Linux /proc), in seconds."""
    if not pid:
        return 0.0
    total = 0.0
    tick = os.sysconf("SC_CLK_TCK")
    pids, todo = [], [pid]
    while todo:  # the process and all its descendants (uv → gunicorn → its workers)
        p = todo.pop()
        pids.append(p)
        todo += [int(c) for c in os.popen(f"pgrep -P {p}").read().split()]
    for p in pids:
        try:
            f = open(f"/proc/{p}/stat").read().rsplit(")", 1)[1].split()
            total += (int(f[11]) + int(f[12])) / tick
        except OSError:
            pass
    return total


def member(url, song_key, start_barrier):
    s = requests.Session()
    r = s.get(f"{url}/dev-login/")
    token = s.cookies.get("maatwerk_csrftoken")
    pk = re.search(r'name="member" value="(\d+)"', r.text).group(1)
    s.post(f"{url}/dev-login/", data={"member": pk, "csrfmiddlewaretoken": token}, headers={"Referer": url})
    start_barrier.wait()
    t0 = time.monotonic()
    got = 0
    page = s.get(f"{url}/")
    page.raise_for_status()
    for f in APP_FILES:
        r = s.get(f"{url}/{f}")
        r.raise_for_status()
        got += len(r.content)
    index = s.get(f"{url}/data/index.json").json()
    show = index["shows"][0]
    song = next(x for x in show["songs"] if x["key"] == song_key) if song_key else show["songs"][0]
    base = f"{url}/data/{show['dir']}"

    def get(path):
        r = s.get(base + "/" + "/".join(quote(p) for p in path.split("/")))
        r.raise_for_status()
        return r.content

    project = json.loads(get(song["path"]))
    song_dir = song["path"].rsplit("/", 1)[0]
    tracks = [f"{song_dir}/{project['audio']['path']}"]
    entry = f"{song_dir}/{project['analysis']['folder']}/{project['audio']['sha256']}"
    manifest = json.loads(get(f"{entry}/manifest.json"))
    tracks += [f"{entry}/{st['path']}" for st in manifest.get("stems", [])]
    first = None
    with cf.ThreadPoolExecutor(5) as pool:
        for data in pool.map(get, tracks):
            got += len(data)
            first = first or time.monotonic() - t0
    return {"first_s": first, "all_s": time.monotonic() - t0, "bytes": got, "start": t0, "end": time.monotonic()}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--url", default="http://localhost:8768")
    ap.add_argument("--users", type=int, default=10)
    ap.add_argument("--song", default="")
    ap.add_argument("--pid", type=int, default=0)
    a = ap.parse_args()
    barrier = threading.Barrier(a.users)
    cpu0, t0 = cpu_seconds(a.pid), time.monotonic()
    results, errors = [], []
    with cf.ThreadPoolExecutor(a.users) as pool:
        futures = [pool.submit(member, a.url.rstrip("/"), a.song, barrier) for _ in range(a.users)]
        for f in cf.as_completed(futures):
            try:
                results.append(f.result())
            except Exception as e:  # noqa: BLE001
                errors.append(repr(e))
    cpu = cpu_seconds(a.pid) - cpu0
    # From the moment all members were logged in (the barrier) to the last one done.
    wall = max(r["end"] for r in results) - min(r["start"] for r in results) if results else time.monotonic() - t0
    if not results:
        sys.exit(f"all {a.users} failed: {errors[:3]}")
    q = lambda xs, p: sorted(xs)[min(len(xs) - 1, int(p * len(xs)))]  # noqa: E731
    firsts, alls = [r["first_s"] for r in results], [r["all_s"] for r in results]
    mb = sum(r["bytes"] for r in results) / 1e6
    print(f"{a.users} members: {len(results)} ok, {len(errors)} errors {errors[:2]}")
    print(f"first track: median {statistics.median(firsts):.2f} s, p95 {q(firsts, .95):.2f} s")
    print(f"whole song:  median {statistics.median(alls):.2f} s, p95 {q(alls, .95):.2f} s, max {max(alls):.2f} s")
    print(f"{mb:.0f} MB in {wall:.1f} s ({mb / wall:.0f} MB/s)" + (f"; server CPU {cpu:.1f} s ({100 * cpu / wall:.0f} % of one core)" if a.pid else ""))


main()
