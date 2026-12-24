//! Reads every date a photo or video contains. Files are opened read-only.
//!
//! Damaged metadata never stops the search: the file then counts as one without metadata, and its name can still help.
//! Only errors of the drive (file locked, drive gone) are reported.

use crate::date::{Date, Zone};
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

pub const RAW: &[&str] =
    &["dng", "cr2", "cr3", "nef", "nrw", "arw", "raf", "orf", "ori", "rw2", "rwl", "pef", "srw", "3fr", "gpr"];
pub const IMAGE: &[&str] =
    &["jpg", "jpeg", "jpe", "png", "webp", "heic", "heif", "hif", "avif", "jxl", "tif", "tiff", "gif", "bmp"];
pub const VIDEO: &[&str] = &["mov", "mp4", "m4v", "3gp", "avi", "mkv", "webm", "mts", "m2ts", "mpg", "mpeg", "wmv"];
pub const SIDECAR: &[&str] = &["aae", "xmp"];

/// Largest metadata block that is read.
const LIMIT: u64 = 1 << 20;
/// A preview picture can hold metadata with a preview picture again. Real files need two levels.
const DEPTH: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    ExifOriginal,
    ExifDigitized,
    VideoApple,
    VideoHeader,
    Avchd,
    AviHeader,
    Name,
    /// Day on which a messenger sent the file, not the day it was taken.
    NameMessenger,
    NameUnix,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::ExifOriginal => "exif_original",
            Source::ExifDigitized => "exif_digitized",
            Source::VideoApple => "video_apple",
            Source::VideoHeader => "video_header",
            Source::Avchd => "avchd",
            Source::AviHeader => "avi_header",
            Source::Name => "name",
            Source::NameMessenger => "name_messenger",
            Source::NameUnix => "name_unix",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Photo,
    Video,
    Sidecar,
    Other,
}

pub fn kind(path: &Path) -> Kind {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let is_in = |list: &[&str]| list.contains(&ext.as_str());
    if is_in(IMAGE) || is_in(RAW) {
        Kind::Photo
    } else if is_in(VIDEO) {
        Kind::Video
    } else if is_in(SIDECAR) {
        Kind::Sidecar
    } else {
        Kind::Other
    }
}

/// Camera and dates in reading order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub model: Option<String>,
    pub dates: Vec<(Source, Date)>,
}

pub fn read(path: &Path) -> io::Result<Found> {
    let mut input = Input::new(File::open(path)?)?;
    let result = match kind(path) {
        Kind::Photo => photo(&mut input),
        Kind::Video => video(&mut input).map(|dates| Found { model: None, dates }),
        Kind::Sidecar | Kind::Other => Ok(Found::default()),
    };
    let mut found = match result {
        Ok(found) => found,
        Err(Fail::Damaged) => Found::default(),
        Err(Fail::Io(e)) => return Err(e),
    };
    let stem = path.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
    found.dates.extend(file_name(&stem));
    Ok(found)
}

// ------------------------------------------------------------------ helpers

enum Fail {
    Damaged,
    Io(io::Error),
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        Fail::Io(e)
    }
}

type Res<T> = Result<T, Fail>;

/// Returns the bytes at a position, fewer at the end of the data.
type Get<'a> = &'a mut dyn FnMut(u64, u64) -> Res<Vec<u8>>;

struct Input<R> {
    data: R,
    size: u64,
    /// Last small part that was read. Most reads are a few bytes, one after the other.
    part: Vec<u8>,
    part_at: u64,
}

impl<R: Read + Seek> Input<R> {
    fn new(mut data: R) -> io::Result<Self> {
        let size = data.seek(SeekFrom::End(0))?;
        Ok(Input { data, size, part: Vec::new(), part_at: 0 })
    }

    fn load(&mut self, at: u64, n: u64) -> Res<Vec<u8>> {
        let mut b = Vec::new();
        if at < self.size {
            self.data.seek(SeekFrom::Start(at))?;
            (&mut self.data).take(n).read_to_end(&mut b)?;
        }
        Ok(b)
    }

    fn get(&mut self, at: u64, n: u64) -> Res<Vec<u8>> {
        const PART: u64 = 4096;
        if n > PART {
            return self.load(at, n);
        }
        let end = at.saturating_add(n).min(self.size);
        if at < self.part_at || end > self.part_at + self.part.len() as u64 {
            self.part = self.load(at, PART)?;
            self.part_at = at;
        }
        Ok(cut(&self.part, at - self.part_at, n).to_vec())
    }

