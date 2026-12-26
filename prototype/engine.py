"""Shutteryear without user interface: scan a folder, plan, move or copy, verify, undo.

Rules: nothing is overwritten, no plan changes a file, every move is written to the journal before it happens.
An original is removed in one place only (transfer), after its copy on the other drive had the same SHA-256.
"""
import collections
import csv
import datetime as dt
import errno
import hashlib
import json
import os
import re
import shutil
import stat
import sys
import time
import unicodedata
from dataclasses import dataclass, field

import autodate
import reader

VERSION = "0.1"
REPORTS = "Shutteryear reports"
PART = ".shutteryear-part"
GROUPS = {"capture": autodate.CAPTURE, "video_header": ("video_header",), "name": ("name", "name_unix"),
          "messenger": ("name_messenger",), "neighbours": (), "modified": (), "created": ()}
ESTIMATED = {"messenger", "neighbours", "modified", "created"}
SPECIAL = {"en": ("Undated", "Duplicates"), "de": ("Ohne Datum", "Duplikate")}
MONTHS = {"en": "January February March April May June July August September October November December".split(),
          "de": "Januar Februar März April Mai Juni Juli August September Oktober November Dezember".split()}
LAYOUTS = ("year/month name", "year/month", "year/year-month", "year")
PACKAGES = (".photoslibrary", ".aplibrary", ".migratedphotolibrary", ".lrdata", ".lrlibrary", ".app", ".fcpbundle", ".imovielibrary")
HIDDEN = 0x2 | 0x4                  # Windows attributes hidden, system
CLOUD = 0x1000 | 0x40000 | 0x400000  # content is not on this computer, reading would download it
MAC_HIDDEN, MAC_CLOUD = 0x8000, 0x40000000      # the same for macOS
BLOCK = 1 << 20
RANK = {"certain": 0, "estimated": 1, "unknown": 2}
RETRY_WAIT = 2                      # seconds before locked files are tried again


class Problem(Exception):
    """Something the user has to change. code is translated by the interface."""
    def __init__(self, code, **values):
        super().__init__(code)
        self.code, self.values = code, values


class Cancelled(Exception):
    pass


class Job:
    """Progress and cancel switch, shared with the interface."""
    def __init__(self):
        self.phase, self.done, self.total, self.current, self.cancelled = "", 0, 0, "", False

    def start(self, phase, total=0):
        self.phase, self.done, self.total, self.current = phase, 0, total, ""

    def step(self, n=1, current=""):
        self.done += n
        self.current = current or self.current
        self.check()

    def check(self):
        if self.cancelled:
            raise Cancelled


@dataclass
class Settings:
    source: str
    target: str
    mode: str = "auto"              # auto, certain, custom
    order: list = field(default_factory=list)       # custom: names from GROUPS, first match wins
    overrides: dict = field(default_factory=dict)   # folder -> name from GROUPS, "undated" or "leave"
    shifts: dict = field(default_factory=dict)      # folder -> {camera model or "": minutes to add to its dates}
    keep: list = field(default_factory=list)        # folders that stay together, with everything in them
    layout: str = LAYOUTS[0]
    copy: bool = False
    duplicates: bool = True
    language: str = "en"


# ------------------------------------------------------------------ paths

def long(path):
    """Windows: allows more than 260 characters."""
    path = os.path.abspath(path)
    if os.name != "nt" or path.startswith("\\\\?\\"):
        return path
    return "\\\\?\\UNC" + path[1:] if path.startswith("\\\\") else "\\\\?\\" + path


def join(root, rel):
    return long(os.path.join(root, *rel.split("/")))


def key(name):
    """Names that at least one file system treats as the same."""
    return unicodedata.normalize("NFC", name).casefold()


def identity(path):
    try:
        s = os.stat(long(path))
    except OSError:
        return None
    return (s.st_dev, s.st_ino) if s.st_ino else None


def below(path, folder):
    """Path relative to the folder, "" if it is the folder itself, None if it is outside.

    Compares the folders on the disk, not only their names: Pictures and pictures are the same folder on most Macs."""
    path, folder = os.path.realpath(path), os.path.realpath(folder)
    wanted, names = identity(folder), []
    while os.path.normcase(path) != os.path.normcase(folder) and (not wanted or identity(path) != wanted):
        path, name = os.path.split(path)
        if not name:
            return None
        names.append(name)
    return "/".join(reversed(names))


def inside(path, folder):
    return below(path, folder) is not None


def same(a, b):
    return below(a, b) == ""


def hidden(name, s):
    """Hidden files and folders, also the recycle bin of every system."""
    return name.startswith(".") or getattr(s, "st_file_attributes", 0) & HIDDEN or getattr(s, "st_flags", 0) & MAC_HIDDEN


def in_cloud(s):
    return getattr(s, "st_file_attributes", 0) & CLOUD or getattr(s, "st_flags", 0) & MAC_CLOUD


