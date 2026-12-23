"""Creates the artificial test files for Shutteryear and the results the reader must return.

  python make_testdata.py TARGET_FOLDER      (the folder must not exist yet)

No real photos and no real names. expected.json lists for every file all dates it contains, in reading order:
  local time without zone   "2021-05-03T14:07:09"
  UTC                       "2021-05-03T14:07:09Z"
Change dates are set on the files and are part of expected.json ("modified", UTC).
"""
import datetime as dt
import io
import json
import os
import struct
import sys
import zlib

from PIL import Image

U = dt.datetime
UTC = dt.timezone.utc


def iso(d):
    return d.isoformat()


# ------------------------------------------------------------------ file builders

def photo(fmt="JPEG", original=None, digitized=None, plain=None, model=None, seed=0):
    """Real image. "plain" is the simple DateTime tag, which must never be reported as a capture date."""
    ex = Image.Exif()
    sub = ex.get_ifd(0x8769)
    for tag, d in ((0x9003, original), (0x9004, digitized)):
        if d:
            sub[tag] = d if isinstance(d, str) else d.strftime("%Y:%m:%d %H:%M:%S")
    if len(sub):
        ex[0x010F] = "Test"         # Pillow drops the EXIF block of PNG files when the main part is empty
    if plain:
        ex[0x0132] = plain.strftime("%Y:%m:%d %H:%M:%S")
    if model:
        ex[0x0110] = model
    b = io.BytesIO()
    farbe = (seed * 37 % 256, seed * 91 % 256, seed * 53 % 256)
    Image.new("RGB", (16, 16), farbe).save(b, fmt, **({"exif": ex} if len(ex) or len(sub) else {}))
    return b.getvalue()


def tiff(original):
    """1x1 pixel TIFF, big endian, with an EXIF part. Pillow does not write EXIF into TIFF files."""
    text = original.strftime("%Y:%m:%d %H:%M:%S").encode() + b"\0"
    tags = [(0x100, 4, 1, 1), (0x101, 4, 1, 1), (0x102, 3, 1, 8 << 16), (0x103, 3, 1, 1 << 16), (0x106, 3, 1, 1 << 16),
            (0x111, 4, 1, 8), (0x115, 3, 1, 1 << 16), (0x116, 4, 1, 1), (0x117, 4, 1, 1), (0x8769, 4, 1, 0)]
    main = 10
    sub = main + 2 + 12 * len(tags) + 4
    tags[-1] = (0x8769, 4, 1, sub)

    def ifd(entries):
        return struct.pack(">H", len(entries)) + b"".join(struct.pack(">HHII", *x) for x in entries) + bytes(4)
    return b"MM\0*" + struct.pack(">I", main) + b"\x80\0" + ifd(tags) + ifd([(0x9003, 2, len(text), sub + 18)]) + text


def tiff_block(model=None, original=None, head=b"II*\0", preview=None):
    """Little endian TIFF with camera, date and an optional preview picture (Panasonic). Other makers change the first bytes."""
    entries, data = [], b""
    count = bool(model) + bool(original) + bool(preview)
    start = 8 + 2 + 12 * count + 4
    for tag, kind, value in ((0x002E, 7, preview), (0x0110, 2, model and model.encode() + b"\0"), (0x8769, 4, original)):
        if tag == 0x8769 and value:
            text = value.strftime("%Y:%m:%d %H:%M:%S").encode() + b"\0"
            sub = start + len(data)
            entries.append(struct.pack("<HHII", tag, 4, 1, sub))
            data += struct.pack("<HHHIII", 1, 0x9003, 2, len(text), sub + 18, 0) + text
        elif value:
            value += b"\0" * (len(value) % 2 + 4)        # more than 4 bytes, otherwise they would sit in the entry itself
            entries.append(struct.pack("<HHII", tag, kind, len(value), start + len(data)))
            data += value
    return head + struct.pack("<IH", 8, count) + b"".join(entries) + bytes(4) + data