    /// The part from a to e, at most LIMIT.
    fn body(&mut self, a: u64, e: u64) -> Res<Vec<u8>> {
        self.get(a, e.saturating_sub(a).min(LIMIT))
    }
}

/// Like get for bytes in memory: shorter or empty at the end.
fn cut(b: &[u8], at: u64, n: u64) -> &[u8] {
    let len = b.len() as u64;
    let start = at.min(len);
    &b[start as usize..at.saturating_add(n).min(len) as usize]
}

fn array<const N: usize>(b: &[u8], at: usize) -> Res<[u8; N]> {
    let part = at.checked_add(N).and_then(|end| b.get(at..end));
    part.and_then(|p| p.try_into().ok()).ok_or(Fail::Damaged)
}

fn be16(b: &[u8], at: usize) -> Res<u16> {
    array(b, at).map(u16::from_be_bytes)
}

fn be32(b: &[u8], at: usize) -> Res<u32> {
    array(b, at).map(u32::from_be_bytes)
}

fn be64(b: &[u8], at: usize) -> Res<u64> {
    array(b, at).map(u64::from_be_bytes)
}

fn find(b: &[u8], wanted: &[u8]) -> Option<usize> {
    b.windows(wanted.len()).position(|w| w == wanted)
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

fn latin1(b: &[u8]) -> String {
    let text: String = b.iter().map(|&c| char::from(c)).collect();
    text.trim_matches(is_space).to_string()
}

/// Walks through text from left to right.
#[derive(Clone, Copy)]
struct Scan<'a>(&'a [u8]);

impl<'a> Scan<'a> {
    fn digits(&mut self, n: usize) -> Option<u32> {
        let part = self.0.get(..n)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.0 = &self.0[n..];
        part.iter().try_fold(0u32, |v, c| v.checked_mul(10)?.checked_add(u32::from(c - b'0')))
    }

    /// One of these characters.
    fn one(&mut self, of: &[u8]) -> Option<u8> {
        let c = *self.0.first()?;
        of.contains(&c).then(|| {
            self.0 = &self.0[1..];
            c
        })
    }

    /// As many of these characters as possible. Returns how many.
    fn many(&mut self, of: &[u8]) -> usize {
        let n = self.0.iter().take_while(|c| of.contains(c)).count();
        self.0 = &self.0[n..];
        n
    }

    fn word(&mut self, w: &[u8]) -> Option<()> {
        self.0 = self.0.strip_prefix(w)?;
        Some(())
    }

    fn digit_next(&self) -> bool {
        self.0.first().is_some_and(u8::is_ascii_digit)
    }
}

/// A date at the start of the text, with or without time: 2021:05:03 14:07:09
fn from_text(s: &str) -> Option<Date> {
    let mut s = Scan(s.trim_start_matches(is_space).as_bytes());
    let year = s.digits(4)?;
    s.one(b":-/.")?;
    let month = s.digits(2)?;
    s.one(b":-/.")?;
    let day = s.digits(2)?;
    let time = |mut s: Scan| {
        if s.many(b" T") == 0 {
            return None;
        }
        let hour = s.digits(2)?;
        s.one(b":")?;
        let minute = s.digits(2)?;
        let second = s.one(b":").and_then(|_| s.digits(2)).unwrap_or(0);
        Some([hour, minute, second])
    };
    let [hour, minute, second] = time(s).unwrap_or_default();
    Date::local([year, month, day, hour, minute, second])
}

// ------------------------------------------------------------------ EXIF

struct Entry {
    count: u32,
    value: u32,
    inline: [u8; 4],
}

