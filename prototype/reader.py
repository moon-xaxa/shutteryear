"""Reads every date a photo or video contains. Only the Python standard library, files are opened read-only.

read(path) -> (model or None, [(source, text)]) in reading order. Local times have no zone, UTC times end with Z.
"""
import datetime as dt
import os
import re
import struct
import zlib

RAW = {".dng", ".cr2", ".cr3", ".nef", ".nrw", ".arw", ".raf", ".orf", ".ori", ".rw2", ".rwl", ".pef", ".srw", ".3fr", ".gpr"}
PHOTO = {".jpg", ".jpeg", ".jpe", ".png", ".webp", ".heic", ".heif", ".hif", ".avif", ".jxl", ".tif", ".tiff", ".gif", ".bmp"} | RAW
VIDEO = {".mov", ".mp4", ".m4v", ".3gp", ".avi", ".mkv", ".webm", ".mts", ".m2ts", ".mpg", ".mpeg", ".wmv"}
SIDECAR = {".aae", ".xmp"}
LIMIT = 1 << 20         # largest metadata block that is read
MONTHS = "JAN FEB MAR APR MAY JUN JUL AUG SEP OCT NOV DEC".split()


def make(*parts):
    try:
        return dt.datetime(*(int(p or 0) for p in parts))
    except ValueError:
        return None


def from_text(s):
    m = re.match(r"\s*(\d{4})[:\-/.](\d\d)[:\-/.](\d\d)(?:[ T]+(\d\d):(\d\d)(?::(\d\d))?)?", s)
    return make(*m.groups()) if m else None


def unix(seconds):
    try:
        return (dt.datetime(1970, 1, 1) + dt.timedelta(seconds=seconds)).isoformat() + "Z"
    except OverflowError:
        return None


# ------------------------------------------------------------------ EXIF

