"""Tests for engine.py with artificial files in a temporary folder. Run: python test_engine.py"""
import datetime as dt
import hashlib
import json
import os
import shutil
import struct
import sys
import tempfile
import time
import unittest
from unittest import mock

import engine
from engine import Job, Problem, Settings

engine.RETRY_WAIT = 0


def jpg(date=None, extra=b"", model=b"Cam\0"):
    """Smallest JPG with a capture date."""
    if not date:
        return b"\xff\xd8\xff\xd9" + extra
    text = date.encode() + b"\0"
    ifd0 = struct.pack("<HHHIIHHIII", 2, 0x0110, 2, 4, int.from_bytes(model, "little"), 0x8769, 4, 1, 38, 0)
    exif = struct.pack("<HHHIII", 1, 0x9003, 2, 20, 56, 0)
    b = b"Exif\0\0II*\0\x08\0\0\0" + ifd0 + exif + text
    return b"\xff\xd8\xff\xe1" + struct.pack(">H", len(b) + 2) + b + b"\xff\xd9" + extra


class Case(unittest.TestCase):
    def setUp(self):
        self.t = tempfile.TemporaryDirectory()
        self.source, self.target = os.path.join(self.t.name, "in"), os.path.join(self.t.name, "out")
        os.mkdir(self.source)

    def tearDown(self):
        self.t.cleanup()

    def put(self, rel, content, root=None):
        p = engine.join(root or self.source, rel)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "wb") as h:
            h.write(content)
        os.utime(p, (1.6e9, 1.6e9))
        return p

    def tree(self, root=None, reports=False):
        """{path: (checksum, change time)}"""
        top, result = engine.long(root or self.source), {}
        for r, _, names in os.walk(top):
            for n in names:
                p = os.path.join(r, n)
                rel = os.path.relpath(p, top).replace(os.sep, "/")
                if reports or not rel.startswith(engine.REPORTS):
                    with open(p, "rb") as h:
                        result[rel] = hashlib.sha256(h.read()).hexdigest(), os.stat(p).st_mtime_ns
        return result

    def plan(self, **kw):
        self.s = Settings(self.source, kw.pop("target", self.target), **kw)
        engine.check_folders(self.s.source, self.s.target)
        self.scanned = engine.scan(self.s.source, self.s.target, Job())
        return engine.make_plan(self.scanned, self.s, Job())

    def sort(self, **kw):
        plan = self.plan(**kw)
        return plan, engine.run(plan, self.s, Job())

    def goals(self, plan):
        return {m["from"]: m["to"] for m in plan["moves"]}

    def other_drive(self):
        """Pretends that source and target are on different drives."""
        real, out = os.stat, engine.long(self.target).lower()

        def fake(p, *a, **kw):
            s = real(p, *a, **kw)
            if not str(p).lower().startswith(out):
                return s
            return mock.Mock(wraps=s, st_dev=-1, **{k: getattr(s, k) for k in dir(s) if k.startswith("st_") and k != "st_dev"})
        return mock.patch.object(engine.os, "stat", fake)

    def content(self, tree):
        return sorted(tree.values())