/// Reads a TIFF/EXIF block. RAW files of some makers differ only in the first bytes.
fn tiff(get: Get, depth: u8) -> Res<Found> {
    let head = get(0, 8)?;
    if head.len() < 8 || !(head.starts_with(b"II") || head.starts_with(b"MM")) {
        return Ok(Found::default());
    }
    let little = head[0] == b'I';
    let u16_at =
        |b: &[u8], at: usize| -> Res<u16> { array(b, at).map(if little { u16::from_le_bytes } else { u16::from_be_bytes }) };
    let u32_at =
        |b: &[u8], at: usize| -> Res<u32> { array(b, at).map(if little { u32::from_le_bytes } else { u32::from_be_bytes }) };

    let add_directory = |get: Get, at: u32, into: &mut HashMap<u16, Entry>| -> Res<()> {
        let n = u16_at(&get(u64::from(at), 2)?, 0).unwrap_or(0);
        for e in get(u64::from(at) + 2, 12 * u64::from(n))?.as_chunks::<12>().0 {
            into.insert(u16_at(e, 0)?, Entry { count: u32_at(e, 4)?, value: u32_at(e, 8)?, inline: array(e, 8)? });
        }
        Ok(())
    };
    let text = |get: Get, e: &Entry| -> Res<String> {
        let b = match e.count {
            0..=4 => e.inline[..e.count as usize].to_vec(),
            n => get(u64::from(e.value), u64::from(n.min(200)))?,
        };
        Ok(latin1(b.split(|&c| c == 0).next().unwrap_or_default()))
    };

    let mut tags = HashMap::new();
    add_directory(get, u32_at(&head, 4)?, &mut tags)?;
    let mut found = Found::default();
    if let Some(e) = tags.get(&0x0110) {
        found.model = Some(text(get, e)?).filter(|m| !m.is_empty());
    }
    let preview = tags.get(&0x002E).map(|e| (u64::from(e.value), u64::from(e.count)));
    if let Some(at) = tags.get(&0x8769).map(|e| e.value) {
        add_directory(get, at, &mut tags)?;
    }
    for (tag, source) in [(0x9003, Source::ExifOriginal), (0x9004, Source::ExifDigitized)] {
        if let Some(e) = tags.get(&tag)
            && let Some(date) = from_text(&text(get, e)?)
        {
            found.dates.push((source, date));
        }
    }
    // Older Panasonic: only the preview picture has the date.
    if found.dates.is_empty()
        && head.starts_with(b"IIU\0")
        && let Some((at, n)) = preview
    {
        let inner = jpeg(&mut |pos, k| get(at.saturating_add(pos), k.min(n.saturating_sub(pos))), depth)?;
        found.model = found.model.or(inner.model);
        found.dates = inner.dates;
    }
    Ok(found)
}

fn block(b: &[u8], depth: u8) -> Res<Found> {
    let depth = depth.checked_sub(1).ok_or(Fail::Damaged)?;
    let b = if b.starts_with(b"Exif") { b.get(6..).unwrap_or_default() } else { b };
    tiff(&mut |at, n| Ok(cut(b, at, n).to_vec()), depth)
}

fn jpeg(get: Get, depth: u8) -> Res<Found> {
    let mut pos = 2;
    loop {
        let s = get(pos, 4)?;
        if s.len() < 4 || s[0] != 0xFF || matches!(s[1], 0xDA | 0xD9) {
            return Ok(Found::default());
        }
        if s[1] == 0xFF {
            pos += 1;
            continue;
        }
        let n = u64::from(be16(&s, 2)?);
        if s[1] == 0xE1 {
            let b = get(pos + 4, n.saturating_sub(2))?;
            if b.starts_with(b"Exif") {
                return block(&b, depth);
            }
        }
        pos += 2 + n;
    }
}

/// EXIF as hexadecimal text, written by older versions of ImageMagick.
fn png_text(b: &[u8], packed: bool) -> Option<Found> {
    let end = b.iter().position(|&c| c == 0)?;
    if !matches!(&b[..end], b"Raw profile type exif" | b"Raw profile type APP1") {
        return None;
    }
    let mut b = b[end + 1..].to_vec();
    if packed {
        let mut text = Vec::new();
        let result = flate2::read::ZlibDecoder::new(b.get(1..)?).take(LIMIT).read_to_end(&mut text);
        // A block that is cut off still counts, a wrong one does not.
        if result.is_err_and(|e| e.kind() != io::ErrorKind::UnexpectedEof) {
            return None;
        }
        b = text;
    }
    // Two words (type and length), then the digits.
    let space = |c: &u8| matches!(c, b' ' | 9..=13);
    let mut rest = &b[..];
    for _ in 0..2 {
        rest = &rest[rest.iter().position(|c| !space(c))?..];
        rest = &rest[rest.iter().position(space)?..];
    }
    let mut raw = Vec::with_capacity(rest.len() / 2);
    for part in rest.split(space) {
        let (pairs, odd) = part.as_chunks::<2>();
        if !odd.is_empty() {
            return None;
        }
        for [a, b] in pairs {
            let digit = |c: &u8| char::from(*c).to_digit(16);
            raw.push((digit(a)? << 4 | digit(b)?) as u8);
        }
    }
    if ![b"Exif", b"II*\0", b"MM\0*"].iter().any(|s| raw.starts_with(*s)) {
        return None;
    }
    block(&raw, DEPTH).ok().filter(|f| !f.dates.is_empty())
}