def check_folders(source, target):
    if not source or not os.path.isdir(source):
        raise Problem("source_missing")
    if not target or not os.path.isabs(target):
        raise Problem("target_missing")
    if same(source, target):
        raise Problem("same_folder")
    anchor = os.path.splitdrive(os.path.abspath(target))[0] + os.sep
    if not os.path.isdir(anchor):
        raise Problem("target_missing")
    if os.path.exists(target) and not os.path.isdir(target):
        raise Problem("target_missing")
    system = [os.environ.get(n) for n in ("SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData")]
    if os.name != "nt":             # on a Mac /var also holds the temporary folders of the user
        system = ["/usr", "/etc", "/System", "/Library", "/Applications", "/bin"] + ["/var"] * (sys.platform != "darwin")
    system = [s for s in system if s and os.path.isdir(s)]
    for s in system:
        if inside(source, s) or inside(s, source) or inside(target, s):
            raise Problem("system_folder")


# ------------------------------------------------------------------ scan

def utc(ns):
    return (dt.datetime(1970, 1, 1) + dt.timedelta(microseconds=ns // 1000)).isoformat() + "Z"


def scan(source, target, job):
    """Reads names, sizes and dates. Result: {"files": {path: info}, "others", "cloud", "packages", "unreadable"}."""
    job.start("search")
    skip = below(target, source)
    result = {"files": {}, "others": 0, "cloud": 0, "packages": 0, "unreadable": []}
    found, stack = {}, [""]
    while stack:
        folder = stack.pop()
        try:
            entries = sorted(os.scandir(join(source, folder) if folder else long(source)), key=lambda e: e.name)
        except OSError:
            result["unreadable"].append(folder)
            continue
        for e in entries:
            rel = folder + "/" + e.name if folder else e.name
            job.check()
            try:
                s = e.stat(follow_symlinks=False)
                if e.is_symlink() or e.is_junction() or hidden(e.name, s):
                    continue
                if e.is_dir(follow_symlinks=False):
                    if e.name.lower().endswith(PACKAGES):
                        result["packages"] += 1
                    elif skip is None or key(rel) != key(skip) or not same(e.path, target):
                        stack.append(rel)
                    continue
            except OSError:
                result["unreadable"].append(rel)
                continue
            ext = os.path.splitext(e.name)[1].lower()
            if ext not in reader.PHOTO | reader.VIDEO | reader.SIDECAR:
                result["others"] += e.is_file(follow_symlinks=False)
            elif in_cloud(s):
                result["cloud"] += 1
            else:
                birth = getattr(s, "st_birthtime_ns", None)
                found[rel] = {"size": s.st_size, "mtime": s.st_mtime_ns, "modified": utc(s.st_mtime_ns),
                              "created": utc(birth) if birth else None, "model": None, "dates": []}
                job.step(0, rel)
                job.total = len(found)
    job.start("read", len(found))
    for rel in sorted(found):
        try:
            if os.path.splitext(rel)[1].lower() not in reader.SIDECAR:
                found[rel]["model"], found[rel]["dates"] = reader.read(join(source, rel))
            result["files"][rel] = found[rel]
        except OSError:
            result["unreadable"].append(rel)
        job.step(1, rel)
    return result


# ------------------------------------------------------------------ plan

def group_date(folder, path, group, now):
    if group == "neighbours":
        return folder.from_neighbours(path)
    if group == "modified":
        d = folder.modified[path]
    elif group == "created":
        d = autodate.parse(folder.files[path]["created"]) if folder.files[path].get("created") else None
    else:
        return next((d for s, d in folder.dates[path] if s in GROUPS[group]), None)
    return d if d and autodate.plausible(d, now) else None


def choose(folder, path, settings, override, now):
    c = pick_date(folder, path, settings, override, now)
    c.was = folder.before.get(path, {}).get(c.date)
    return c


def pick_date(folder, path, settings, override, now):
    if override == "undated":
        return autodate.Choice()
    if override in GROUPS and (d := group_date(folder, path, override, now)):
        return autodate.Choice(d, override, "estimated" if override in ESTIMATED else "certain")
    if settings.mode == "custom":
        for g in settings.order:
            if g in GROUPS and (d := group_date(folder, path, g, now)):
                return autodate.Choice(d, g, "estimated" if g in ESTIMATED else "certain")
        return autodate.Choice()
    c = folder.choose(path, now)
    return autodate.Choice() if settings.mode == "certain" and c.level != "certain" else c


def split(path):
    folder, _, name = path.rpartition("/")
    return folder, *os.path.splitext(name)


def name_parts(path):
    """Name and extension. The number for a taken name goes in between, also for IMG_1.CR2.xmp."""
    _, stem, ext = split(path)
    inner = os.path.splitext(stem)
    if ext.lower() in reader.SIDECAR and inner[1].lower() in reader.PHOTO | reader.VIDEO:
        return inner[0], inner[1] + ext
    return stem, ext


def build_units(files, choices, whole=lambda path: False):
    """Files that belong together: photo, its live video, RAW next to JPG, .aae and .xmp. Result: [(paths, choice)]."""
    def day(choice):
        return choice.was or choice.date        # a corrected clock must not separate a photo from its video
    groups, seen = collections.defaultdict(list), collections.Counter()
    names = {key(p) for p in files}
    for p in files:
        folder, stem, ext = split(p)
        if ext.lower() in reader.SIDECAR:
            stem = re.sub(r"(?i)^(IMG_)O(?=\d)", r"\1", stem)       # IMG_O1234.AAE belongs to IMG_1234
            if key(f"{folder}/{stem}" if folder else stem) in names:    # IMG_1.CR2.xmp
                stem = os.path.splitext(stem)[0]
        same_name = folder, key(split(p)[1] + ext)
        groups[folder, key(stem), seen[same_name]].append(p)        # a.jpg and A.jpg in one folder (Linux) are two photos
        seen[same_name] += 1
    units = []
    for members in groups.values():
        media = [p for p in members if split(p)[2].lower() not in reader.SIDECAR]
        if not media:
            if whole(members[0]):
                units.append((members, autodate.Choice()))
            continue                                                # a sidecar alone stays where it is
        media.sort(key=lambda p: (RANK[choices[p].level], split(p)[2].lower() in reader.VIDEO, p))
        first = choices[media[0]]
        apart = [p for p in media[1:] if choices[p].level == "certain" and abs(day(choices[p]) - day(first)) > autodate.DAY]
        units.append(([p for p in members if p not in apart], first))
        units += [([p], choices[p]) for p in apart]
    return units


def digest(path, job, small=False):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        if small:
            h.update(f.read(1 << 16))
            f.seek(-min(1 << 16, os.fstat(f.fileno()).st_size), 2)
            h.update(f.read())
        else:
            while b := f.read(BLOCK):
                h.update(b)
                job.check()
    return h.digest()


def same_content(path, goal, settings, job):
    """Is this file already in the folder where it should go?"""
    try:
        return digest(join(settings.source, path), job) == digest(join(settings.target, goal + "/" + path.rpartition("/")[2]), job)
    except OSError:
        return False


def visible(path):
    try:
        s = os.lstat(path)
    except OSError:
        return None
    return None if hidden(os.path.basename(path), s) else s


def find_duplicates(units, files, settings, cache, job, whole=lambda path: False):
    """{index of unit: path of the file that stays}, {path: same files in the target folder}.

    Files in folders that stay together are never duplicates, but others can be duplicates of them."""
    sizes = collections.defaultdict(list)
    for paths, _ in units:
        for p in paths:
            if files[p]["size"] and split(p)[2].lower() not in reader.SIDECAR:
                sizes[files[p]["size"]].append((settings.source, p, files[p]["mtime"]))
    skip = {key(n) for names in SPECIAL.values() for n in names[1:]} | {key(REPORTS)}
    top = long(settings.target)
    own = key(long(os.path.realpath(settings.source)))              # the source may lie inside the target
    for root, folders, names in os.walk(top):
        job.check()
        folders[:] = [n for n in folders if key(os.path.join(long(os.path.realpath(root)), n)) != own and (root != top or key(n) not in skip)
                      and visible(os.path.join(root, n))]       # a photo in the recycle bin is not a second copy
        for n in names:
            full = os.path.join(root, n)
            s = visible(full)
            if s and stat.S_ISREG(s.st_mode) and s.st_size in sizes and not in_cloud(s) and not n.endswith(PART):
                rel = os.path.relpath(full, top).replace(os.sep, "/")
                sizes[s.st_size].append((settings.target, rel, s.st_mtime_ns))

    def equal(entries, small):
        result = collections.defaultdict(list)
        for root, rel, mtime in entries:
            k = root, rel, mtime, small
            if k not in cache:
                try:
                    cache[k] = digest(join(root, rel), job, small)
                except OSError:
                    cache[k] = None
            if cache[k]:
                result[cache[k]].append((root, rel, mtime))
            job.step(1, rel)
        return [g for g in result.values() if len(g) > 1]
    candidates = [g for g in sizes.values() if len(g) > 1]
    job.start("compare", 2 * sum(map(len, candidates)))
    content, kept, there = {}, {}, collections.defaultdict(list)
    for g in candidates:
        for g2 in equal(g, True):
            for g3 in equal(g2, False):
                for root, rel, mtime in g3:
                    if root == settings.source:
                        content[rel] = cache[root, rel, mtime, False]
                    else:
                        kept.setdefault(cache[root, rel, mtime, False], rel)
                        there[cache[root, rel, mtime, False]].append(rel)

    def order(i):
        paths, choice = units[i]
        stem = split(paths[0])[1]
        return not whole(paths[0]), -len(paths), RANK[choice.level], bool(re.search(r"\(\d+\)$|copy|kopie", stem, re.I)), len(paths[0]), paths[0]
    result = {}
    for i in sorted(range(len(units)), key=order):
        media = [p for p in units[i][0] if split(p)[2].lower() not in reader.SIDECAR]
        if media and not whole(media[0]) and all(content.get(p) in kept for p in media):
            result[i] = kept[content[media[0]]]
        else:
            for p in media:
                if p in content:
                    kept.setdefault(content[p], p)
    return result, {p: there[h] for p, h in content.items() if h in there}


def check_shifts(shifts):
    try:
        return {folder: {model: dt.timedelta(minutes=m) for model, m in cameras.items() if m and abs(m) <= 100 * 366 * 1440}
                for folder, cameras in shifts.items()}
    except (AttributeError, TypeError, ValueError):
        raise Problem("bad_settings") from None


def place_whole(top, members, there, settings, base, used):
    """Where a folder goes that stays together: into the month most of its files are from. None if no file has a date."""
    for level in ("certain", "estimated"):
        dates = sorted(c.date for _, c in members if c.level == level)
        if dates:
            break
    else:
        return None
    months = collections.Counter((d.year, d.month) for d in dates)
    best = min(months, key=lambda m: (-months[m], m))
    date = next(d for d in dates if (d.year, d.month) == best)
    month = month_folder(date, settings.layout, settings.language)
    home = first = month + "/" + split(top)[1] + split(top)[2]
    try:
        present = {key(month + "/" + n) for n in os.listdir(join(settings.target, month))}
    except OSError:
        present = set()
    n = 1
    if not base or key(base + "/" + top) != key(home):
        # Two folders with the same name are two events. Only a repeated copy goes into the same folder again.
        while key(home) in used or key(home) in present and not (
                settings.copy and any(key(t).startswith(key(home) + "/") for paths, _ in members for p in paths for t in there.get(p, ()))):
            n += 1
            home = f"{first} ({n})"
    used.add(key(home))
    return {"to": home, "date": date, "first": dates[0], "last": dates[-1], "months": len(months)}


def month_folder(date, layout, language):
    y, m = f"{date.year:04}", f"{date.month:02}"
    return {"year/month name": f"{y}/{m} {MONTHS[language][date.month - 1]}", "year/month": f"{y}/{m}",
            "year/year-month": f"{y}/{y}-{m}", "year": y}[layout]


def make_plan(scanned, settings, job, cache=None, now=None):
    """Decides where every file goes. Changes nothing."""
    if settings.layout not in LAYOUTS or settings.language not in MONTHS or settings.mode not in ("auto", "certain", "custom"):
        raise Problem("bad_settings")
    now = now or dt.datetime.now()
    files = scanned["files"]
    by_folder = collections.defaultdict(dict)
    for p, f in files.items():
        by_folder[split(p)[0]][p] = f
    choices, folders = {}, {}
    shifts, keep = check_shifts(settings.shifts), set(settings.keep) - {""}

    def top_of(folder):
        parts = folder.split("/")
        return next((t for i in range(len(parts)) if (t := "/".join(parts[:i + 1])) in keep), None)

    def whole(path):
        return top_of(split(path)[0])
    job.start("dates", len(by_folder))
    for name, content in by_folder.items():
        media = {p: f for p, f in content.items() if split(p)[2].lower() not in reader.SIDECAR}
        folder = autodate.Folder(media, now, shifts.get(name))
        folder.check_name(name.rpartition("/")[2] or os.path.basename(os.path.abspath(settings.source)))
        override = settings.overrides.get(name)
        if media:
            folders[name] = {"warnings": folder.warnings, "override": override, "count": len(media), "folder": folder,
                             "shifts": {m: int(d.total_seconds() // 60) for m, d in shifts.get(name, {}).items()}, "keep": top_of(name)}
        for p in media:
            choices[p] = choose(folder, p, settings, override, now)
        job.step()
    left = {p for p in files if settings.overrides.get(split(p)[0]) == "leave"}
    units = build_units({p: f for p, f in files.items() if p not in left}, choices, whole)
    units.sort(key=lambda u: u[0][0])
    twins, there = find_duplicates(units, files, settings, {} if cache is None else cache, job, whole) if settings.duplicates else ({}, {})
    undated, duplicates = SPECIAL[settings.language]
    taken, listed, moves, in_place = collections.defaultdict(set), set(), [], 0
    base = ""
    if inside(settings.source, settings.target):
        base = below(settings.source, settings.target)
    together, homes, used = collections.defaultdict(list), {}, set()
    for u in units:
        if whole(u[0][0]):
            together[whole(u[0][0])].append(u)
    for top, members in together.items():
        homes[top] = place_whole(top, members, there, settings, base, used)
    for i, (paths, choice) in enumerate(units):
        source_folder = split(paths[0])[0]
        top = whole(paths[0])
        home = homes[top] if top else None
        kind = "duplicate" if i in twins else "dated" if home or choice.date and not top else "undated"
        month = (home["date"] if home else choice.date).strftime("%Y-%m") if kind == "dated" else None
        if home:
            goal = home["to"] + source_folder[len(top):]
            media = [p for p in paths if split(p)[2].lower() not in reader.SIDECAR]
            if settings.copy and (all(any(key(t) == key(goal + "/" + split(p)[1] + split(p)[2]) for t in there.get(p, ())) for p in media)
                                  if media else all(same_content(p, goal, settings, job) for p in paths)):
                kind, twins[i] = "duplicate", goal + "/" + "".join(split(paths[0])[1:])     # already copied earlier
        elif kind == "dated":
            goal = month_folder(choice.date, settings.layout, settings.language)
        else:
            goal = (duplicates if kind == "duplicate" else undated) + ("/" + source_folder if source_folder else "")
        if base and key((base + "/" + source_folder).rstrip("/")) == key(goal):
            in_place += len(paths)
            continue
        busy = taken[key(goal)]             # Trip and trip are one folder on most drives
        if goal not in listed:
            listed.add(goal)
            try:
                busy.update(key(n) for n in os.listdir(join(settings.target, goal)))
            except OSError:
                pass
        n, names = 1, [name_parts(p) for p in paths]
        while any(key(stem + (f" ({n})" if n > 1 else "") + ext) in busy for stem, ext in names):
            n += 1
        for p, (stem, ext) in zip(paths, names):
            name = stem + (f" ({n})" if n > 1 else "") + ext
            busy.add(key(name))
            own, level, origin = choices.get(p), choice.level, choice.source if choices.get(p) == choice else "pair"
            if home and not choice.date:
                level, origin = "estimated", "folder"
            moves.append({"from": p, "to": goal + "/" + name, "size": files[p]["size"], "mtime": files[p]["mtime"], "kind": kind,
                          "month": month, "date": short(choice.date) if choice.date else None,
                          "was": short(own.was) if own and own.was else None,
                          "source": origin if home or choice.date else None, "level": level,
                          "twin": twins.get(i)})
    if settings.copy:                       # the original stays, a second copy of a duplicate would be useless
        moves = [m for m in moves if m["kind"] != "duplicate"] + [m | {"skip": True} for m in moves if m["kind"] == "duplicate"]
    for f in folders.values():
        f["home"] = homes.get(f["keep"])
    return {"moves": moves, "folders": folders, "left": len(left), "in_place": in_place,
            "sidecars": len(files) - len(left) - len(moves) - in_place,
            "space": space(settings, moves)}


def existing(path):
    while not os.path.isdir(long(path)):
        if path == os.path.dirname(path):
            raise Problem("target_missing")         # the drive is gone
        path = os.path.dirname(path)
    return long(path)


def space(settings, moves):
    """Bytes needed and free, None if the files stay on the same drive."""
    base = existing(settings.target)
    if not settings.copy and os.stat(base).st_dev == os.stat(long(settings.source)).st_dev:
        return None
    return {"needed": sum(m["size"] for m in moves if not m.get("skip")), "free": shutil.disk_usage(base).free}


# ------------------------------------------------------------------ files

def rename(a, b):
    if os.path.lexists(b):                  # Windows refuses by itself, other systems would overwrite
        raise FileExistsError(errno.EEXIST, "exists", b)
    os.rename(a, b)


def keep_created(a, b):
    """Windows: the copy gets the creation date of the original. Python does not copy it. Failure is harmless."""
    if os.name != "nt":
        return
    import ctypes
    from ctypes import wintypes
    k = ctypes.WinDLL("kernel32")
    k.CreateFileW.restype = wintypes.HANDLE
    k.SetFileTime.argtypes = wintypes.HANDLE, ctypes.POINTER(ctypes.c_uint64), ctypes.c_void_p, ctypes.c_void_p
    k.CloseHandle.argtypes = wintypes.HANDLE,
    h = k.CreateFileW(ctypes.c_wchar_p(b), 0x100, 7, None, 3, 0x02000000, None)       # may only change attributes
    if h not in (None, wintypes.HANDLE(-1).value):
        k.SetFileTime(h, ctypes.byref(ctypes.c_uint64(os.stat(a).st_birthtime_ns // 100 + 116444736000000000)), None, None)
        k.CloseHandle(h)


def keep_modified(path, mtime):
    """Some drives (exFAT) round the change date to 2 seconds. On the way back the exact value is known."""
    if 0 < abs(os.stat(path).st_mtime_ns - mtime) <= 2 * 10**9:
        try:
            os.utime(path, ns=(os.stat(path).st_atime_ns, mtime))
        except OSError:
            pass


def settle(path):
    """After a power cut the new name must still be there before the original may go. Not every drive supports this."""
    try:
        h = os.open(path, os.O_RDWR) if os.name == "nt" else os.open(os.path.dirname(path), os.O_RDONLY)
        try:
            os.fsync(h)
        finally:
            os.close(h)
    except OSError:
        pass


def discard(path):
    """Removes a copy made by this program."""
    if os.path.lexists(path):
        try:
            os.chmod(path, stat.S_IWRITE | stat.S_IREAD)
        except OSError:
            pass
        os.remove(path)


def copy_checked(a, b, job):
    """Copy under a temporary name, compare the checksum, then give it the real name."""
    part = b + PART
    if os.path.lexists(b):
        raise FileExistsError(errno.EEXIST, "exists", b)
    h = hashlib.sha256()
    try:
        with open(a, "rb") as r, open(part, "wb") as w:
            while block := r.read(BLOCK):
                w.write(block)
                h.update(block)
                job.check()
            w.flush()
            os.fsync(w.fileno())
        if digest(part, job) != h.digest():
            raise OSError(errno.EIO, "copy differs from original", b)
        shutil.copystat(a, part)
        if getattr(os.lstat(part), "st_flags", 0) & (stat.UF_IMMUTABLE | stat.UF_APPEND):
            os.chflags(part, 0)             # "Locked" on a Mac: the copy could not get its real name
        keep_created(a, part)
        rename(part, b)
        settle(b)
    except BaseException as x:
        try:
            discard(part)                   # only the unfinished copy, the original is untouched
        except OSError:
            pass                            # for example the drive is gone: the first error is the one that counts
        raise x


def transfer(a, b, job):
    """Move. On the same drive only the name changes. Otherwise the original goes after a checked copy."""
    if os.stat(a).st_dev == os.stat(os.path.dirname(b)).st_dev:
        try:
            return rename(a, b)
        except OSError as e:
            if e.errno != errno.EXDEV and getattr(e, "winerror", 0) != 17:
                raise                       # otherwise two drives that look like one, for example a mounted folder
    before = os.stat(a)
    copy_checked(a, b, job)
    try:
        now = os.stat(a)
        if (now.st_size, now.st_mtime_ns) != (before.st_size, before.st_mtime_ns):
            raise OSError(errno.EBUSY, "original changed while copying", a)
        try:
            os.remove(a)
        except PermissionError:
            if now.st_mode & stat.S_IWRITE:
                raise
            os.chmod(a, stat.S_IWRITE | stat.S_IREAD)       # write protected
            try:
                os.remove(a)
            except OSError:
                os.chmod(a, now.st_mode)
                raise
    except OSError:
        if os.path.lexists(a):
            discard(b)                      # original could not be removed: take back the copy
        raise


def reason(e):
    if isinstance(e, FileNotFoundError):
        return "missing"
    if isinstance(e, FileExistsError):
        return "name_taken"
    if isinstance(e, PermissionError) or getattr(e, "winerror", 0) in (32, 33):
        return "locked"
    if e.errno == errno.ENOSPC or getattr(e, "winerror", 0) in (39, 112):
        return "disk_full"
    return "error"


# ------------------------------------------------------------------ run

class Journal:
    def __init__(self, folder):
        self.path = os.path.join(folder, "journal.jsonl")
        half = False
        if os.path.exists(self.path) and os.path.getsize(self.path):
            with open(self.path, "rb") as h:
                h.seek(-1, 2)
                half = h.read() != b"\n"
        self.h = open(self.path, "a", encoding="utf-8", newline="\n")
        if half:
            self.h.write("\n")              # a crash left half a line, the next one must not be glued to it

    def write(self, *lines, safe=False):
        # Plain ASCII: some old file names cannot be written as UTF-8.
        self.h.write("".join(json.dumps(line) + "\n" for line in lines))
        self.h.flush()
        if safe:
            os.fsync(self.h.fileno())

    def close(self):
        self.h.close()


def make_folder(path, target, journal):
    """Creates missing folders and notes them, so that undo can remove them again if they are empty."""
    missing = []
    while not os.path.isdir(path):
        if path == os.path.dirname(path):
            raise FileNotFoundError(errno.ENOENT, "drive is gone", path)
        missing.append(path)
        path = os.path.dirname(path)
    for p in reversed(missing):
        journal.write({"folder": os.path.relpath(p, long(target)).replace(os.sep, "/")})
        os.mkdir(p)


def run(plan, settings, job):
    """Carries out the plan. Returns the result for the interface."""
    check_folders(settings.source, settings.target)
    s = space(settings, plan["moves"])
    if s and s["needed"] + 100 * BLOCK > s["free"]:
        raise Problem("disk_full", **s)
    moves = [m for m in plan["moves"] if not m.get("skip")]
    stamp = time.strftime("%Y-%m-%d %H-%M-%S")
    folder, n = os.path.join(long(settings.target), REPORTS, stamp), 1
    while os.path.exists(folder):
        n += 1
        folder = os.path.join(long(settings.target), REPORTS, f"{stamp} ({n})")
    os.makedirs(folder)
    journal = Journal(folder)
    results, stopped = {}, None
    try:
        journal.write({"start": stamp, "version": VERSION, "source": os.path.abspath(settings.source), "copy": settings.copy},
                      *({"plan": i, **{k: m[k] for k in ("from", "to", "size", "mtime")}} for i, m in enumerate(moves)), safe=True)
        job.start("copy" if settings.copy else "move", len(moves))
        waiting = list(range(len(moves)))
        for attempt in range(3):
            again = []
            for i in waiting:
                m = moves[i]
                a, b = join(settings.source, m["from"]), join(settings.target, m["to"])
                try:
                    job.check()
                    now = os.stat(a)
                    if (now.st_size, now.st_mtime_ns) != (m["size"], m["mtime"]):
                        results[i] = "changed"
                    else:
                        make_folder(os.path.dirname(b), settings.target, journal)
                        journal.write({"do": i})
                        (copy_checked if settings.copy else transfer)(a, b, job)
                        results[i] = "done"
                        journal.write({"done": i, "mtime": os.stat(b).st_mtime_ns})
                except OSError as e:
                    why = reason(e)
                    if results.get(i) != "done":        # the file can be at its place although the journal is full
                        results[i] = why
                    if not os.path.isdir(long(settings.source)) or not os.path.isdir(folder):
                        stopped = "drive_gone"
                    elif why == "disk_full":
                        stopped = "disk_full"
                    elif results[i] == "locked" and attempt < 2:
                        again.append(i)
                        continue
                if stopped:
                    break
                if results[i] != "done":
                    journal.write({"failed": i, "why": results[i]})
                job.step(1, m["from"])
            waiting = again
            if stopped or not waiting:
                break
            time.sleep(RETRY_WAIT)
    except Cancelled:
        stopped = "cancelled"
    except OSError as e:                    # the journal itself cannot be written: do not go on without it
        stopped = "disk_full" if reason(e) == "disk_full" else "drive_gone"
    job.cancelled = False
    try:
        checked = [] if stopped == "drive_gone" else verify(moves, results, settings, job)
        journal.write({"end": stopped or "finished"}, safe=True)
        write_report(folder, plan["moves"], moves, results)
    except OSError:
        checked, stopped = [], stopped or "drive_gone"
    finally:
        try:
            journal.close()
        except OSError:
            pass
    failed = [{"path": moves[i]["from"], "why": r} for i, r in sorted(results.items()) if r != "done"]
    return {"run": os.path.basename(folder), "done": sum(r == "done" for r in results.values()), "failed": failed, "wrong": checked,
            "open": len(moves) - len(results), "stopped": stopped, "copy": settings.copy, "report": os.path.join(settings.target, REPORTS)}


def verify(moves, results, settings, job):
    """Looks at the disk again. Returns files that are not where they should be."""
    job.start("verify", len(moves))
    wrong = []
    for i, m in enumerate(moves):
        a, b = join(settings.source, m["from"]), join(settings.target, m["to"])
        if results.get(i) == "done":
            ok = os.path.isfile(b) and os.path.getsize(b) == m["size"] and os.path.lexists(a) == settings.copy
        else:
            ok = os.path.lexists(a) or results.get(i) == "missing"
        if not ok:
            wrong.append(m["from"])
        job.done += 1               # not step(): the check cannot be cancelled
    return wrong


def write_report(folder, everything, moves, results):
    state = {m["from"]: results.get(i, "not started") for i, m in enumerate(moves)}
    with open(os.path.join(folder, "report.csv"), "w", encoding="utf-8-sig", errors="backslashreplace", newline="") as h:
        w = csv.writer(h, delimiter=";")
        w.writerow(["from", "to", "date", "date source", "certainty", "date in the file before clock correction", "same as", "result"])
        for m in everything:
            row = m["from"], m["to"], m["date"], m["source"], m["level"], m["was"], m["twin"], state.get(m["from"], "duplicate, not copied")
            w.writerow(["'" + v if isinstance(v, str) and v[:1] in "=+-@" and v else v for v in row])


# ------------------------------------------------------------------ undo

def load(folder):
    r = {"plan": {}, "do": set(), "done": {}, "undone": set(), "failed": set(), "folders": [], "end": None, "start": None, "copy": False, "source": None}
    with open(os.path.join(folder, "journal.jsonl"), encoding="utf-8", errors="replace") as h:
        for line in h:
            try:
                x = json.loads(line)
            except ValueError:
                continue                    # half a line after a power cut
            if "plan" in x:
                r["plan"][x["plan"]] = x
            elif "do" in x:
                r["do"].add(x["do"])
            elif "done" in x:
                r["done"][x["done"]] = x["mtime"]
            elif "undone" in x:
                r["undone"].add(x["undone"])
            elif "failed" in x:
                r["failed"].add(x["failed"])
            elif "folder" in x:
                r["folders"].append(x["folder"])
            else:
                r.update({k: x[k] for k in ("start", "copy", "source", "end") if k in x})
    return r


def history(target):
    """Earlier runs in this target folder, newest first."""
    result = []
    top = os.path.join(long(target), REPORTS)
    for name in sorted(os.listdir(top), reverse=True) if target and os.path.isdir(top) else []:
        try:
            r = load(os.path.join(top, name))
        except OSError:
            continue
        if r["start"]:
            moved = len((r["do"] - r["failed"] if r["end"] is None else r["done"].keys()) - r["undone"])
            result.append({"run": name, "count": moved, "copy": r["copy"], "finished": r["end"], "source": r["source"],
                           "undo": bool(moved) and not r["copy"]})
    return result


def undo(target, name, job):
    """Puts the files of one run back. Works after a crash as well."""
    if name != os.path.basename(name) or name in ("", ".", ".."):
        raise Problem("run_missing")
    folder = os.path.join(long(target), REPORTS, name)
    if not os.path.isfile(os.path.join(folder, "journal.jsonl")):
        raise Problem("run_missing")
    r = load(folder)
    if r["copy"]:
        raise Problem("undo_copy")
    if not os.path.isdir(r["source"]):
        raise Problem("source_missing")
    # After a crash the last lines can be missing, so the whole plan is compared with the disk.
    todo = r["plan"].keys() if r["end"] is None else r["do"] | r["done"].keys()
    todo = sorted((i for i in todo if i not in r["undone"] | r["failed"]), reverse=True)
    job.start("undo", len(todo))
    journal, failed, count, stopped = Journal(folder), [], 0, None
    try:
        for i in todo:
            m = r["plan"][i]
            a, b = join(r["source"], m["from"]), join(target, m["to"])
            why = None
            try:
                job.check()
                if i not in r["done"] and os.path.isfile(a) and os.path.lexists(b + PART):
                    discard(b + PART)       # unfinished copy from the crash, the original is still there
                if i in r["do"] and i not in r["done"] and not os.path.lexists(a) and not os.path.lexists(b) and os.path.isfile(b + PART):
                    b += PART               # power cut: the original was already removed, so this copy was checked and complete
                if os.path.lexists(a):
                    why = "name_taken" if i in r["done"] else "both" if i in r["do"] and os.path.lexists(b) else None
                elif not os.path.lexists(b):
                    why = "missing" if i in r["do"] else None
                else:
                    s = os.stat(b)
                    if s.st_size != m["size"] or s.st_mtime_ns != r["done"].get(i, s.st_mtime_ns):
                        why = "changed"
                    else:
                        os.makedirs(os.path.dirname(a), exist_ok=True)
                        transfer(b, a, job)
                        keep_modified(a, m["mtime"])
                        count += 1
            except OSError as e:
                why = reason(e)
            if why:
                failed.append({"path": m["to"], "why": why})
            else:
                journal.write({"undone": i})
            job.step(1, m["to"])
    except Cancelled:
        stopped = "cancelled"
    for f in sorted(set(r["folders"]), key=len, reverse=True):
        try:
            os.rmdir(join(target, f))       # removes empty folders only
        except OSError:
            pass
    journal.close()
    return {"undone": count, "failed": failed, "stopped": stopped}


# ------------------------------------------------------------------ summary for the interface

def summary(plan, scanned):
    moves = plan["moves"]
    media = [m for m in moves if split(m["from"])[2].lower() not in reader.SIDECAR]
    months = collections.defaultdict(lambda: {"certain": 0, "estimated": 0})
    for m in media:
        if m["kind"] == "dated":
            months[m["month"]][m["level"]] += 1
    levels = collections.defaultdict(collections.Counter)
    for m in media:
        levels[split(m["from"])[0]]["duplicate" if m["kind"] == "duplicate" else m["level"]] += 1
    folders = []
    for name, f in sorted(plan["folders"].items()):
        paths = sorted(f["folder"].files, key=lambda p: (f["folder"].capture[p] is not None, p))
        some = paths[:2] + paths[-1:] if len(paths) > 2 else paths
        folders.append({"name": name, "count": f["count"], "warnings": f["warnings"], "override": f["override"],
                        **{k: levels[name][k] for k in ("certain", "estimated", "unknown", "duplicate")},
                        "keep": f["keep"], "home": home_text(f["home"]),
                        "cameras": [{"model": model, "count": len(d), "first": short(min(d)), "last": short(max(d)), "shift": f["shifts"].get(model, 0)}
                                    for model, d in sorted(f["folder"].cameras().items())],
                        "examples": [{"name": split(p)[1] + split(p)[2], "dates": example(f["folder"], p)} for p in some]})
    return {"total": len(media), "extra": len(moves) - len(media), "bytes": sum(m["size"] for m in moves), "months": dict(sorted(months.items())),
            "counts": {k: sum(m["kind"] == k for m in media) for k in ("dated", "undated", "duplicate")},
            "levels": {k: sum(m["kind"] != "duplicate" and m["level"] == k for m in media) for k in RANK}, "folders": folders,
            "left": plan["left"], "in_place": plan["in_place"], "sidecars": plan["sidecars"], "space": plan["space"], "others": scanned["others"], "cloud": scanned["cloud"],
            "packages": scanned["packages"], "unreadable": len(scanned["unreadable"])}


def short(d):
    return d.isoformat(sep=" ", timespec="minutes")


def home_text(home):
    return home and {k: short(v) if isinstance(v, dt.datetime) else v for k, v in home.items()}


def example(folder, path):
    now = dt.datetime.now()
    return {g: short(d) for g in GROUPS if (d := group_date(folder, path, g, now))}


def listing(plan, bucket, limit=300):
    """Files of one month ("2021-09"), of "undated" or of "duplicate"."""
    found = [m for m in plan["moves"] if (m["kind"] == bucket if bucket in ("undated", "duplicate") else m["month"] == bucket and m["kind"] == "dated")]
    found.sort(key=lambda m: (m["date"] or "", m["from"]))
    return {"total": len(found), "files": [{k: m[k] for k in ("from", "to", "date", "was", "source", "level", "twin")} for m in found[:limit]]}