def raf(preview):
    """Fujifilm: fixed header, then the preview picture with all dates."""
    return b"FUJIFILMCCD-RAW 0201FF000000".ljust(84, b"\0") + struct.pack(">II", 160, len(preview)) + bytes(68) + preview


def cr3(model, original):
    text = original.strftime("%Y:%m:%d %H:%M:%S").encode() + b"\0"
    dates = b"II*\0" + struct.pack("<IHHHIII", 8, 1, 0x9003, 2, len(text), 26, 0) + text      # the dates are the main part here
    canon = atom(b"uuid", bytes.fromhex("85c0b687820f11e08111f4ce462b6a48") + atom(b"CNCV", b"CanonCR3") + atom(b"CMT1", tiff_block(model)) + atom(b"CMT2", dates))
    return atom(b"ftyp", b"crx " + bytes(4) + b"crx isom") + atom(b"moov", canon + atom(b"mvhd", bytes(100))) + atom(b"mdat", bytes(8))


def jxl(original):
    return atom(b"JXL ", b"\r\n\x87\n") + atom(b"ftyp", b"jxl " + bytes(4) + b"jxl ") + atom(b"Exif", bytes(4) + tiff_block(original=original))


def png_old(original, packed):
    """PNG with EXIF as text, as older versions of ImageMagick wrote it."""
    raw = b"Exif\0\0" + tiff_block(original=original)
    text = b"\nexif\n%8d\n" % len(raw) + raw.hex().encode() + b"\n"
    kind, body = (b"zTXt", b"\0" + zlib.compress(text)) if packed else (b"tEXt", text)
    body = b"Raw profile type exif\0" + body
    b = photo("PNG")
    return b[:33] + struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body)) + b[33:]


def atom(kind, body):
    return struct.pack(">I", len(body) + 8) + kind + body


def movie(utc=None, apple=None, brand=b"qt  ", version=0, seed=0, start=U(1904, 1, 1)):
    """MOV/MP4/3GP with a correct moov tree. "apple" is the text of com.apple.quicktime.creationdate."""
    sec = int((utc - start).total_seconds()) if utc else 0
    if version:
        head = struct.pack(">IQQIQ", 1 << 24, sec, sec, 600, 600)
    else:
        head = struct.pack(">IIIII", 0, sec, sec, 600, 600)
    matrix = struct.pack(">9I", 0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000)
    mvhd = head + struct.pack(">IHH", 0x10000, 0x100, 0) + bytes(8) + matrix + bytes(24) + struct.pack(">I", 2)
    moov = atom(b"mvhd", mvhd)
    if apple:
        key = b"com.apple.quicktime.creationdate"
        keys = struct.pack(">II", 0, 1) + struct.pack(">I", len(key) + 8) + b"mdta" + key
        value = atom(b"data", struct.pack(">II", 1, 0) + apple.encode())
        hdlr = bytes(8) + b"mdta" + bytes(12) + b"\0"
        moov += atom(b"meta", atom(b"hdlr", hdlr) + atom(b"keys", keys) + atom(b"ilst", struct.pack(">II", len(value) + 8, 1) + value))
    return atom(b"ftyp", brand + bytes(4) + brand) + atom(b"mdat", struct.pack(">I", seed)) + atom(b"moov", moov)


def heic(original, model):
    """HEIC container with an EXIF item, without picture data."""
    ex = Image.Exif()
    ex[0x0110] = model
    ex.get_ifd(0x8769)[0x9003] = original.strftime("%Y:%m:%d %H:%M:%S")
    raw = ex.tobytes()
    data = struct.pack(">I", 6) + (raw if raw[:4] == b"Exif" else b"Exif\0\0" + raw)
    ftyp = atom(b"ftyp", b"heic" + bytes(4) + b"mif1heic")
    infe = atom(b"infe", struct.pack(">IHH", 2 << 24, 7, 0) + b"Exif\0")
    iinf = atom(b"iinf", struct.pack(">IH", 0, 1) + infe)

    def meta(offset):
        iloc = atom(b"iloc", struct.pack(">IHH", 0, 0x4400, 1) + struct.pack(">HHHII", 7, 0, 1, offset, len(data)))
        return atom(b"meta", bytes(4) + iinf + iloc)
    return ftyp + meta(len(ftyp) + len(meta(0)) + 8) + atom(b"mdat", data)