fn photo<R: Read + Seek>(h: &mut Input<R>) -> Res<Found> {
    let head = h.get(0, 16)?;
    if head.starts_with(b"\xff\xd8") {
        return jpeg(&mut |at, n| h.get(at, n.min(LIMIT)), DEPTH);
    }
    if head == b"FUJIFILMCCD-RAW " {
        // RAF: the preview picture has all dates.
        let start = u64::from(be32(&h.get(84, 4)?, 0)?);
        return jpeg(&mut |at, n| h.get(start + at, n.min(LIMIT)), DEPTH);
    }
    let png = head.starts_with(b"\x89PNG\r\n\x1a\n");
    if png || head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        return chunks(h, png);
    }
    // TIFF, three times Olympus, Panasonic
    if [b"II*\0", b"MM\0*", b"IIRO", b"IIRS", b"MMOR", b"IIU\0"].iter().any(|s| head.starts_with(*s)) {
        return tiff(&mut |at, n| h.get(at, n.min(LIMIT)), DEPTH);
    }
    if head.get(4..12) == Some(b"ftypcrx ") {
        return canon(h);
    }
    match head.get(4..8) {
        Some(b"ftyp") => heif(h),
        Some(b"JXL ") => {
            let mut boxes = Atoms::new(0, h.size);
            while let Some((kind, a, e)) = boxes.next(h)? {
                if &kind == b"Exif" {
                    return shifted(&h.body(a, e)?);
                }
            }
            Ok(Found::default())
        }
        _ => Ok(Found::default()),
    }
}

/// PNG and WebP are a row of named parts.
fn chunks<R: Read + Seek>(h: &mut Input<R>, png: bool) -> Res<Found> {
    let mut pos: u64 = if png { 8 } else { 12 };
    loop {
        let s = h.get(pos, 8)?;
        if s.len() < 8 {
            return Ok(Found::default());
        }
        let (n, kind) = if png { (be32(&s, 0)?, &s[4..]) } else { (u32::from_le_bytes(array(&s, 4)?), &s[..4]) };
        let n = u64::from(n);
        if matches!(kind, b"eXIf" | b"EXIF") {
            return block(&h.get(pos + 8, n.min(LIMIT))?, DEPTH);
        }
        if matches!(kind, b"tEXt" | b"zTXt")
            && let Some(found) = png_text(&h.get(pos + 8, n.min(LIMIT))?, kind == b"zTXt")
        {
            return Ok(found);
        }
        pos += if png { 12 + n } else { 8 + n + n % 2 };
    }
}

/// An EXIF block that starts with the number of bytes to skip.
fn shifted(b: &[u8]) -> Res<Found> {
    let skip = u64::from(be32(b, 0)?);
    block(cut(b, 4 + skip, LIMIT), DEPTH)
}

/// CR3: a box of Canon inside moov holds the camera (CMT1) and the dates (CMT2) as two separate TIFF blocks.
fn canon<R: Read + Seek>(h: &mut Input<R>) -> Res<Found> {
    const CANON: &[u8] = b"\x85\xc0\xb6\x87\x82\x0f\x11\xe0\x81\x11\xf4\xce\x46\x2b\x6a\x48";
    let mut found = Found::default();
    let Some((a, e)) = first(h, b"moov")? else {
        return Ok(found);
    };
    let mut inner = Atoms::new(a, e);
    while let Some((kind, a, e)) = inner.next(h)? {
        if &kind != b"uuid" || h.get(a, 16)? != CANON {
            continue;
        }
        let mut parts = Atoms::new(a + 16, e);
        while let Some((kind, a, e)) = parts.next(h)? {
            if matches!(&kind, b"CMT1" | b"CMT2") {
                let part = block(&h.body(a, e)?, DEPTH)?;
                found.model = found.model.or(part.model);
                if found.dates.is_empty() {
                    found.dates = part.dates;
                }
            }
        }
    }
    Ok(found)
}