class Plan(Case):
    def test_layouts_and_languages(self):
        self.put("a.jpg", jpg("2021:03:05 10:00:00"))
        self.put("x/b.jpg", jpg())
        for kw, a, b in (({}, "2021/03 March/a.jpg", "Undated/x/b.jpg"), ({"language": "de"}, "2021/03 März/a.jpg", "Ohne Datum/x/b.jpg"),
                         ({"layout": "year/month"}, "2021/03/a.jpg", "Undated/x/b.jpg"),
                         ({"layout": "year/year-month"}, "2021/2021-03/a.jpg", "Undated/x/b.jpg"), ({"layout": "year"}, "2021/a.jpg", "Undated/x/b.jpg")):
            self.assertEqual(self.goals(self.plan(**kw)), {"a.jpg": a, "x/b.jpg": b})
        self.assertFalse(os.path.exists(self.target), "a preview must not create anything")

    def test_modes_and_overrides(self):
        self.put("d/a.jpg", jpg("2021:03:05 10:00:00"))
        self.put("d/IMG-20200102-WA0001.jpg", jpg())
        g = lambda **kw: self.goals(self.plan(layout="year", **kw))
        self.assertEqual(g(), {"d/a.jpg": "2021/a.jpg", "d/IMG-20200102-WA0001.jpg": "2020/IMG-20200102-WA0001.jpg"})
        self.assertEqual(g(mode="certain")["d/IMG-20200102-WA0001.jpg"], "Undated/d/IMG-20200102-WA0001.jpg")
        self.assertEqual(g(mode="custom", order=["modified", "capture"]), {"d/a.jpg": "2020/a.jpg", "d/IMG-20200102-WA0001.jpg": "2020/IMG-20200102-WA0001.jpg"})
        self.assertEqual(g(mode="custom", order=["capture"])["d/IMG-20200102-WA0001.jpg"], "Undated/d/IMG-20200102-WA0001.jpg")
        self.assertEqual(g(overrides={"d": "modified"})["d/a.jpg"], "2020/a.jpg")
        self.assertEqual(g(overrides={"d": "undated"})["d/a.jpg"], "Undated/d/a.jpg")
        self.assertEqual(g(overrides={"d": "leave"}), {})
        self.assertRaises(Problem, self.plan, layout="../x")

    def test_units(self):
        self.put("IMG_1.JPG", jpg("2021:03:05 10:00:00"))
        for n in ("IMG_1.MOV", "IMG_1.AAE", "IMG_O1.AAE", "IMG_1.JPG.xmp", "IMG_9.AAE"):
            self.put(n, b"x" + n.encode())
        self.put("IMG_1.JPG", jpg("2020:01:01 10:00:00"), os.path.join(self.target, "2021"))
        self.put("Img_2.jpg", jpg("2021:03:05 10:00:00", b"2"))
        self.put("Img_2.dng", b"II*\0" + jpg("2019:03:05 10:00:00")[16:])
        plan = self.plan(layout="year")
        self.assertEqual(self.goals(plan), {
            "IMG_1.JPG": "2021/IMG_1 (2).JPG", "IMG_1.MOV": "2021/IMG_1 (2).MOV", "IMG_1.AAE": "2021/IMG_1 (2).AAE",
            "IMG_O1.AAE": "2021/IMG_O1 (2).AAE", "IMG_1.JPG.xmp": "2021/IMG_1 (2).JPG.xmp", "Img_2.jpg": "2021/Img_2.jpg", "Img_2.dng": "2019/Img_2.dng"})
        self.assertEqual(plan["sidecars"], 1)

    def test_names_differ_only_in_case_or_umlaut_form(self):
        self.put("a/Bär.jpg", jpg("2021:03:05 10:00:00", b"1"))
        self.put("b/BA\u0308R.JPG", jpg("2021:03:05 10:00:00", b"2"))
        self.assertEqual(sorted(self.goals(self.plan(layout="year")).values()), ["2021/BA\u0308R (2).JPG", "2021/Bär.jpg"])

    def test_duplicates(self):
        one = jpg("2021:03:05 10:00:00")
        self.put("a/x (1).jpg", one)
        self.put("b/long name/x.jpg", one)
        self.put("c/IMG_5.jpg", one)
        self.put("c/IMG_5.mov", b"video")
        self.put("d/empty1.jpg", b"")
        self.put("d/empty2.jpg", b"")
        plan = self.plan(layout="year")
        self.assertEqual({m["from"]: m["twin"] for m in plan["moves"] if m["kind"] == "duplicate"},
                         {"a/x (1).jpg": "c/IMG_5.jpg", "b/long name/x.jpg": "c/IMG_5.jpg"})
        self.assertEqual(self.goals(plan)["a/x (1).jpg"], "Duplicates/a/x (1).jpg")
        self.assertFalse([m for m in self.plan(duplicates=False)["moves"] if m["kind"] == "duplicate"])

    def test_recycle_bin_is_not_a_second_copy(self):
        one = jpg("2021:03:05 10:00:00")
        self.put("a.jpg", one)
        for n in (".Trash-1000/files/a.jpg", ".Trashes/501/a.jpg", ".hidden.jpg"):
            self.put(n, one, self.target)
        if os.name == "nt":
            import ctypes
            self.put("$RECYCLE.BIN/x/a.jpg", one, self.target)
            ctypes.windll.kernel32.SetFileAttributesW(engine.join(self.target, "$RECYCLE.BIN"), 6)
        try:
            os.symlink(engine.join(self.source, "a.jpg"), engine.join(self.target, "link.jpg"))
        except OSError:
            pass                                        # Windows allows this only to administrators
        self.assertEqual(self.goals(self.plan(layout="year")), {"a.jpg": "2021/a.jpg"})
        self.put("2020/a.jpg", one, self.target)
        self.assertEqual(self.goals(self.plan(layout="year")), {"a.jpg": "Duplicates/a.jpg"})

    def test_strange_change_dates(self):
        """Dates before 1970 or far in the future must not stop the preview."""
        self.put("a.jpg", jpg("2021:03:05 10:00:00"))
        for n, t in (("b.jpg", -10**9), ("c.jpg", 95 * 10**9)):
            try:
                os.utime(self.put(n, jpg(extra=n.encode())), (t, t))
            except (OSError, OverflowError):
                pass                                    # not every drive can store them
        goals = self.goals(self.plan(layout="year", mode="custom", order=["capture", "modified"]))
        self.assertEqual(goals["a.jpg"], "2021/a.jpg")
        plan = self.plan(layout="year")
        self.assertEqual(self.goals(plan), {"a.jpg": "2021/a.jpg", "b.jpg": "Undated/b.jpg", "c.jpg": "Undated/c.jpg"})
        engine.summary(plan, self.scanned)

    def test_folders_that_differ_only_in_case(self):
        """Two folders on Linux become one on an USB stick. The files must get different names."""
        real = engine.scan(self.source, self.target, Job())
        info = {"size": 5, "mtime": 0, "modified": "2023-05-12T20:00:00Z", "created": None, "model": None, "dates": []}
        real["files"] = {"Trip/a.jpg": info, "trip/A.jpg": info | {"size": 6}, "x/b.jpg": info | {"size": 7}, "x/B.jpg": info | {"size": 8}}
        plan = engine.make_plan(real, Settings(self.source, self.target), Job())
        self.assertEqual(self.goals(plan), {"Trip/a.jpg": "Undated/Trip/a.jpg", "trip/A.jpg": "Undated/trip/A (2).jpg",
                                            "x/B.jpg": "Undated/x/B.jpg", "x/b.jpg": "Undated/x/b (2).jpg"})

    def test_same_folder_with_other_name(self):
        os.mkdir(os.path.join(self.source, "Sub"))
        for name in ("IN", "In"):
            other = os.path.join(self.t.name, name)
            if os.path.isdir(other):                    # Windows and most Macs
                self.assertTrue(engine.same(self.source, other))
                self.assertEqual(engine.below(os.path.join(other, "SUB", "new"), self.source).lower(), "sub/new")
                self.assertRaises(Problem, engine.check_folders, self.source, other)
            else:
                self.assertFalse(engine.same(self.source, other))
        self.assertEqual(engine.below(self.source, self.source), "")
        self.assertIsNone(engine.below(self.t.name, self.source))
        self.assertIsNone(engine.below(self.source + "x", self.source))

    @unittest.skipIf(os.name == "nt" or sys.platform == "darwin", "only Linux allows such names")
    def test_name_that_is_not_text(self):
        self.put("b\udcff.jpg", jpg("2021:03:05 10:00:00"))
        before = self.tree()
        _, r = self.sort()
        self.assertEqual((r["done"], r["failed"], r["wrong"]), (1, [], []))
        self.assertEqual((engine.undo(self.target, r["run"], Job())["undone"], self.tree()), (1, before))

    @unittest.skipUnless(sys.platform == "darwin", "macOS only")
    def test_locked_on_a_mac(self):
        import stat
        p = self.put("a.jpg", jpg("2021:03:05 10:00:00"))
        self.put("b.jpg", jpg("2021:03:05 10:00:00", b"b"))
        os.chflags(p, stat.UF_IMMUTABLE)
        try:
            for fake in (False, True):
                with self.other_drive() if fake else mock.MagicMock():
                    plan, r = self.sort(layout="year")
                    self.assertEqual((r["done"], r["failed"]), (1, [{"path": "a.jpg", "why": "locked"}]))
                    self.assertEqual(set(self.tree(self.target)), {"2021/b.jpg"})
                    engine.undo(self.target, r["run"], Job())
            _, r = self.sort(layout="year", copy=True)
            self.assertEqual((r["done"], r["failed"]), (2, []))
        finally:
            os.chflags(p, 0)

    def test_camera_clock(self):
        day = 1440
        self.put("d/a.jpg", jpg("2011:01:01 10:00:00"))
        self.put("d/b.jpg", jpg("2011:01:09 10:00:00", model=b"Bob\0"))
        self.put("d/IMG-20120105-WA0001.jpg", jpg())
        self.put("e/a2.jpg", jpg("2011:01:01 10:00:00", b"2"))
        before = self.tree()
        plan = self.plan(shifts={"d": {"Cam": 351 * day}})
        self.assertEqual({m["from"]: (m["date"], m["was"], m["month"]) for m in plan["moves"]}, {
            "d/a.jpg": ("2011-12-18 10:00", "2011-01-01 10:00", "2011-12"), "d/b.jpg": ("2011-01-09 10:00", None, "2011-01"),
            "d/IMG-20120105-WA0001.jpg": ("2012-01-05 00:00", None, "2012-01"), "e/a2.jpg": ("2011-01-01 10:00", None, "2011-01")})
        folder = engine.summary(plan, self.scanned)["folders"][0]
        self.assertEqual(folder["cameras"], [{"model": m, "count": 1, "first": d, "last": d, "shift": s} for m, d, s in
                                             (("Bob", "2011-01-09 10:00", 0), ("Cam", "2011-01-01 10:00", 351 * day))])
        r = engine.run(plan, self.s, Job())
        self.assertEqual(self.content(before), self.content(self.tree(self.target)), "the files themselves must not change")
        with open(os.path.join(self.target, engine.REPORTS, r["run"], "report.csv"), encoding="utf-8-sig") as h:
            self.assertIn(";2011-12-18 10:00;exif_original;certain;2011-01-01 10:00;", h.read())

    def test_camera_clock_special_cases(self):
        self.put("reset.jpg", jpg("2000:01:01 00:00:00"))          # never a real date, but correct after the clock is set right
        self.put("future.jpg", jpg("2093:01:01 10:00:00", model=b"Bob\0"))
        self.put("IMG_1.jpg", jpg("2011:01:01 10:00:00", b"1"))
        from test_reader import HERE
        sys.path.insert(0, os.path.join(HERE, "..", "testdata"))
        import make_testdata as make
        self.put("IMG_1.mov", make.movie(dt.datetime(2011, 1, 1, 10)))
        goals = lambda **kw: self.goals(self.plan(layout="year/month", **kw))
        self.assertEqual(goals()["reset.jpg"], "Undated/reset.jpg")
        g = goals(shifts={"": {"Cam": 1440 * 4000, "Bob": -1440 * 365 * 70}})
        self.assertEqual((g["reset.jpg"], g["future.jpg"]), ("2010/12/reset.jpg", "2023/01/future.jpg"))
        self.assertEqual((g["IMG_1.jpg"], g["IMG_1.mov"]), ("2021/12/IMG_1.jpg", "2021/12/IMG_1.mov"), "photo and video stay together")
        self.assertEqual(goals(shifts={"": {"Cam": 1440 * 36000}})["reset.jpg"], "Undated/reset.jpg", "a date in the future is not used")
        self.assertEqual(goals(shifts={"": {"Cam": 10**15, "Bob": 0}}), goals())
        for bad in ({"": 5}, {"": {"Cam": "x"}}, []):
            self.assertRaises(Problem, self.plan, shifts=bad)

    def test_folder_stays_together(self):
        self.put("pics/Birthday/a.jpg", jpg("2021:04:30 23:00:00", b"1"))
        self.put("pics/Birthday/b.jpg", jpg("2021:05:01 01:00:00", b"2"))
        self.put("pics/Birthday/more/c.jpg", jpg("2021:05:01 02:00:00", b"3"))
        self.put("pics/Birthday/no date.jpg", jpg())
        self.put("pics/Birthday/alone.aae", b"x")
        self.put("pics/x.jpg", jpg("2021:04:30 23:00:00", b"1"))        # the same photo outside
        plan = self.plan(layout="year/month", keep=["pics/Birthday"])
        home = "2021/05/Birthday/"
        self.assertEqual(self.goals(plan), {"pics/Birthday/a.jpg": home + "a.jpg", "pics/Birthday/b.jpg": home + "b.jpg",
            "pics/Birthday/more/c.jpg": home + "more/c.jpg", "pics/Birthday/no date.jpg": home + "no date.jpg",
            "pics/Birthday/alone.aae": home + "alone.aae", "pics/x.jpg": "Duplicates/pics/x.jpg"})
        by = {m["from"]: m for m in plan["moves"]}
        self.assertEqual([by["pics/Birthday/" + n][k] for n in ("a.jpg", "no date.jpg") for k in ("month", "source", "level")],
                         ["2021-05", "exif_original", "certain", "2021-05", "folder", "estimated"])
        self.assertEqual(by["pics/x.jpg"]["twin"], "pics/Birthday/a.jpg")
        s = json.loads(json.dumps(engine.summary(plan, self.scanned)))
        self.assertEqual((s["months"], s["counts"]), ({"2021-05": {"certain": 3, "estimated": 1}}, {"dated": 4, "undated": 0, "duplicate": 1}))
        self.assertEqual([(f["name"], f["keep"]) for f in s["folders"]],
                         [("pics", None), ("pics/Birthday", "pics/Birthday"), ("pics/Birthday/more", "pics/Birthday")])
        self.assertEqual((s["folders"][1]["home"]["to"], s["folders"][1]["home"]["months"]), ("2021/05/Birthday", 2))
        self.assertEqual(engine.listing(plan, "2021-05")["total"], 5)
        before = self.tree()
        r = engine.run(plan, self.s, Job())
        self.assertEqual((r["done"], r["wrong"], self.tree()), (6, [], {}))
        self.assertEqual((engine.undo(self.target, r["run"], Job())["undone"], self.tree()), (6, before))

    def test_folders_that_stay_together_do_not_mix(self):
        for i, f in enumerate(("a/Party", "b/party", "c/Party/x", "d/Party")):
            self.put(f + "/1.jpg", jpg("2021:05:01 02:00:00", bytes([i])) if i < 3 else jpg())
        self.put("2021/05/Party (2)/old.jpg", b"earlier", self.target)
        keep = ["a/Party", "b/party", "c", "c/Party/x", "d/Party", ""]
        self.assertEqual(self.goals(self.plan(layout="year/month", keep=keep)), {"a/Party/1.jpg": "2021/05/Party/1.jpg",
            "b/party/1.jpg": "2021/05/party (3)/1.jpg", "c/Party/x/1.jpg": "2021/05/c/Party/x/1.jpg", "d/Party/1.jpg": "Undated/d/Party/1.jpg"})
        g = self.goals(self.plan(layout="year/month", keep=keep, overrides={"a/Party": "leave", "b/party": "undated"}))
        self.assertEqual(g, {"b/party/1.jpg": "Undated/b/party/1.jpg", "c/Party/x/1.jpg": "2021/05/c/Party/x/1.jpg", "d/Party/1.jpg": "Undated/d/Party/1.jpg"})

    def test_folder_stays_together_when_copied_twice_or_in_place(self):
        for n in ("1", "2"):
            self.put(f"Party/{n}.jpg", jpg("2021:05:01 02:00:00", n.encode()))
        kw = {"layout": "year/month", "keep": ["Party"], "copy": True}
        self.assertEqual(self.sort(**kw)[1]["done"], 2)
        self.assertEqual(self.sort(**kw)[1]["done"], 0, "a second run has nothing to do")
        self.put("Party/3.jpg", jpg("2021:05:01 02:00:00", b"3"))
        self.put("Party/alone.aae", b"x")
        self.assertEqual(self.sort(**kw)[1]["done"], 2)
        self.assertEqual(self.sort(**kw)[1]["done"], 0, "also not for a sidecar without a photo")
        self.assertEqual(set(self.tree(self.target)), {f"2021/05/Party/{n}" for n in ("1.jpg", "2.jpg", "3.jpg", "alone.aae")})
        self.source = os.path.join(self.target, "2021")
        plan = self.plan(layout="year/month", keep=["05/Party"])
        self.assertEqual((plan["moves"], plan["in_place"]), ([], 4))

    def test_what_is_skipped(self):
        self.put("a.jpg", jpg())
        for n in (".hidden/a.jpg", ".b.jpg", "My.photoslibrary/a.jpg", "text.txt"):
            self.put(n, jpg())
        self.put("out/2020/a.jpg", jpg())
        if os.name == "nt":
            import ctypes
            ctypes.windll.kernel32.SetFileAttributesW(self.put("h.jpg", jpg()), 2)
        plan = self.plan(target=os.path.join(self.source, "out"))
        self.assertEqual(list(self.goals(plan)), ["a.jpg"])
        self.assertEqual((self.scanned["others"], self.scanned["packages"]), (1, 1))

    def test_source_inside_target(self):
        self.put("a.jpg", jpg("2021:03:05 10:00:00"))
        self.put("2021/b.jpg", jpg("2021:03:05 10:00:00", b"b"))
        self.target, self.source = self.source, os.path.join(self.source, "2021")
        self.assertEqual(self.goals(self.plan(layout="year/month")), {"b.jpg": "2021/03/b.jpg"})
        self.assertEqual(self.goals(self.plan(layout="year")), {})      # already there

    def test_bad_folders(self):
        for a, b in ((self.source, self.source), (self.source, os.path.join(self.source, "..", "in")), ("", self.target), (self.source, "x"), (self.source, "")):
            self.assertRaises(Problem, engine.check_folders, a, b)
        if os.name == "nt":
            for a in ("C:\\", os.environ["SystemRoot"], os.environ["ProgramFiles"]):
                self.assertRaises(Problem, engine.check_folders, a, self.target)
            self.assertRaises(Problem, engine.check_folders, self.source, os.path.join(os.environ["SystemRoot"], "x"))