def tiff(get):
    """get(offset, length) returns bytes of a TIFF/EXIF block. Result: (model, dates). RAW files of some makers differ only in the first bytes."""
    head = get(0, 8)
    if len(head) < 8 or head[:2] not in (b"II", b"MM"):
        return None, []
    en = "<" if head[:2] == b"II" else ">"

    def ifd(off):
        raw = get(off, 2)
        n = struct.unpack(en + "H", raw)[0] if len(raw) == 2 else 0
        body = get(off + 2, 12 * n)
        return {e[0]: (e, body[i * 12 + 8:i * 12 + 12]) for i in range(len(body) // 12)
                for e in [struct.unpack_from(en + "HHII", body, i * 12)]}

    def text(entry):
        (_, _, n, off), inline = entry
        return (inline[:n] if n <= 4 else get(off, min(n, 200))).split(b"\0")[0].decode("latin1").strip()
    main = ifd(struct.unpack(en + "I", head[4:])[0])
    sub = main | (ifd(main[0x8769][0][3]) if 0x8769 in main else {})
    dates = [(name, d.isoformat()) for tag, name in ((0x9003, "exif_original"), (0x9004, "exif_digitized"))
             if tag in sub and (d := from_text(text(sub[tag])))]
    model = (text(main[0x0110]) or None) if 0x0110 in main else None
    if not dates and head[:4] == b"IIU\0" and 0x002E in main:         # older Panasonic: only the preview picture has the date
        (_, _, n, off), _ = main[0x002E]
        preview, dates = jpeg(lambda pos, k: get(off + pos, min(k, max(n - pos, 0))))
        model = model or preview
    return model, dates


def block(b):
    b = b[6:] if b[:4] == b"Exif" else b
    return tiff(lambda off, n: b[off:off + n])


def jpeg(get):
    pos = 2
    while True:
        s = get(pos, 4)
        if len(s) < 4 or s[0] != 0xFF or s[1] in (0xDA, 0xD9):
            return None, []
        if s[1] == 0xFF:
            pos += 1
            continue
        n = struct.unpack(">H", s[2:])[0]
        if s[1] == 0xE1:
            b = get(pos + 4, n - 2)
            if b[:4] == b"Exif":
                return block(b)
        pos += 2 + n


def png_text(b, packed):
    """EXIF as hexadecimal text, written by older versions of ImageMagick."""
    title, _, b = b.partition(b"\0")
    if title not in (b"Raw profile type exif", b"Raw profile type APP1"):
        return None, []
    try:
        b = zlib.decompressobj().decompress(b[1:], LIMIT) if packed else b
        b = bytes.fromhex(b.split(None, 2)[2].decode("ascii"))
    except (zlib.error, ValueError, IndexError):
        return None, []
    return block(b) if b[:4] in (b"Exif", b"II*\0", b"MM\0*") else (None, [])


def photo(h, size):
    head = h.read(16)

    def get(off, n):
        h.seek(off)
        return h.read(max(min(n, LIMIT), 0))
    if head[:2] == b"\xff\xd8":
        return jpeg(get)
    if head[:16] == b"FUJIFILMCCD-RAW ":                               # RAF: the preview picture has all dates
        start = struct.unpack(">I", get(84, 4))[0]
        return jpeg(lambda off, n: get(start + off, n))
    if head[:8] == b"\x89PNG\r\n\x1a\n" or head[:4] == b"RIFF" and head[8:12] == b"WEBP":
        png = head[0] == 0x89
        pos = 8 if png else 12
        while True:
            h.seek(pos)
            s = h.read(8)
            if len(s) < 8:
                return None, []
            n, kind = (struct.unpack(">I", s[:4])[0], s[4:]) if png else (struct.unpack("<I", s[4:])[0], s[:4])
            if kind in (b"eXIf", b"EXIF"):
                return block(h.read(min(n, LIMIT)))
            if kind in (b"tEXt", b"zTXt") and (found := png_text(h.read(min(n, LIMIT)), kind == b"zTXt"))[1]:
                return found
            pos += 12 + n if png else 8 + n + n % 2
    if head[:4] in (b"II*\0", b"MM\0*", b"IIRO", b"IIRS", b"MMOR", b"IIU\0"):      # TIFF, three times Olympus, Panasonic
        return tiff(get)
    if head[4:12] == b"ftypcrx ":
        return canon(h, size)
    if head[4:8] == b"ftyp":
        return heif(h, size)
    if head[4:8] == b"JXL ":
        for kind, a, e in atoms(h, 0, size):
            if kind == b"Exif":
                b = get(a, e - a)
                return block(b[4 + struct.unpack(">I", b[:4])[0]:])
    return None, []


def canon(h, size):
    """CR3: a box of Canon inside moov holds the camera (CMT1) and the dates (CMT2) as two separate TIFF blocks."""
    model, dates = None, []
    for kind, a, e in atoms(h, 0, size):
        if kind != b"moov":
            continue
        for kind2, a2, e2 in atoms(h, a, e):
            h.seek(a2)
            if kind2 != b"uuid" or h.read(16).hex() != "85c0b687820f11e08111f4ce462b6a48":
                continue
            for kind3, a3, e3 in atoms(h, a2 + 16, e2):
                if kind3 in (b"CMT1", b"CMT2"):
                    h.seek(a3)
                    m, d = block(h.read(min(e3 - a3, LIMIT)))
                    model, dates = model or m, dates or d
        break
    return model, dates


def heif(h, size):
    """HEIC/AVIF: the item list names an item of type Exif, the location list says where it is."""
    for kind, a, e in atoms(h, 0, size):
        if kind != b"meta":
            continue
        ids, places = set(), {}
        for kind2, a2, e2 in atoms(h, a + 4, e):
            h.seek(a2)
            b = h.read(min(e2 - a2, LIMIT))
            if kind2 == b"iinf":
                pos = 6 if b[0] == 0 else 8
                while pos + 8 <= len(b):
                    n = struct.unpack_from(">I", b, pos)[0]
                    v = b[pos + 8]
                    if n < 8:
                        break
                    if v == 2 and b[pos + 16:pos + 20] == b"Exif":
                        ids.add(struct.unpack_from(">H", b, pos + 12)[0])
                    elif v == 3 and b[pos + 18:pos + 22] == b"Exif":
                        ids.add(struct.unpack_from(">I", b, pos + 12)[0])
                    pos += n
            elif kind2 == b"iloc":
                places = locations(b)
        for i in ids:
            if i in places and places[i][0] < size:
                off, n = places[i]
                h.seek(off)
                b = h.read(min(n, LIMIT))
                skip = struct.unpack(">I", b[:4])[0]
                return block(b[4 + skip:])
    return None, []


def locations(b):
    version, sizes = b[0], struct.unpack_from(">H", b, 4)[0]
    so, sl, sb, si = sizes >> 12, sizes >> 8 & 15, sizes >> 4 & 15, sizes & 15 if version else 0
    pos, wide, result = 6, 4 if version == 2 else 2, {}

    def number(n):
        nonlocal pos
        pos += n
        return int.from_bytes(b[pos - n:pos], "big")
    for _ in range(number(wide)):
        item = number(wide)
        method = number(2) & 15 if version else 0
        number(2)
        base = number(sb)
        for k in range(number(2)):
            number(si)
            off, n = number(so), number(sl)
            if k == 0 and method == 0:
                result[item] = base + off, n
    return result


# ------------------------------------------------------------------ videos

def atoms(h, start, end):
    pos = start
    while pos + 8 <= end:
        h.seek(pos)
        s = h.read(16)
        if len(s) < 8:
            return
        n, kind, head = struct.unpack(">I", s[:4])[0], s[4:8], 8
        if n == 1 and len(s) == 16:
            n, head = struct.unpack(">Q", s[8:])[0], 16
        elif n == 0:
            n = end - pos
        if n < head:
            return
        yield kind, pos + head, min(pos + n, end)
        pos += n


def video(h, size):
    head = h.read(12)
    if head[:4] == b"RIFF":
        return avi(h)
    if head[:4] == b"\x1a\x45\xdf\xa3":
        return matroska(h, size)
    if head[:1] == b"G" or head[4:5] == b"G" and head[4:8] != b"GIF8":
        return transport(h)
    apple, header = [], []
    for kind, a, e in atoms(h, 0, size):
        if kind != b"moov":
            continue
        for kind2, a2, e2 in atoms(h, a, e):
            h.seek(a2)
            if kind2 == b"mvhd":
                b = h.read(12)
                seconds = struct.unpack(">Q", b[4:12])[0] if b[0] == 1 else struct.unpack(">I", b[4:8])[0]
                # Counted from 1904. Some programs count from 1970 by mistake, no video is older than that.
                d = unix(seconds - 2082844800 if seconds >= 2082844800 else seconds) if seconds else None
                if d:
                    header.append(("video_header", d))
            elif kind2 in (b"meta", b"udta"):
                b = h.read(min(e2 - a2, LIMIT))
                if b"com.apple.quicktime.creationdate" in b:
                    m = re.search(rb"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)([+-]\d\d):?(\d\d)", b[max(b.find(b"ilst"), 0):])
                    if m and from_text(m[1].decode()):
                        apple.append(("video_apple", b"%s%s:%s" % m.groups()))
        break
    return [(s, v.decode() if isinstance(v, bytes) else v) for s, v in apple + header]


def transport(h):
    """MTS/M2TS of camcorders (AVCHD): the video stream repeats a block with the local recording time in every key frame."""
    for amount in (LIMIT, 8 * LIMIT):
        h.seek(0)
        b = h.read(amount)
        found = next(((lead, step) for lead, step in ((4, 192), (0, 188)) if b[lead:lead + 1] == b[lead + step:lead + step + 1] == b"G"), None)
        if not found:
            return []
        lead, step = found
        streams = {}
        for pos in range(lead, len(b) - 187, step):
            if b[pos] != 0x47:
                break
            start = pos + 4 + (1 + b[pos + 4] if b[pos + 3] & 0x20 else 0)
            if b[pos + 3] & 0x10:
                streams.setdefault((b[pos + 1] & 0x1F) << 8 | b[pos + 2], bytearray()).extend(b[start:pos + 188])
        for s in streams.values():
            at = s.find(bytes.fromhex("17ee8c60f84d11d98cd60800200c9a66") + b"MDPM")
            if at < 0 or len(s) < at + 21:
                continue
            s = bytes(s[at + 20:at + 1500]).replace(b"\0\0\3", b"\0\0")       # the video stream marks double zeros
            tags = {s[i]: s[i + 1:i + 5].hex() for i in range(1, min(1 + 5 * s[0], len(s) - 4), 5)}
            if 0x18 in tags and 0x19 in tags:                                 # digits are stored as they are read: 20 08 12 | 31 23 16 24
                t = tags[0x18][2:] + tags[0x19]
                d = make(t[:4], *(t[i:i + 2] for i in range(4, 14, 2))) if t.isdigit() else None
                return [("avchd", d.isoformat())] if d else []
        if len(b) < amount:
            break
    return []


def avi(h):
    h.seek(0)
    b = h.read(1 << 16)
    end = b.find(b"movi")
    b = b[:end] if end > 0 else b
    m = re.search(rb"IDIT....([^\0]{10,40})", b, re.S)
    d = None
    if m:
        t = m[1].decode("latin1").strip()
        d = from_text(t)
        w = re.match(r"\w{3} (\w{3}) +(\d+) (\d\d):(\d\d):(\d\d) (\d{4})", t)
        if not d and w and w[1].upper() in MONTHS:
            d = make(w[6], MONTHS.index(w[1].upper()) + 1, w[2], w[3], w[4], w[5])
    else:
        for m in re.finditer(rb"\d{4}[:\-/]\d\d[:\-/]\d\d[ T]\d\d:\d\d:\d\d", b):
            d = d or from_text(m[0].decode())
    return [("avi_header", d.isoformat())] if d else []


def matroska(h, size):
    def element(pos):
        h.seek(pos)
        b = h.read(12)
        if len(b) < 2 or not b[0]:
            return None
        k = 9 - b[0].bit_length()
        if len(b) <= k or not b[k]:
            return None
        n = 9 - b[k].bit_length()
        value = int.from_bytes(b[k:k + n], "big") & (1 << 7 * n) - 1
        return b[:k], pos + k + n, size - pos - k - n if value == (1 << 7 * n) - 1 else value

    def find(start, end, wanted):
        while start < end and (e := element(start)):
            if e[0] == wanted:
                return e[1], min(e[1] + e[2], end)
            start = e[1] + e[2]
        return None
    place = 0, size
    for wanted in (b"\x18\x53\x80\x67", b"\x15\x49\xa9\x66", b"\x44\x61"):
        place = find(*place, wanted)
        if not place:
            return []
    h.seek(place[0])
    b = h.read(place[1] - place[0])
    d = unix(int.from_bytes(b, "big", signed=True) // 10**9 + 978307200) if len(b) == 8 else None
    return [("video_header", d)] if d else []


# ------------------------------------------------------------------ file name

def name(stem):
    m = re.search(r"(?<!\d)(19[89]\d|20\d\d)([-_.]?)(\d\d)\2(\d\d)(?:(?:[ _T-]*|[ _]+(?:at|um)[ _]+)(\d\d)[.:_-]?(\d\d)[.:_-]?(\d\d)|(?!\d))", stem)
    if m:
        full, day = make(m[1], m[3], m[4], m[5], m[6], m[7]), make(m[1], m[3], m[4])
        if day:
            if re.search(r"-WA\d+", stem):
                return [("name_messenger", day.isoformat())]
            return [("name", (full or day).isoformat())]
    m = (re.match(r"(?:RPReplay_Final|FinalVideo_)(\d{10})(?!\d)", stem) or re.match(r"(?:export_)?(\d{10})\d{3}(?!\d)", stem))
    if m and 946684800 <= int(m[1]) < 2524608000:
        return [("name_unix", unix(int(m[1])))]
    return []


def read(path):
    stem, ext = os.path.splitext(os.path.basename(path))
    model, dates = None, []
    try:
        with open(path, "rb") as h:
            size = os.fstat(h.fileno()).st_size
            if ext.lower() in PHOTO:
                model, dates = photo(h, size)
            elif ext.lower() in VIDEO:
                dates = video(h, size)
    except OSError:
        raise
    except Exception:       # damaged metadata of any kind must not stop the search, the file name can still help
        pass
    return model, dates + name(stem)