/// HEIC/AVIF: the item list names an item of type Exif, the location list says where it is.
fn heif<R: Read + Seek>(h: &mut Input<R>) -> Res<Found> {
    let mut boxes = Atoms::new(0, h.size);
    while let Some((kind, a, e)) = boxes.next(h)? {
        if &kind != b"meta" {
            continue;
        }
        let (mut ids, mut places) = (BTreeSet::new(), HashMap::new());
        let mut inner = Atoms::new(a + 4, e);
        while let Some((kind, a, e)) = inner.next(h)? {
            match &kind {
                b"iinf" => ids.extend(exif_items(&h.body(a, e)?)?),
                b"iloc" => places = locations(&h.body(a, e)?)?,
                _ => {}
            }
        }
        for id in ids {
            if let Some(&(at, n)) = places.get(&id)
                && at < h.size
            {
                return shifted(&h.get(at, n.min(LIMIT))?);
            }
        }
    }
    Ok(Found::default())
}

fn exif_items(b: &[u8]) -> Res<Vec<u32>> {
    let mut ids = Vec::new();
    let mut pos = if *b.first().ok_or(Fail::Damaged)? == 0 { 6 } else { 8 };
    while pos + 8 <= b.len() {
        let n = be32(b, pos)? as usize;
        if n < 8 {
            break;
        }
        match b.get(pos + 8).ok_or(Fail::Damaged)? {
            2 if b.get(pos + 16..pos + 20) == Some(b"Exif") => ids.push(u32::from(be16(b, pos + 12)?)),
            3 if b.get(pos + 18..pos + 22) == Some(b"Exif") => ids.push(be32(b, pos + 12)?),
            _ => {}
        }
        pos = pos.saturating_add(n);
    }
    Ok(ids)
}

/// Item number -> position and length of its first part.
fn locations(b: &[u8]) -> Res<HashMap<u32, (u64, u64)>> {
    let version = *b.first().ok_or(Fail::Damaged)?;
    let sizes = be16(b, 4)?;
    let nibble = |shift: u16| usize::from(sizes >> shift & 15);
    let (offset, length, base) = (nibble(12), nibble(8), nibble(4));
    let index = if version > 0 { nibble(0) } else { 0 };
    let wide = if version == 2 { 4 } else { 2 };
    let mut pos = 6;
    // Numbers can have up to 15 bytes. Too large ones lie behind the end of every file.
    let mut number = |n: usize| -> Option<u64> {
        let part = b.get(pos..pos + n)?;
        pos += n;
        Some(part.iter().fold(0u64, |v, &c| if v >> 56 == 0 { v << 8 | u64::from(c) } else { u64::MAX }))
    };
    let mut places = HashMap::new();
    let mut list = || -> Option<()> {
        for _ in 0..number(wide)? {
            let item = number(wide)? as u32;
            let method = if version > 0 { number(2)? & 15 } else { 0 };
            number(2)?;
            let start = number(base)?;
            for k in 0..number(2)? {
                number(index)?;
                let (at, n) = (number(offset)?, number(length)?);
                if k == 0 && method == 0 {
                    places.insert(item, (start.saturating_add(at), n));
                }
                if index + offset + length == 0 {
                    break;
                }
            }
        }
        Some(())
    };
    list(); // A list that is cut off still names the items before.
    Ok(places)
}

// ------------------------------------------------------------------ videos

/// The boxes of MP4, MOV, HEIC, CR3 and JXL: name, start and end of the content.
struct Atoms {
    pos: u64,
    end: u64,
}

impl Atoms {
    fn new(pos: u64, end: u64) -> Self {
        Atoms { pos, end }
    }

    fn next<R: Read + Seek>(&mut self, h: &mut Input<R>) -> Res<Option<([u8; 4], u64, u64)>> {
        if self.pos.saturating_add(8) > self.end {
            return Ok(None);
        }
        let s = h.get(self.pos, 16)?;
        if s.len() < 8 {
            return Ok(None);
        }
        let (n, head) = match be32(&s, 0)? {
            1 if s.len() == 16 => (be64(&s, 8)?, 16),
            0 => (self.end - self.pos, 8),
            n => (u64::from(n), 8),
        };
        if n < head {
            return Ok(None);
        }
        let start = self.pos + head;
        self.pos = self.pos.saturating_add(n);
        Ok(Some((array(&s, 4)?, start, self.pos.min(self.end))))
    }
}

/// Start and end of the first box with this name.
fn first<R: Read + Seek>(h: &mut Input<R>, name: &[u8; 4]) -> Res<Option<(u64, u64)>> {
    let mut boxes = Atoms::new(0, h.size);
    while let Some((kind, a, e)) = boxes.next(h)? {
        if &kind == name {
            return Ok(Some((a, e)));
        }
    }
    Ok(None)
}