class Run(Case):
    def fill(self):
        for i in range(1, 13):
            self.put(f"a/IMG_{i:04}.jpg", jpg(f"2021:{i:02}:05 10:00:00", bytes([i])))
        self.put("a/IMG_0001.mov", b"live")
        self.put("b/" + "deep folder with a long name/" * 9 + "x.jpg", jpg())
        self.put("b/copy.jpg", jpg("2021:01:05 10:00:00", b"\1"))
        self.put("b/note.txt", b"note")
        return self.tree()

    def test_move_and_undo(self):
        before = self.fill()
        plan, r = self.sort()
        after = self.tree(self.target)
        self.assertEqual((r["done"], r["failed"], r["wrong"], r["stopped"]), (15, [], [], None))
        self.assertEqual(self.content(before), self.content(after | self.tree()))
        self.assertEqual(set(after), {m["to"] for m in plan["moves"]})
        self.assertEqual(set(self.tree()), {"b/note.txt"})
        h = engine.history(self.target)
        self.assertEqual((h[0]["count"], h[0]["undo"], h[0]["finished"]), (15, True, "finished"))
        u = engine.undo(self.target, h[0]["run"], Job())
        self.assertEqual((u["undone"], u["failed"]), (15, []))
        self.assertEqual(self.tree(), before)
        self.assertEqual(os.listdir(self.target), [engine.REPORTS])
        self.assertFalse(engine.history(self.target)[0]["undo"])
        self.assertEqual(engine.undo(self.target, h[0]["run"], Job())["undone"], 0)

    def test_copy_leaves_the_originals(self):
        before = self.fill()
        plan, r = self.sort(copy=True)
        self.assertEqual(self.tree(), before)
        self.assertEqual((r["done"], r["failed"], r["wrong"]), (14, [], []))      # the duplicate is not copied
        self.assertTrue(set(self.tree(self.target).values()) < set(before.values()) | {0})
        self.assertRaises(Problem, engine.undo, self.target, r["run"], Job())
        _, r = self.sort(copy=True)
        self.assertEqual(r["done"], 0, "a second run has nothing to do")

    def test_other_drive(self):
        before = self.fill()
        os.chmod(engine.join(self.source, "a/IMG_0003.jpg"), 0o444)
        with self.other_drive(), mock.patch.object(engine, "copy_checked", wraps=engine.copy_checked) as c:
            _, r = self.sort()
            self.assertEqual((r["done"], r["failed"], r["wrong"], c.call_count), (15, [], [], 15))
            self.assertEqual(set(self.tree()), {"b/note.txt"})
            self.assertEqual(self.content(before), self.content(self.tree(self.target) | self.tree()))
            u = engine.undo(self.target, r["run"], Job())
        self.assertEqual((u["undone"], u["failed"], self.tree()), (15, [], before))

    @unittest.skipUnless(os.name == "nt", "Windows only")
    def test_other_drive_keeps_the_creation_date(self):
        p = self.put("a.jpg", jpg("2021:03:05 10:00:00"))
        created = os.stat(p).st_birthtime_ns
        time.sleep(0.05)
        with self.other_drive():
            plan, _ = self.sort()
        copied = os.stat(engine.join(self.target, plan["moves"][0]["to"])).st_birthtime_ns
        self.assertLess(abs(copied - created), 20 * 10**6)      # exFAT knows only hundredths of a second

    def test_undo_restores_the_exact_change_date(self):
        before = self.fill()
        plan, r = self.sort()
        real = engine.transfer

        def transfer(a, b, job):
            real(a, b, job)
            os.utime(b, ns=(10**18, os.stat(b).st_mtime_ns + 10**9))       # what a drive that rounds does
        with mock.patch.object(engine, "transfer", transfer):
            engine.undo(self.target, r["run"], Job())
        self.assertEqual(self.tree(), before)

    def test_other_drive_damaged_copy_keeps_the_original(self):
        before = self.fill()
        with self.other_drive(), mock.patch.object(engine, "digest", return_value=b"wrong"):
            _, r = self.sort(duplicates=False)
        self.assertEqual((r["done"], {f["why"] for f in r["failed"]}, self.tree(), self.tree(self.target)), (0, {"error"}, before, {}))

    def test_other_drive_original_cannot_be_removed(self):
        before = self.fill()
        real = os.remove

        def remove(p):
            if p.startswith(engine.long(self.source)):
                raise PermissionError(13, "in use", p)
            real(p)
        with self.other_drive(), mock.patch.object(engine.os, "remove", remove):
            _, r = self.sort()
        self.assertEqual((r["done"], {f["why"] for f in r["failed"]}, self.tree(), self.tree(self.target)), (0, {"locked"}, before, {}))

    def test_disk_full(self):
        before = self.fill()
        os.mkdir(self.target)
        with self.other_drive(), mock.patch.object(engine.shutil, "disk_usage", return_value=mock.Mock(free=1000)):
            plan = self.plan()
            self.assertRaises(Problem, engine.run, plan, self.s, Job())
        with self.other_drive(), mock.patch.object(engine.shutil, "copystat", side_effect=OSError(28, "full")):
            _, r = self.sort()
        self.assertEqual((r["stopped"], r["done"], self.tree(), self.tree(self.target)), ("disk_full", 0, before, {}))

    def test_never_overwrites(self):
        self.fill()
        plan = self.plan()
        goal = next(m["to"] for m in plan["moves"] if m["from"] == "a/IMG_0004.jpg")
        self.put(goal, b"new since the preview", self.target)
        for fake in (False, True):
            with self.other_drive() if fake else mock.MagicMock():
                r = engine.run(plan, self.s, Job())
                with open(engine.join(self.target, goal), "rb") as h:
                    self.assertEqual(h.read(), b"new since the preview")
                self.assertEqual((r["done"], r["failed"], r["wrong"]), (14, [{"path": "a/IMG_0004.jpg", "why": "name_taken"}], []))
                u = engine.undo(self.target, r["run"], Job())
                self.assertEqual((u["undone"], u["failed"]), (14, []))

    def test_changed_missing_locked(self):
        self.fill()
        plan = self.plan()
        self.put("a/IMG_0001.jpg", b"other")
        os.remove(engine.join(self.source, "a/IMG_0002.jpg"))
        real, tries = os.rename, []

        def rename(a, b):
            if "IMG_0003" in a or "IMG_0004" in a and not tries.count(a):
                tries.append(a)
                raise PermissionError(13, "locked", a)
            real(a, b)
        with mock.patch.object(engine.os, "rename", rename):
            r = engine.run(plan, self.s, Job())
        self.assertEqual({f["path"][6:10]: f["why"] for f in r["failed"]}, {"0001": "changed", "0002": "missing", "0003": "locked"})
        self.assertEqual((r["done"], r["wrong"], len(tries)), (12, [], 4))

    @unittest.skipUnless(os.name == "nt", "Windows only")
    def test_really_locked(self):
        self.fill()
        plan = self.plan()
        import ctypes
        k = ctypes.windll.kernel32
        k.CreateFileW.restype = ctypes.c_void_p
        h = k.CreateFileW(engine.join(self.source, "a/IMG_0005.jpg"), 0x80000000, 1, None, 3, 0, None)
        try:
            r = engine.run(plan, self.s, Job())
        finally:
            k.CloseHandle(ctypes.c_void_p(h))
        self.assertEqual((r["done"], r["failed"]), (14, [{"path": "a/IMG_0005.jpg", "why": "locked"}]))

    def test_cancel_and_undo(self):
        for fake in (False, True):
            before = self.fill()
            job = Job()
            step = job.step

            def stop(n=1, current=""):
                job.cancelled = job.phase == "move" and job.done == 5
                step(n, current)
            plan = self.plan()
            job.step = stop
            with self.other_drive() if fake else mock.MagicMock():
                r = engine.run(plan, self.s, job)
                self.assertEqual((r["stopped"], r["done"], r["open"], r["wrong"]), ("cancelled", 6, 9, []))
                self.assertEqual(engine.undo(self.target, r["run"], Job())["undone"], 6)
            self.assertEqual(self.tree(), before)

    def test_crash_at_every_point(self):
        """Stops at every journal line, before and after it is written, and undoes everything."""
        before = self.fill()

        class Crash(BaseException):
            pass
        for fake in (False, True):
            for late in (False, True):
                for n in range(0, 40, 3 if fake else 1):
                    real, count = engine.Journal.write, [0]

                    def write(j, *lines, safe=False):
                        count[0] += 1
                        if late:
                            real(j, *lines, safe=safe)
                        if count[0] > n + 1:
                            j.close()
                            raise Crash
                        if not late:
                            real(j, *lines, safe=safe)
                    with self.other_drive() if fake else mock.MagicMock():
                        plan = self.plan()
                        with mock.patch.object(engine.Journal, "write", write):
                            try:
                                engine.run(plan, self.s, Job())
                                self.fail("no crash")
                            except Crash:
                                pass
                        run = engine.history(self.target)[0]
                        self.assertIsNone(run["finished"])
                        u = engine.undo(self.target, run["run"], Job())
                    self.assertEqual((u["failed"], self.tree()), ([], before), (fake, late, n))
                    shutil.rmtree(engine.long(self.target))

    def test_crash_between_copy_and_removal(self):
        before = self.fill()

        class Crash(BaseException):
            pass
        with self.other_drive():
            plan = self.plan()
            with mock.patch.object(engine.os, "remove", side_effect=Crash):
                self.assertRaises(Crash, engine.run, plan, self.s, Job())
            u = engine.undo(self.target, engine.history(self.target)[0]["run"], Job())
        self.assertEqual(([f["why"] for f in u["failed"]], self.tree()), (["both"], before))

    def test_power_cut_before_the_copy_got_its_name(self):
        """The original is gone and the checked copy still has its temporary name: undo must find it."""
        before = self.fill()
        plan, r = self.sort()
        journal = engine.join(self.target, f"{engine.REPORTS}/{r['run']}/journal.jsonl")
        with open(journal, encoding="utf-8") as h:
            lines = h.read().splitlines()
        last = json.loads(next(x for x in reversed(lines) if x.startswith('{"do"')))["do"]
        lines = lines[:lines.index(json.dumps({"do": last})) + 1]
        with open(journal, "wb") as h:                  # ends in the middle of a letter
            h.write("\n".join(lines).encode() + b'\n{"folder": "2021/03 M\xc3')
        b = engine.join(self.target, plan["moves"][last]["to"])
        os.rename(b, b + engine.PART)
        run = engine.history(self.target)[0]
        u = engine.undo(self.target, run["run"], Job())
        self.assertEqual((u["undone"], u["failed"], self.tree()), (15, [], before))
        u = engine.undo(self.target, run["run"], Job())
        self.assertEqual((u["undone"], u["failed"]), (0, []), "every line of the first undo must be readable")

    def test_drive_disappears_between_two_files(self):
        gone = os.path.join("Q:\\" if os.name == "nt" else "/", "gone", "x")
        with mock.patch.object(engine.os.path, "isdir", return_value=False):
            self.assertRaises(OSError, engine.make_folder, gone, self.target, mock.Mock())
            self.assertRaises(Problem, engine.existing, gone)

    def test_two_drives_that_look_like_one(self):
        import errno
        before = self.fill()
        real = os.rename

        def rename(a, b):
            if not a.endswith(engine.PART):
                raise OSError(errno.EXDEV, "other drive")
            real(a, b)
        with mock.patch.object(engine.os, "rename", rename):
            _, r = self.sort()
            self.assertEqual((r["done"], r["failed"], r["wrong"]), (15, [], []))
            self.assertEqual(engine.undo(self.target, r["run"], Job())["undone"], 15)
        self.assertEqual(self.tree(), before)

    def test_journal_cannot_be_written(self):
        """The drive is full after a file was moved: stop, and undo still knows everything."""
        before = self.fill()
        for word, done in (("do", 3), ("done", 4)):
            real = engine.Journal.write

            def write(j, *lines, safe=False):
                if lines[0].get(word) == 3:
                    raise OSError(28, "full")
                real(j, *lines, safe=safe)
            plan = self.plan()
            with mock.patch.object(engine.Journal, "write", write):
                r = engine.run(plan, self.s, Job())
            self.assertEqual((r["stopped"], r["done"], r["wrong"]), ("disk_full", done, []))
            self.assertEqual(engine.undo(self.target, r["run"], Job())["undone"], done)
            self.assertEqual(self.tree(), before)

    def test_cleaning_up_fails_too(self):
        """The first error counts, not the one while removing the unfinished copy."""
        self.fill()
        with self.other_drive(), mock.patch.object(engine.shutil, "copystat", side_effect=OSError(28, "full")), \
                mock.patch.object(engine, "discard", side_effect=PermissionError(13, "x")):
            _, r = self.sort()
        self.assertEqual((r["stopped"], r["done"]), ("disk_full", 0))

    def test_undo_respects_later_changes(self):
        self.fill()
        plan, r = self.sort()
        goals = self.goals(plan)
        self.put(goals["a/IMG_0005.jpg"], b"edited", self.target)
        os.remove(engine.join(self.target, goals["a/IMG_0006.jpg"]))
        self.put("a/IMG_0007.jpg", b"new file at the old place")
        u = engine.undo(self.target, r["run"], Job())
        self.assertEqual({f["path"][-6:-4]: f["why"] for f in u["failed"]}, {"05": "changed", "06": "missing", "07": "name_taken"})
        self.assertEqual(u["undone"], 12)
        with open(engine.join(self.source, "a/IMG_0007.jpg"), "rb") as h:
            self.assertEqual(h.read(), b"new file at the old place")

    def test_drive_gone(self):
        self.fill()
        plan = self.plan()
        real = engine.transfer

        def transfer(a, b, job):
            real(a, b, job)
            os.rename(self.source, self.source + "x")
        with mock.patch.object(engine, "transfer", transfer):
            r = engine.run(plan, self.s, Job())
        self.assertEqual((r["stopped"], r["done"]), ("drive_gone", 1))
        os.rename(self.source + "x", self.source)

    def test_final_check_finds_damage(self):
        self.fill()
        real = engine.transfer

        def transfer(a, b, job):
            real(a, b, job)
            if "IMG_0008" in a:
                os.truncate(b, 3)
        with mock.patch.object(engine, "transfer", transfer):
            _, r = self.sort()
        self.assertEqual(r["wrong"], ["a/IMG_0008.jpg"])

    def test_undo_bad_names(self):
        for n in ("", "..", "../x", "nothing"):
            self.assertRaises(Problem, engine.undo, self.target, n, Job())

    def test_summary_is_json(self):
        self.fill()
        s = json.loads(json.dumps(engine.summary(self.plan(), self.scanned)))
        self.assertEqual((s["total"], s["counts"], s["others"]), (15, {"dated": 13, "undated": 1, "duplicate": 1}, 1))
        self.assertEqual(sum(v["certain"] + v["estimated"] for v in s["months"].values()), 13)
        self.assertEqual(engine.listing(self.plan(), "2021-01")["total"], 2)


class Testdata(unittest.TestCase):
    def test_same_answers_as_expected(self):
        """The whole chain on the artificial collection: scan, plan, move, undo."""
        import subprocess
        with tempfile.TemporaryDirectory() as t:
            source = os.path.join(t, "data")
            subprocess.run([sys.executable, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "testdata", "make_testdata.py"), source],
                           check=True, stdout=subprocess.DEVNULL)
            with open(os.path.join(source, "expected.json"), encoding="utf-8") as h:
                expected = json.load(h)
            s = Settings(source, os.path.join(t, "out"), layout="year/year-month", duplicates=False)
            plan = engine.make_plan(engine.scan(s.source, s.target, Job()), s, Job())
            goals = {m["from"]: m for m in plan["moves"]}
            for p, (origin, month) in expected["answers"].items():
                m = goals[p]
                if m["source"] != "pair":
                    self.assertEqual((p, m["date"] and m["date"][:7], m["source"]), (p, month, origin))
            r = engine.run(plan, s, Job())
            self.assertEqual((r["done"], r["failed"], r["wrong"]), (len(plan["moves"]), [], []))
            self.assertEqual(engine.undo(s.target, r["run"], Job())["undone"], r["done"])


if __name__ == "__main__":
    unittest.main()