def chunk(kind, body):
    return kind + struct.pack("<I", len(body)) + body + b"\0" * (len(body) % 2)


def avi(idit=None):
    hdrl = b"hdrl" + chunk(b"avih", bytes(56)) + (chunk(b"IDIT", idit) if idit else b"")
    return chunk(b"RIFF", b"AVI " + chunk(b"LIST", hdrl) + chunk(b"LIST", b"movi" + bytes(4)))


def camcorder(local, step=192, split=False, bad=False):
    """Transport stream of a camcorder: tables, then a video frame whose first part holds the recording time."""
    digits = local.strftime("%Y%m%d%H%M%S")
    if bad:
        digits = "f" * 14
    entries = b"\x13" + bytes(4) + b"\x18\x02" + bytes.fromhex(digits[:6]) + b"\x19" + bytes.fromhex(digits[6:]) + b"\xe0\x01\x08\x30\x01"
    block = bytes.fromhex("17ee8c60f84d11d98cd60800200c9a66") + b"MDPM\x04" + entries
    block = block.replace(b"\0\0\0", b"\0\0\3\0").replace(b"\0\0\1", b"\0\0\3\1")
    frame = b"\0\0\1\xe0\0\0\x80\0\0" + b"\0\0\1\x09\x10" + b"\0\0\1\x06\x05" + bytes([len(block)])
    frame += b"" if not split else b"\xff" * (184 - len(frame) - 30)         # the block continues in the next packet
    frame += block + b"\x80" + b"\0\0\1\x65" + b"\xaa" * 400

    def packet(pid, body, first=False):
        fill = 184 - len(body)
        field = b"" if not fill else bytes([fill - 1]) + (b"\0" + b"\xff" * (fill - 2) if fill > 1 else b"")
        head = struct.pack(">BHB", 0x47, first << 14 | pid, 0x30 if fill else 0x10)
        return bytes(step - 188) + head + field + body
    parts = [frame[i:i + 184] for i in range(0, len(frame), 184)]
    sound = packet(0x1100, b"\0\0\1\xbd" + b"\x55" * 180, True)
    return packet(0, bytes(20), True) + sound + b"".join(packet(0x1011, x, i == 0) + sound for i, x in enumerate(parts))


def ebml(kind, body):
    return kind + struct.pack(">Q", len(body) | 1 << 56) + body


def mkv(utc):
    ns = int((utc - U(2001, 1, 1)).total_seconds()) * 10**9
    head = ebml(b"\x1a\x45\xdf\xa3", ebml(b"\x42\x82", b"matroska") + ebml(b"\x42\x87", b"\x04") + ebml(b"\x42\x85", b"\x02"))
    info = ebml(b"\x15\x49\xa9\x66", ebml(b"\x2a\xd7\xb1", b"\x0f\x42\x40") + ebml(b"\x44\x61", struct.pack(">q", ns)))
    return head + ebml(b"\x18\x53\x80\x67", info)


# ------------------------------------------------------------------ collection

FILES = {}      # path -> (content, modified UTC, model, [(source, value)])
COPY_DAY = U(2023, 5, 12, 20, 0)
WARNINGS = {"traps/camera clock": "camera_clock", "traps/converted videos": "converted_videos",
            "traps/Trip 2012": "folder_year"}      # all other folders: none


def add(path, content, dates=(), modified=COPY_DAY, model=None):
    assert path not in FILES, path
    FILES[path] = (content, modified, model, [(s, v if isinstance(v, str) else iso(v)) for s, v in dates])


def z(d):
    return iso(d) + "Z"