fn video<R: Read + Seek>(h: &mut Input<R>) -> Res<Vec<(Source, Date)>> {
    let head = h.get(0, 12)?;
    if head.starts_with(b"RIFF") {
        return avi(h);
    }
    if head.starts_with(b"\x1a\x45\xdf\xa3") {
        return matroska(h);
    }
    if head.first() == Some(&b'G') || head.get(4) == Some(&b'G') && head.get(4..8) != Some(b"GIF8") {
        return transport(h);
    }
    let (mut apple, mut header) = (Vec::new(), Vec::new());
    let Some((a, e)) = first(h, b"moov")? else {
        return Ok(apple);
    };
    let mut inner = Atoms::new(a, e);
    while let Some((kind, a, e)) = inner.next(h)? {
        match &kind {
            b"mvhd" => {
                let b = h.get(a, 12)?;
                let raw = if b.first() == Some(&1) { be64(&b, 4)? } else { u64::from(be32(&b, 4)?) };
                if raw > 0 {
                    // Counted from 1904. Some programs count from 1970 by mistake, no video is older than that.
                    let seconds = i64::try_from(raw.checked_sub(2_082_844_800).unwrap_or(raw)).ok();
                    header.extend(seconds.and_then(Date::unix).map(|d| (Source::VideoHeader, d)));
                }
            }
            b"meta" | b"udta" => {
                let b = h.body(a, e)?;
                if find(&b, b"com.apple.quicktime.creationdate").is_some() {
                    let list = find(&b, b"ilst").unwrap_or(0);
                    apple.extend(apple_date(&b[list..]).map(|d| (Source::VideoApple, d)));
                }
            }
            _ => {}
        }
    }
    apple.append(&mut header);
    Ok(apple)
}

/// Local time with zone as Apple writes it: 2021-05-03T14:07:09+0200
fn apple_date(b: &[u8]) -> Option<Date> {
    let parse = |at: usize| {
        let text = Scan(b.get(at..at + 19)?);
        let mut s = text;
        s.digits(4)?;
        for c in [b"-", b"-", b"T", b":", b":"] {
            s.one(c)?;
            s.digits(2)?;
        }
        let mut s = Scan(&b[at + 19..]);
        let sign = if s.one(b"+-")? == b'-' { -1 } else { 1 };
        let hours = s.digits(2)?;
        s.one(b":");
        Some((text, sign, hours, s.digits(2)?))
    };
    let (text, sign, hours, minutes) = (0..b.len()).find_map(parse)?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    let date = from_text(std::str::from_utf8(text.0).ok()?)?;
    Some(Date { zone: Zone::Offset(sign * (hours * 60 + minutes) as i16), ..date })
}

/// MTS/M2TS of camcorders (AVCHD): the video stream repeats a block with the local recording time in every key frame.
fn transport<R: Read + Seek>(h: &mut Input<R>) -> Res<Vec<(Source, Date)>> {
    const MARK: &[u8] = b"\x17\xee\x8c\x60\xf8\x4d\x11\xd9\x8c\xd6\x08\x00\x20\x0c\x9a\x66MDPM";
    for amount in [LIMIT, 8 * LIMIT] {
        let b = h.get(0, amount)?;
        let sync = |at: usize| b.get(at) == Some(&b'G');
        let Some((lead, step)) = [(4, 192), (0, 188)].into_iter().find(|&(lead, step)| sync(lead) && sync(lead + step)) else {
            return Ok(Vec::new());
        };
        let mut streams: Vec<(u16, Vec<u8>)> = Vec::new();
        for p in b[lead..].chunks(step).filter_map(|p| p.get(..188)) {
            if p[0] != b'G' {
                break;
            }
            let start = 4 + if p[3] & 0x20 != 0 { 1 + usize::from(p[4]) } else { 0 };
            if p[3] & 0x10 != 0 {
                let id = u16::from(p[1] & 0x1F) << 8 | u16::from(p[2]);
                let body = p.get(start..).unwrap_or_default();
                match streams.iter_mut().find(|s| s.0 == id) {
                    Some(s) => s.1.extend_from_slice(body),
                    None => streams.push((id, body.to_vec())),
                }
            }
        }
        for (_, s) in &streams {
            if let Some(at) = find(s, MARK)
                && let Some(date) = camcorder_time(cut(s, at as u64 + 20, 1480))
            {
                return Ok(date.map(|d| (Source::Avchd, d)).into_iter().collect());
            }
        }
        if (b.len() as u64) < amount {
            break;
        }
    }
    Ok(Vec::new())
}

