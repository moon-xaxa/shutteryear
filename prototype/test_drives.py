"""The tests of test_engine.py between two real drives, plus a hard kill in the middle of a large file.

  python test_drives.py FOLDER_ON_ANOTHER_DRIVE      for example F:\\Temp or /Volumes/STICK

Only artificial files. Everything is created in a new temporary folder on both drives and removed at the end.
"""
import os
import subprocess
import sys
import tempfile
import time
import unittest

import engine
import test_engine
from engine import Job, Settings
from test_engine import jpg

OTHER = os.environ.get("SHUTTERYEAR_OTHER_DRIVE")
HERE = os.path.dirname(os.path.abspath(__file__))
CHILD = """import sys, engine
from engine import Job, Settings
s = Settings(sys.argv[1], sys.argv[2], duplicates=False)
plan = engine.make_plan(engine.scan(s.source, s.target, Job()), s, Job())
print("go", flush=True)
engine.run(plan, s, Job())
"""


@unittest.skipUnless(OTHER, "needs a folder on another drive")
class ThereAndBack(test_engine.Run):
    """Source on the drive of the temp folder, target on the other one."""
    def setUp(self):
        super().setUp()
        self.t2 = tempfile.TemporaryDirectory(dir=OTHER)
        self.target = os.path.join(self.t2.name, "out")
        self.assertNotEqual(os.stat(self.t.name).st_dev, os.stat(self.t2.name).st_dev, "both folders are on the same drive")

    def tearDown(self):
        self.t2.cleanup()
        super().tearDown()

    def large(self, count=4, size=150):
        for i in range(count):
            self.put(f"big/IMG_{i:04}.jpg", jpg(f"2021:0{i + 1}:05 10:00:00", os.urandom(1 << 20) * size))
        return self.tree()

    def test_large_files(self):
        before = self.large()
        _, r = self.sort()
        self.assertEqual((r["done"], r["failed"], r["wrong"]), (4, [], []))
        self.assertEqual((self.content(before), self.tree()), (self.content(self.tree(self.target)), {}))
        self.assertEqual(engine.undo(self.target, r["run"], Job())["undone"], 4)
        self.assertEqual(self.tree(), before)

    def test_dates_of_the_files(self):
        """Change date and creation date survive the other drive, even if that drive rounds them."""
        exact = 1600000001234567800
        p = self.put("a.jpg", jpg("2021:03:05 10:00:00"))
        os.utime(p, ns=(exact, exact))
        os.chmod(p, 0o444)
        birth = lambda path: os.stat(path).st_birthtime_ns if os.name == "nt" else 0       # kept on Windows only
        created = birth(p)
        time.sleep(3)
        plan, r = self.sort()
        self.assertEqual((r["done"], r["failed"]), (1, []))
        moved = engine.join(self.target, plan["moves"][0]["to"])
        s = os.stat(moved)
        protected = not os.access(moved, os.W_OK)       # exFAT on a Mac cannot store this
        self.assertLessEqual(abs(s.st_mtime_ns - exact), 2 * 10**9)
        self.assertLessEqual(abs(birth(moved) - created), 2 * 10**9)
        engine.undo(self.target, r["run"], Job())
        self.assertLessEqual(abs(os.stat(p).st_mtime_ns - exact), 0 if type(self) is ThereAndBack else 2 * 10**9)
        self.assertLessEqual(abs(birth(p) - created), 2 * 10**9)
        self.assertEqual(not os.access(p, os.W_OK), protected)
        os.chmod(p, 0o666)

    def test_cancel_inside_a_large_file(self):
        before = self.large()
        job, checks = Job(), []

        def check():
            checks.append(1)
            if job.phase in ("move", "copy") and len(checks) > 400:
                raise engine.Cancelled
        for copy in (False, True):
            checks.clear()
            plan = self.plan(copy=copy, duplicates=False)
            job.check = check
            r = engine.run(plan, self.s, job)
            self.assertEqual((r["stopped"], r["wrong"], r["done"] + r["open"]), ("cancelled", [], 4))
            self.assertTrue(0 < r["done"] < 4)
            self.assertFalse([p for p in self.tree(self.target) if p.endswith(engine.PART)])
            if not copy:
                self.assertEqual(self.content(before), self.content(self.tree() | self.tree(self.target)))
                self.assertEqual(engine.undo(self.target, r["run"], Job())["failed"], [])
            self.assertEqual(self.tree(), before)

    def test_killed_process(self):
        before = self.large()
        states = set()
        big = os.path.join(self.source, "big")
        for gone, wait in ((0, 0.0), (0, 0.1), (1, 0.0), (1, 0.05), (2, 0.0), (2, 0.1), (3, 0.0), (3, 0.05)):      # not by time alone: drives differ
            p = subprocess.Popen([sys.executable, "-B", "-c", CHILD, self.source, self.target], cwd=HERE, stdout=subprocess.PIPE)
            p.stdout.readline()
            while p.poll() is None and os.path.isdir(big) and len(os.listdir(big)) > 4 - gone:
                time.sleep(0.002)
            time.sleep(wait)
            p.kill()
            p.communicate()
            runs = engine.history(self.target)
            if runs and runs[0]["undo"]:
                states.add(len(self.tree()))
                u = engine.undo(self.target, runs[0]["run"], Job())
                for f in u["failed"]:           # killed between copy and removal: both exist, the original counts
                    self.assertEqual(f["why"], "both")
                    os.remove(engine.join(self.target, f["path"]))
            self.assertEqual(self.tree(), before, (gone, wait))
            self.assertEqual(self.tree(self.target), {}, (gone, wait))
        self.assertGreater(len(states), 2, "the kill never hit the middle of the work")


class BackAndThere(ThereAndBack):
    """The other direction."""
    def setUp(self):
        super().setUp()
        self.source, self.target = os.path.join(self.t2.name, "in"), os.path.join(self.t.name, "out")
        os.mkdir(self.source)


if __name__ == "__main__":
    if len(sys.argv) < 2 or not os.path.isdir(sys.argv[1]):
        sys.exit(__doc__)
    OTHER = os.environ["SHUTTERYEAR_OTHER_DRIVE"] = sys.argv.pop(1)
    ThereAndBack.__unittest_skip__ = False          # was marked as skipped while loading
    unittest.main()
