"""Checks reader.py against every file from testdata. Run: python test_reader.py"""
import json
import os
import subprocess
import sys
import tempfile
import unittest

import reader

HERE = os.path.dirname(os.path.abspath(__file__))


class Reader(unittest.TestCase):
    def test_all_files(self):
        with tempfile.TemporaryDirectory() as t:
            target = os.path.join(t, "data")
            subprocess.run([sys.executable, os.path.join(HERE, "..", "testdata", "make_testdata.py"), target], check=True,
                           stdout=subprocess.DEVNULL)
            with open(os.path.join(target, "expected.json"), encoding="utf-8") as h:
                files = json.load(h)["files"]
            for path, f in files.items():
                with self.subTest(path):
                    model, dates = reader.read(os.path.join(target, *path.split("/")))
                    self.assertEqual((model, [list(d) for d in dates]), (f["model"], f["dates"]))

    def test_damaged_files_never_crash(self):
        with tempfile.TemporaryDirectory() as t:
            target = os.path.join(t, "data")
            subprocess.run([sys.executable, os.path.join(HERE, "..", "testdata", "make_testdata.py"), target], check=True,
                           stdout=subprocess.DEVNULL)
            folder = os.path.join(target, "reader")
            for n in sorted(os.listdir(folder)):
                with open(os.path.join(folder, n), "rb") as h:
                    content = h.read()
                for i in range(0, min(len(content), 400), 3):
                    for bad in (content[:i], content[:i] + b"\xff\xff\xff" + content[i + 3:], content[:i] + b"\0\0\0" + content[i + 3:]):
                        p = os.path.join(t, "bad" + os.path.splitext(n)[1])
                        with open(p, "wb") as h:
                            h.write(bad)
                        reader.read(p)

    def test_no_error_in_metadata_stops_the_search(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as t:
            p = os.path.join(t, "IMG_20220619_144208.jpg")
            with open(p, "wb") as h:
                h.write(b"x")
            for error in (OverflowError, RecursionError, KeyError, MemoryError):
                with mock.patch.object(reader, "photo", side_effect=error):
                    self.assertEqual(reader.read(p)[1], [("name", "2022-06-19T14:42:08")])
            with mock.patch.object(reader, "photo", side_effect=PermissionError):
                self.assertRaises(OSError, reader.read, p)


if __name__ == "__main__":
    unittest.main()