/// A row of entries, each a tag and four bytes. None: no time in here. Some(None): the camera had no valid time.
fn camcorder_time(b: &[u8]) -> Option<Option<Date>> {
    let s = unmark(b);
    let entries = s.get(1..)?.as_chunks::<5>().0;
    let entries = &entries[..entries.len().min(usize::from(s[0]))];
    let tag = |t: u8| entries.iter().rev().find(|e| e[0] == t);
    let (day, time) = (tag(0x18)?, tag(0x19)?);
    // Digits are stored as they are read: 20 08 12 | 31 23 16 24
    let digits = [day[2], day[3], day[4], time[1], time[2], time[3], time[4]];
    let mut two = digits.iter().map(|c| (c >> 4 < 10 && c & 15 < 10).then(|| u32::from(c >> 4) * 10 + u32::from(c & 15)));
    let mut next = || two.next().flatten();
    Some((|| Date::local([next()? * 100 + next()?, next()?, next()?, next()?, next()?, next()?]))())
}

/// Removes the 3 that a video stream puts after double zeros.
fn unmark(b: &[u8]) -> Vec<u8> {
    let (mut out, mut pos) = (Vec::with_capacity(b.len()), 0);
    while pos < b.len() {
        if b[pos..].starts_with(b"\0\0\x03") {
            out.extend(b"\0\0");
            pos += 3;
        } else {
            out.push(b[pos]);
            pos += 1;
        }
    }
    out
}

fn avi<R: Read + Seek>(h: &mut Input<R>) -> Res<Vec<(Source, Date)>> {
    let b = h.get(0, 1 << 16)?;
    let b = &b[..find(&b, b"movi").unwrap_or(b.len())];
    let idit = (0..b.len()).find_map(|at| {
        let text = b[at..].strip_prefix(b"IDIT")?.get(4..)?;
        let n = text.iter().take(40).take_while(|&&c| c != 0).count();
        (n >= 10).then(|| &text[..n])
    });
    let date = match idit {
        Some(text) => {
            let text = latin1(text);
            from_text(&text).or_else(|| weekday_first(&text))
        }
        None => {
            let mut at = 0;
            loop {
                let Some(part) = b.get(at..at + 19) else { break None };
                let mut s = Scan(part);
                let shape = (|| {
                    s.digits(4)?;
                    for c in [&b":-/"[..], b":-/", b" T", b":", b":"] {
                        s.one(c)?;
                        s.digits(2)?;
                    }
                    Some(())
                })();
                let date = shape.and_then(|()| from_text(std::str::from_utf8(part).ok()?));
                if date.is_some() {
                    break date;
                }
                at += if shape.is_some() { 19 } else { 1 };
            }
        }
    };
    Ok(date.map(|d| (Source::AviHeader, d)).into_iter().collect())
}

/// SAT AUG 23 10:11:12 2009
fn weekday_first(text: &str) -> Option<Date> {
    const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
    let (weekday, rest) = text.split_once(' ')?;
    if weekday.chars().count() != 3 || !weekday.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let name = rest.get(..3)?.to_uppercase();
    let month = MONTHS.iter().position(|m| *m == name)? as u32 + 1;
    let mut s = Scan(&rest.as_bytes()[3..]);
    if s.many(b" ") == 0 {
        return None;
    }
    let n = s.0.iter().take_while(|c| c.is_ascii_digit()).count();
    let day = s.digits(n.max(1))?;
    s.one(b" ")?;
    let hour = s.digits(2)?;
    s.one(b":")?;
    let minute = s.digits(2)?;
    s.one(b":")?;
    let second = s.digits(2)?;
    s.one(b" ")?;
    Date::local([s.digits(4)?, month, day, hour, minute, second])
}