def reader_files():
    """One file per format and special case. Folder "reader"."""
    d, e, p = U(2021, 5, 3, 14, 7, 9), U(2021, 5, 4, 8, 0, 0), U(2024, 1, 2, 3, 4, 5)
    r = "reader/"
    add(r + "original.jpg", photo(original=d, digitized=e, plain=p, model="Cam A"), [("exif_original", d), ("exif_digitized", e)], model="Cam A")
    add(r + "digitized.jpg", photo(digitized=e, plain=p), [("exif_digitized", e)])
    add(r + "only plain datetime.jpg", photo(plain=p))
    add(r + "nothing.jpg", photo(seed=1))
    add(r + "zero date.jpg", photo(original="0000:00:00 00:00:00", seed=2))
    add(r + "broken date.jpg", photo(original="2021:13:45 99:00:00", seed=3))
    add(r + "photo.png", photo("PNG", original=d), [("exif_original", d)])
    add(r + "photo.webp", photo("WEBP", original=d), [("exif_original", d)])
    add(r + "photo.tif", tiff(d), [("exif_original", d)])
    add(r + "photo.heic", heic(d, "Cam H"), [("exif_original", d)], model="Cam H")
    add(r + "photo.hif", heic(d, "Cam H"), [("exif_original", d)], model="Cam H")
    add(r + "photo.jxl", jxl(d), [("exif_original", d)])
    add(r + "photo.cr3", cr3("Cam C", d), [("exif_original", d)], model="Cam C")
    add(r + "photo.raf", raf(photo(original=d, digitized=e, model="Cam F")), [("exif_original", d), ("exif_digitized", e)], model="Cam F")
    for name, head in (("photo.orf", b"IIRO"), ("photo 2.orf", b"IIRS"), ("photo.rw2", b"IIU\0"), ("photo.pef", b"II*\0"), ("photo.srw", b"II*\0")):
        add(r + name, tiff_block("Cam O", d, head), [("exif_original", d)], model="Cam O")
    add(r + "photo date only in preview.rw2", tiff_block("Cam P", head=b"IIU\0", preview=photo(original=d)), [("exif_original", d)], model="Cam P")
    add(r + "old text.png", png_old(d, False), [("exif_original", d)])
    add(r + "old packed text.png", png_old(d, True), [("exif_original", d)])
    add(r + "png inside.jpg", photo("PNG", original=e), [("exif_original", e)])
    add(r + "cut off.jpg", photo(original=d)[:60])
    add(r + "empty.jpg", b"")
    add(r + "Größe [ä] 日本.jpg", photo(original=d, seed=4), [("exif_original", d)])
    add(r + "apple.mov", movie(U(2021, 5, 3, 12, 7, 9), "2021-05-03T14:07:09+0200"),
        [("video_apple", "2021-05-03T14:07:09+02:00"), ("video_header", z(U(2021, 5, 3, 12, 7, 9)))])
    add(r + "header.mp4", movie(U(2019, 12, 31, 23, 30), brand=b"isom"), [("video_header", z(U(2019, 12, 31, 23, 30)))])
    add(r + "header 64 bit.mp4", movie(U(2019, 12, 31, 23, 30), brand=b"isom", version=1), [("video_header", z(U(2019, 12, 31, 23, 30)))])
    add(r + "header from 1970.mp4", movie(U(2019, 12, 31, 23, 30), brand=b"isom", start=U(1970, 1, 1)), [("video_header", z(U(2019, 12, 31, 23, 30)))])
    add(r + "header zero.mp4", movie(None, brand=b"isom"))
    add(r + "phone.3gp", movie(U(2009, 1, 2, 10, 0), brand=b"3gp4"), [("video_header", z(U(2009, 1, 2, 10, 0)))])
    add(r + "video.mkv", mkv(U(2022, 6, 9, 10, 0)), [("video_header", z(U(2022, 6, 9, 10, 0)))])
    add(r + "camera.avi", avi(b"SAT AUG 23 10:11:12 2009\n\0"), [("avi_header", U(2009, 8, 23, 10, 11, 12))])
    add(r + "camera iso.avi", avi(b"2009-08-23 10:11:12\0"), [("avi_header", U(2009, 8, 23, 10, 11, 12))])
    add(r + "no date.avi", avi())
    add(r + "00001.MTS", camcorder(d), [("avchd", d)])
    add(r + "00002.m2ts", camcorder(U(2010, 1, 1, 0, 0, 1), split=True), [("avchd", U(2010, 1, 1, 0, 0, 1))])
    add(r + "00003.MTS", camcorder(U(2000, 10, 20, 0, 0, 0), step=188), [("avchd", U(2000, 10, 20))])
    add(r + "00004.MTS", camcorder(d, bad=True))
    add(r + "00005.MTS", b"G" + bytes(500))
    # File names. Day only: time 00:00:00. Unix times are UTC.
    for i, (name, dates) in enumerate({
        "IMG-20220819-WA0000.jpg": [("name_messenger", U(2022, 8, 19))],
        "IMG_20220619_144208.jpg": [("name", U(2022, 6, 19, 14, 42, 8))],
        "20220619_144208.jpg": [("name", U(2022, 6, 19, 14, 42, 8))],
        "PXL_20220619_124208123.jpg": [("name", U(2022, 6, 19, 12, 42, 8))],
        "Screenshot 2022-06-19 at 14.42.08.png": [("name", U(2022, 6, 19, 14, 42, 8))],
        "2022-06-19.jpg": [("name", U(2022, 6, 19))],
        "1599934548937.jpg": [("name_unix", z(U(2020, 9, 12, 18, 15, 48)))],
        "200006500658_382244.jpg": [], "IMG_20221399_000000.jpg": [], "IMG_0684.JPG": [],
        "35330905_063254.jpg": [], "invoice 120220819.jpg": [],
    }.items()):
        add(r + name, photo("PNG" if name.endswith("png") else "JPEG", seed=20 + i), dates)
    add(r + "RPReplay_Final1627145425.mov", movie(None), [("name_unix", z(U(2021, 7, 24, 16, 50, 25)))])


