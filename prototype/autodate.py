"""Prototype of the automatic mode: decides which date of a file can be trusted. Later ported to Rust.

Input per file (as in expected.json): path, modified (UTC), model, dates [(source, text)].
Result per file: Choice(date, source, level). Warnings per folder. No file is opened here.
"""
import bisect
import collections
import datetime as dt
import re
from dataclasses import dataclass

DAY = dt.timedelta(days=1)
CAPTURE = ("exif_original", "exif_digitized", "video_apple", "avi_header", "avchd")
CLOCK = CAPTURE + ("video_header",)         # set by the clock of the camera
NAMES = ("name", "name_unix", "name_messenger")
VIDEO = (".mov", ".mp4", ".m4v", ".3gp", ".avi", ".mkv")

# Limits. Start values, checked against the traps in testdata.
FIRST_YEAR = 1990
TRUST_MIN_FILES = 20            # files with a capture date needed to judge the change date
TRUST_SHARE = 0.95              # share whose change date is the capture day (one day of tolerance)
TRUST_MIN_DAYS = 3              # different capture days needed
SERIES_MIN = 5                  # photos a device needs in the folder before its numbers count
NEIGHBOUR_MAX_DAYS = 62         # largest time between the two neighbours
CONVERTED_MIN = 5               # videos on one conversion day
CONVERTED_SHARE = 0.5           # share of them that contradicts the numbers
CONFIRM_NUMBERS = 20            # a photo this close in number, taken the same day, confirms the header of a video
CLOCK_JUMP_DAYS = 30            # date falls back although the number rises
CLOCK_START_DAYS = 3            # and lands on the first days of a year, where cameras start after a reset


@dataclass
class Choice:
    date: object = None
    source: str = None
    level: str = "unknown"      # certain, estimated, unknown
    was: object = None          # date in the file, if the user corrected the clock of the camera


def parse(text):
    """Local time as shown on the device. UTC values are converted to the time zone of this computer."""
    d = dt.datetime.fromisoformat(text.replace("Z", "+00:00"))
    if d.tzinfo and text.endswith("Z"):
        try:
            d = d.astimezone()
        except (OSError, OverflowError, ValueError):
            pass                    # Windows knows no time zone before 1970 and after 3000, such dates are not used anyway
    return d.replace(tzinfo=None)


def plausible(d, now):
    return d.year >= FIRST_YEAR and d <= now + DAY and d.date() != dt.date(2000, 1, 1)


def number_of(path):
    # 100_0123: some cameras put the number of their folder in front
    m = re.match(r"(\D*?|\d{3}_)(\d{3,5})(?:[-_ ]?\(?\d\)?)?$", path.rsplit("/", 1)[-1].rsplit(".", 1)[0])
    return (m[1].lower(), int(m[2])) if m else None


def is_video(path):
    return path.lower().endswith(VIDEO)


