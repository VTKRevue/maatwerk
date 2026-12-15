"""Tests of the worker protocol (``maatwerk_workers.proto``); stdlib only.

Run with the analysis venv like the other tests (any Python 3.11 will do for this file)::

    {data}/venv/bin/python -m unittest discover -s workers/tests
"""

import errno
import json
import subprocess
import sys
import time
import unittest
from pathlib import Path

WORKERS = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(WORKERS))

from maatwerk_workers import proto  # noqa: E402

# A worker whose handler never checks for cancel (one long chunk of a model).
STUCK = f"""
import sys, time
sys.path.insert(0, {str(WORKERS)!r})
from maatwerk_workers import proto

def stuck(params, job):
    job.progress(0.1, "segment 1/1")
    time.sleep(60)
    return {{}}

proto.serve({{"stuck": stuck}})
"""


class StdinEofTest(unittest.TestCase):
    def test_a_worker_exits_soon_after_its_app_is_gone(self):
        """The app is gone (stdin EOF) while a handler is inside a long chunk: the process ends within ~5 s."""
        p = subprocess.Popen([sys.executable, "-I", "-c", STUCK], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL)
        try:
            p.stdin.write((json.dumps({"v": 1, "id": "j1", "method": "stuck", "params": {}}) + "\n").encode())
            p.stdin.flush()
            line = json.loads(p.stdout.readline())
            self.assertEqual(line.get("progress"), 0.1, line)
            t0 = time.monotonic()
            p.stdin.close()
            p.wait(timeout=20)
            elapsed = time.monotonic() - t0
        finally:
            if p.poll() is None:
                p.kill()
                p.wait()
            p.stdout.close()
        self.assertLess(elapsed, proto.EOF_EXIT_S + 3)
        self.assertGreaterEqual(elapsed, proto.EOF_EXIT_S - 0.5, "a handler gets the time to stop by itself")
        self.assertNotEqual(p.returncode, 0)


class DiskFullTest(unittest.TestCase):
    def test_a_full_disk_has_its_own_code_and_keeps_the_dutch_text(self):
        """The model download's Dutch text reaches the app as is; a plain ENOSPC gets the code too."""
        said = RuntimeError("Niet genoeg schijfruimte om het model x.ckpt te downloaden (±1,6 GB nodig in /m)")
        self.assertEqual(proto._error_code(said), "disk_full")
        self.assertEqual(proto._error_message(said, "disk_full"), str(said))
        full = OSError(errno.ENOSPC, "No space left on device")
        self.assertEqual(proto._error_code(full), "disk_full")
        self.assertEqual(proto._error_message(full, "disk_full"), f"OSError: {full}")
        self.assertEqual(proto._error_code(RuntimeError("Error: No space left on device")), "disk_full")
        self.assertEqual(proto._error_code(OSError(errno.EACCES, "Permission denied")), "internal")
        self.assertEqual(proto._error_message(proto.Cancelled(), "cancelled"), "geannuleerd")


if __name__ == "__main__":
    unittest.main()