def series(folder, model, start_no, start, count, step_days, modified=None, prefix="IMG_", seed=0, step=2):
    """Photos of one camera with rising numbers. modified(day) returns the change date."""
    days = []
    for i in range(count):
        d = start + dt.timedelta(days=i * step_days)
        add(f"{folder}/{prefix}{start_no + step * i:04}.JPG", photo(original=d, model=model, seed=seed + i), [("exif_original", d)],
            modified(d) if modified else COPY_DAY, model)
        days.append(d)
    return days


def trap_files():
    """The traps from PLAN.md, each in its own folder. "answers" holds the month the automatic mode must choose."""
    answers = {}
    s = U(2021, 1, 10, 12)
    # Change date is right for every photo with a known date, so undated files may use it.
    series("traps/modified trusted", "Phone A", 100, s, 40, 6, modified=lambda d: d)
    for i, d in enumerate((U(2021, 2, 20, 12), U(2021, 6, 5, 12))):
        p = f"traps/modified trusted/saved {i}.jpg"
        add(p, photo(seed=200 + i), modified=d)
        answers[p] = ["modified", f"{d:%Y-%m}"]
    # Every change date is the day of copying.
    series("traps/copy day", "Phone A", 100, s, 40, 6)
    add("traps/copy day/saved.jpg", photo(seed=210))
    answers["traps/copy day/saved.jpg"] = [None, None]
    # Converted videos: header holds the day of conversion, the number shows the real month.
    days = series("traps/converted videos", "Phone A", 100, s, 40, 6)
    for i in range(3, 39, 3):
        p, c = f"traps/converted videos/IMG_{101 + 2 * i:04}.MP4", U(2022, 8, 25, 12) + dt.timedelta(minutes=-i)
        add(p, movie(c, brand=b"isom", seed=i), [("video_header", z(c))])
        if days[i].month == days[i + 1].month:
            answers[p] = ["neighbours", f"{days[i]:%Y-%m}"]
    # A few normal videos next to photos: the header is right and must stay in use.
    days = series("traps/normal videos", "Phone A", 100, s, 40, 6)
    for i in range(3, 39, 3):
        p, c = f"traps/normal videos/IMG_{101 + 2 * i:04}.MP4", days[i] + dt.timedelta(hours=1)
        add(p, movie(c, brand=b"isom", seed=100 + i), [("video_header", z(c))])
        answers[p] = ["video_header", f"{c:%Y-%m}"]
    # Many videos of a tablet with a single photo between the numbers of a phone: the header is right.
    series("traps/tablet videos", "Phone A", 900, U(2021, 12, 1, 12), 20, 1)
    tablet = U(2020, 1, 26, 12)
    add("traps/tablet videos/IMG_0921.JPG", photo(original=tablet, model="Tablet C", seed=90), [("exif_original", tablet)], model="Tablet C")
    for i in range(6):
        p, c = f"traps/tablet videos/IMG_{909 + 2 * i:04}.MP4", tablet - dt.timedelta(minutes=30 - i)
        add(p, movie(c, brand=b"isom", seed=500 + i), [("video_header", z(c))])
        answers[p] = ["video_header", "2020-01"]
    # Camera clock falls back to 1 January 2011 while the numbers rise.
    series("traps/camera clock", "Cam B", 1, U(2011, 9, 1, 12), 15, 4, prefix="PICT")
    series("traps/camera clock", "Cam B", 31, U(2011, 1, 1, 0, 5), 15, 4, prefix="PICT", seed=50)
    # The clock is wrong all the time. Only the folder name shows it.
    series("traps/Trip 2012", "Cam B", 1, U(2011, 1, 3, 12), 15, 4, prefix="PICT")
    series("traps/Trip 2013", "Cam B", 1, U(2013, 3, 3, 12), 15, 4, prefix="PICT")
    # New numbering after 9999: the date falls back although the number rises, but the clock is right.
    series("traps/new numbering", "Phone A", 9970, U(2021, 4, 1, 12), 15, 4)
    series("traps/new numbering", "Phone A", 1, U(2021, 7, 1, 12), 15, 4, seed=60)
    # Change of month: the trusted change date is more exact than the number.
    series("traps/change of month", "Phone A", 100, U(2021, 1, 1, 12), 40, 9, modified=lambda d: d)
    add("traps/change of month/IMG_0107.JPG", photo(seed=250), modified=U(2021, 1, 31, 12))    # nearest photo: 28 January or 6 February
    add("traps/change of month/IMG_0113.JPG", photo(seed=251), modified=U(2021, 2, 27, 12))    # nearest photo: 24 February or 5 March
    answers["traps/change of month/IMG_0107.JPG"] = ["modified", "2021-01"]
    answers["traps/change of month/IMG_0113.JPG"] = ["modified", "2021-02"]
    # Two devices with overlapping numbers: neighbours must come from the same series.
    series("traps/two devices", "Phone A", 800, U(2021, 11, 1, 12), 20, 1)
    series("traps/two devices", "Tablet C", 805, U(2019, 12, 1, 12), 10, 1, seed=70, step=4)
    p = "traps/two devices/IMG_0827.MP4"
    add(p, movie(None, brand=b"isom", seed=300))
    answers[p] = [None, None]               # 2021-11 or 2019-12: do not guess
    # Two photos of another device around the number must not count.
    series("traps/stray device", "Phone A", 800, U(2021, 11, 1, 12), 20, 1)
    series("traps/stray device", "Tablet C", 825, U(2019, 12, 24, 12), 2, 1, seed=70, step=4)
    p = "traps/stray device/IMG_0827.MP4"
    add(p, movie(None, brand=b"isom", seed=301))
    answers[p] = ["neighbours", "2021-11"]
    # Taken and copied in the same month: the change date looks right but is only the day of copying.
    series("traps/copied same month", "Phone A", 100, U(2021, 5, 1, 12), 28, 1, modified=lambda d: U(2021, 5, 29, 9))
    add("traps/copied same month/saved.jpg", photo(seed=220), modified=U(2021, 5, 29, 9))
    answers["traps/copied same month/saved.jpg"] = [None, None]
    # A party: many normal videos on one day are not converted. Copied the same evening, so the change date proves nothing.
    party, evening = U(2021, 5, 1, 12), U(2021, 5, 1, 22)
    times = series("traps/party", "Phone A", 100, party, 30, 1 / 96, modified=lambda d: evening)
    for i in range(5, 25, 2):
        p, c = f"traps/party/IMG_{101 + 2 * i:04}.MP4", times[i] + dt.timedelta(minutes=5)
        add(p, movie(c, brand=b"isom", seed=400 + i), [("video_header", z(c))], modified=evening)
        answers[p] = ["video_header", "2021-05"]
    add("traps/party/saved.jpg", photo(seed=230), modified=evening)
    answers["traps/party/saved.jpg"] = [None, None]
    # The same with large gaps between the numbers: no photo close enough to confirm, but nothing contradicts either.
    times = series("traps/large gaps", "Phone A", 100, party, 10, 1 / 24, step=60)
    for i in range(6):
        p, c = f"traps/large gaps/IMG_{130 + 60 * i:04}.MP4", times[i] + dt.timedelta(minutes=30)
        add(p, movie(c, brand=b"isom", seed=600 + i), [("video_header", z(c))])
        answers[p] = ["video_header", "2021-05"]
    # Too few photos to judge the change date.
    series("traps/few files", "Phone A", 100, U(2021, 3, 1, 12), 6, 9, modified=lambda d: d)
    add("traps/few files/saved.jpg", photo(seed=240), modified=U(2021, 4, 2, 12))
    answers["traps/few files/saved.jpg"] = [None, None]
    # Kodak and others: the number of the folder on the card, then the number of the picture.
    series("traps/folder number", "Cam K", 100, U(2008, 6, 3, 12), 12, 2, prefix="100_", seed=90)
    series("traps/folder number", "Cam K", 100, U(2009, 2, 3, 12), 12, 2, prefix="101_", seed=95)
    for n, month in (("100_0105", "2008-06"), ("101_0105", "2009-02"), ("102_0105", None)):
        add(f"traps/folder number/{n}.MOV", movie(None, seed=310 + int(n[:3])))
        answers[f"traps/folder number/{n}.MOV"] = ["neighbours" if month else None, month]
    # Numbers far apart in time say nothing about the month.
    series("traps/wide gap", "Phone A", 100, U(2020, 1, 1, 12), 10, 1)
    series("traps/wide gap", "Phone A", 200, U(2021, 1, 5, 12), 10, 1, seed=80)
    add("traps/wide gap/IMG_0150.MP4", movie(None, brand=b"isom", seed=302))
    answers["traps/wide gap/IMG_0150.MP4"] = [None, None]
    return answers


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    target = sys.argv[1]
    os.makedirs(target)                     # fails if it exists: never overwrite
    reader_files()
    answers = trap_files()
    for path, (content, modified, _, _) in FILES.items():
        p = os.path.join(target, *path.split("/"))
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "xb") as h:
            h.write(content)
        os.utime(p, (modified.replace(tzinfo=UTC).timestamp(),) * 2)
    out = {p: {"modified": z(m), "model": k, "dates": d} for p, (_, m, k, d) in sorted(FILES.items())}
    with open(os.path.join(target, "expected.json"), "x", encoding="utf-8", newline="\n") as h:
        json.dump({"files": out, "answers": answers, "warnings": WARNINGS}, h, ensure_ascii=False, indent=1)
    print(len(FILES), "files,", len(answers), "answers")


if __name__ == "__main__":
    main()