fn matroska<R: Read + Seek>(h: &mut Input<R>) -> Res<Vec<(Source, Date)>> {
    let mut place = (0, h.size);
    for wanted in [&b"\x18\x53\x80\x67"[..], b"\x15\x49\xa9\x66", b"\x44\x61"] {
        let (mut pos, end) = place;
        place = loop {
            if pos >= end {
                return Ok(Vec::new());
            }
            let Some((id, start, n)) = element(h, pos)? else {
                return Ok(Vec::new());
            };
            if id == wanted {
                break (start, start.saturating_add(n).min(end));
            }
            pos = start.saturating_add(n);
        };
    }
    let b = h.get(place.0, place.1.saturating_sub(place.0).min(9))?;
    if b.len() != 8 {
        return Ok(Vec::new());
    }
    let seconds = (be64(&b, 0)? as i64).div_euclid(1_000_000_000) + 978_307_200;
    Ok(Date::unix(seconds).map(|d| (Source::VideoHeader, d)).into_iter().collect())
}

/// Name, start and length of the element at this position. The number of leading zero bits says how long name and length are.
fn element<R: Read + Seek>(h: &mut Input<R>, pos: u64) -> Res<Option<(Vec<u8>, u64, u64)>> {
    let b = h.get(pos, 12)?;
    let width = |at: usize| b.get(at).filter(|&&c| c != 0).map(|c| c.leading_zeros() as usize + 1);
    let Some(k) = width(0) else { return Ok(None) };
    let Some(n) = width(k) else { return Ok(None) };
    let mask = (1u64 << (7 * n)) - 1;
    let value = b[k..].iter().take(n).fold(0u64, |v, &c| v << 8 | u64::from(c)) & mask;
    let start = pos + (k + n) as u64;
    let length = if value == mask { h.size.saturating_sub(start) } else { value };
    Ok(Some((b[..k].to_vec(), start, length)))
}

// ------------------------------------------------------------------ file name

fn file_name(stem: &str) -> Option<(Source, Date)> {
    let b = stem.as_bytes();
    let calendar = (0..b.len()).filter(|&i| i == 0 || !b[i - 1].is_ascii_digit()).find_map(|i| calendar(Scan(&b[i..])));
    if let Some((day, time)) = calendar
        && let Some(date) = Date::local([day[0], day[1], day[2], 0, 0, 0])
    {
        let messenger = (0..b.len()).any(|i| b[i..].strip_prefix(b"-WA").is_some_and(|r| Scan(r).digit_next()));
        if messenger {
            return Some((Source::NameMessenger, date));
        }
        let full = time.and_then(|t| Date::local([day[0], day[1], day[2], t[0], t[1], t[2]]));
        return Some((Source::Name, full.unwrap_or(date)));
    }
    let seconds = unix_name(b).filter(|s| (946_684_800..2_524_608_000).contains(s))?;
    Some((Source::NameUnix, Date::unix(seconds)?))
}

/// Year, month and day with the same or no separator, then a time or anything but a digit.
fn calendar(mut s: Scan) -> Option<([u32; 3], Option<[u32; 3]>)> {
    let year = s.digits(4).filter(|y| (1980..2100).contains(y))?;
    let separator = s.one(b"-_.");
    let month = s.digits(2)?;
    if let Some(c) = separator {
        s.one(&[c])?;
    }
    let day = s.digits(2)?;
    let clock = |mut s: Scan| {
        let mut next = |last: bool| {
            let v = s.digits(2);
            if !last {
                s.one(b".:_-");
            }
            v
        };
        Some([next(false)?, next(false)?, next(true)?])
    };
    let direct = |mut s: Scan| {
        s.many(b" _T-");
        clock(s)
    };
    let with_word = |mut s: Scan| {
        if s.many(b" _") == 0 {
            return None;
        }
        s.word(b"at").or_else(|| s.word(b"um"))?;
        if s.many(b" _") == 0 {
            return None;
        }
        clock(s)
    };
    let time = direct(s).or_else(|| with_word(s));
    (time.is_some() || !s.digit_next()).then_some(([year, month, day], time))
}

/// Seconds since 1970 in names of screen recordings, or milliseconds as the whole name.
fn unix_name(b: &[u8]) -> Option<i64> {
    let number = |s: &mut Scan| Some(i64::from(s.digits(5)?) * 100_000 + i64::from(s.digits(5)?));
    for start in [&b"RPReplay_Final"[..], b"FinalVideo_"] {
        if let Some(rest) = b.strip_prefix(start) {
            let mut s = Scan(rest);
            if let Some(v) = number(&mut s)
                && !s.digit_next()
            {
                return Some(v);
            }
        }
    }
    let mut s = Scan(b.strip_prefix(b"export_").unwrap_or(b));
    let v = number(&mut s)?;
    s.digits(3)?;
    (!s.digit_next()).then_some(v)
}