class Folder:
    def __init__(self, files, now, shifts=None):
        """shifts: {camera model or "": timedelta}, how far the clock of that camera was behind."""
        self.files, self.warnings = files, {}
        self.before = {}                    # {path: {corrected date: date in the file}}
        self.dates = {p: list(self.usable(p, now, shifts or {})) for p in files}
        self.modified = {p: parse(f["modified"]) for p, f in files.items()}
        self.capture = {p: next((x for x in v if x[0] in CAPTURE), None) for p, v in self.dates.items()}
        self.series = self.build_series()
        self.converted = self.find_converted()
        self.trust_modified = self.check_modified()
        self.check_clock()

    def usable(self, path, now, shifts):
        shift = shifts.get(self.files[path]["model"] or "")
        for s, t in self.files[path]["dates"]:
            d = parse(t)
            if shift and s in CLOCK:
                try:
                    new = d + shift
                except OverflowError:
                    continue
                if FIRST_YEAR <= new.year and new <= now + DAY:
                    self.before.setdefault(path, {})[new] = d
                    yield s, new
            elif plausible(d, now):
                yield s, d

    def cameras(self):
        """{model or "": dates in the files, without any correction}"""
        result = collections.defaultdict(list)
        for f in self.files.values():
            t = next((t for s, t in f["dates"] if s in CLOCK), None)
            if t:
                result[f["model"] or ""].append(parse(t))
        return result

    def build_series(self):
        """Photos and videos with a certain date, per name prefix and device, ordered by number."""
        s = collections.defaultdict(list)
        for p, c in self.capture.items():
            n = number_of(p)
            if c and n:
                s[n[0], self.files[p]["model"]].append((n[1], c[1]))
        return {k: sorted(v) for k, v in s.items() if len(v) >= SERIES_MIN}

    def neighbours(self, path):
        """[(number before, date), (number after, date)] for every device whose numbers enclose the file."""
        n = number_of(path)
        result = []
        for (prefix, _), v in self.series.items():
            if not n or prefix != n[0]:
                continue
            i = bisect.bisect_left(v, (n[1], dt.datetime.min))
            j = bisect.bisect_right(v, (n[1], dt.datetime.max))
            if i > 0 and j < len(v) and v[i - 1][1] <= v[j][1] + DAY:
                result.append((v[i - 1], v[j]))
        return result

    def from_neighbours(self, path):
        found = {}
        n = number_of(path)
        for before, after in self.neighbours(path):
            if after[1] - before[1] > NEIGHBOUR_MAX_DAYS * DAY:
                return None
            near = before if n[1] - before[0] <= after[0] - n[1] else after
            found[near[1].year, near[1].month] = near[1]
        return next(iter(found.values())) if len(found) == 1 else None      # devices disagree: do not guess

    def confirmed(self, path, date):
        """Some photo with almost the same number was taken that day, even if its device has only a few photos here."""
        n = number_of(path)
        return any(c and (m := number_of(p)) and m[0] == n[0] and abs(m[1] - n[1]) <= CONFIRM_NUMBERS and abs(c[1] - date) <= DAY
                   for p, c in self.capture.items()) if n else False

    def find_converted(self):
        """Videos whose header only holds the day of conversion."""
        v = sorted((d, p) for p, x in self.dates.items() if is_video(p) and not self.capture[p]
                   for s, d in x if s == "video_header")
        groups, result = [], set()
        for d, p in v:
            if groups and d - groups[-1][-1][0] <= DAY:
                groups[-1].append((d, p))
            else:
                groups.append([(d, p)])
        for g in groups:
            checked = wrong = 0
            for d, p in g:
                near = self.neighbours(p)
                if near and not self.confirmed(p, d):
                    checked += 1
                    wrong += not any(a[1] - DAY <= d <= b[1] + DAY for a, b in near)
            if checked >= CONVERTED_MIN and wrong / checked > CONVERTED_SHARE:
                result |= {p for d, p in g if not self.confirmed(p, d)}
        if result:
            self.warnings["converted_videos"] = len(result)
        return result

    def check_modified(self):
        """The change date may be used only if it is right for the files whose capture date is known."""
        known = [(c[1], self.modified[p]) for p, c in self.capture.items() if c]
        if len(known) < TRUST_MIN_FILES or len({a.date() for a, _ in known}) < TRUST_MIN_DAYS:
            return False
        return sum(abs(a.date() - b.date()) <= DAY for a, b in known) / len(known) >= TRUST_SHARE

    def check_clock(self):
        for (_, model), v in self.series.items():
            for (a, da), (b, db) in zip(v, v[1:]):
                # Without the start date it is only a new numbering, for example after 9999 or on a new phone.
                if model and a < b and da - db > CLOCK_JUMP_DAYS * DAY and db.timetuple().tm_yday <= CLOCK_START_DAYS:
                    self.warnings["camera_clock"] = self.warnings.get("camera_clock", 0) + 1

    def check_name(self, name):
        """A year in the folder name that no photo has: wrong clock or wrong name."""
        named = {int(y) for y in re.findall(r"(?<!\d)(?:19|20)\d\d(?!\d)", name)}
        years = {c[1].year for c in self.capture.values() if c}
        if named and years and not named & years:
            self.warnings["folder_year"] = min(named)

    def choose(self, path, now):
        if self.capture[path]:
            return Choice(self.capture[path][1], self.capture[path][0], "certain")
        dates = dict(reversed(self.dates[path]))
        if "video_header" in dates and path not in self.converted:
            return Choice(dates["video_header"], "video_header", "certain")
        for s in NAMES:
            if s in dates:
                return Choice(dates[s], s, "estimated" if s == "name_messenger" else "certain")
        if self.trust_modified and plausible(self.modified[path], now):
            return Choice(self.modified[path], "modified", "estimated")
        near = self.from_neighbours(path)
        if near:
            return Choice(near, "neighbours", "estimated")
        return Choice()


def decide(files, now=None):
    """files: {path: {"modified", "model", "dates"}}. Returns ({path: Choice}, {folder: {warning: count}})."""
    now = now or dt.datetime.now()
    folders = collections.defaultdict(dict)
    for p, f in files.items():
        folders[p.rpartition("/")[0]][p] = f
    choices, warnings = {}, {}
    for name, content in folders.items():
        folder = Folder(content, now)
        folder.check_name(name.rpartition("/")[2])
        choices.update((p, folder.choose(p, now)) for p in content)
        if folder.warnings:
            warnings[name] = folder.warnings
    return choices, warnings
