"""Checks autodate.py against the traps from testdata. Run: python test_autodate.py"""
import datetime as dt
import json
import os
import subprocess
import sys
import tempfile
import unittest

import autodate

HERE = os.path.dirname(os.path.abspath(__file__))
NOW = dt.datetime(2026, 12, 23)


class Traps(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with tempfile.TemporaryDirectory() as t:
            target = os.path.join(t, "data")
            subprocess.run([sys.executable, os.path.join(HERE, "..", "testdata", "make_testdata.py"), target], check=True,
                           stdout=subprocess.DEVNULL)
            with open(os.path.join(target, "expected.json"), encoding="utf-8") as h:
                cls.data = json.load(h)
        cls.choices, cls.warnings = autodate.decide(cls.data["files"], NOW)

    def test_answers(self):
        for path, (source, month) in self.data["answers"].items():
            with self.subTest(path):
                c = self.choices[path]
                self.assertEqual((c.source, c.date and f"{c.date:%Y-%m}"), (source, month))

    def test_warnings(self):
        self.assertEqual({k: list(v) for k, v in self.warnings.items()}, {k: [v] for k, v in self.data["warnings"].items()})

    def test_capture_date_always_wins(self):
        for path, f in self.data["files"].items():
            first = next((d for s, d in f["dates"] if s in autodate.CAPTURE), None)
            if first:
                self.assertEqual((self.choices[path].date, self.choices[path].level), (autodate.parse(first), "certain"), path)

    def test_levels(self):
        def level(name):
            return self.choices["reader/" + name].level
        self.assertEqual(level("IMG-20220819-WA0000.jpg"), "estimated")
        self.assertEqual(level("20220619_144208.jpg"), "certain")
        self.assertEqual(level("only plain datetime.jpg"), "unknown")
        self.assertEqual(level("IMG_0684.JPG"), "unknown")

    def test_impossible_dates(self):
        f = {"a/x.jpg": {"modified": "2023-05-12T20:00:00Z", "model": None, "dates": [["exif_original", d]]}
             for d in ("2093-01-01T10:00:00",)}
        self.assertEqual(autodate.decide(f, NOW)[0]["a/x.jpg"].level, "unknown")
        for d in ("1601-01-01T00:00:00Z", "1969-12-31T10:00:00Z", "5000-01-01T00:00:00Z", "9999-12-31T23:59:59Z", "0001-01-01T00:00:00Z"):
            f["a/x.jpg"].update(modified=d, dates=[["video_header", d]])
            self.assertEqual(autodate.decide(f, NOW)[0]["a/x.jpg"].level, "unknown", d)
        f["a/x.jpg"]["dates"] = [["exif_original", "2000-01-01T00:00:00"], ["name", "2021-05-03T00:00:00"]]
        self.assertEqual(autodate.decide(f, NOW)[0]["a/x.jpg"].source, "name")


if __name__ == "__main__":
    unittest.main()
