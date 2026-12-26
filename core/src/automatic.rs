//! Automatic mode: decides which date of a file can be trusted. No file is opened here.
//!
//! The decision is made per folder and camera, because the same source can be right in one folder and wrong in the next.

use crate::date::{DAY, Date, Time};
use crate::reader::{self, Kind, Source};
use jiff::tz::TimeZone;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

// Limits, checked against the traps in testdata.
const FIRST_YEAR: i64 = 1990;
/// Files with a capture date needed to judge the change date.
const TRUST_MIN_FILES: usize = 20;
/// Percentage whose change date is the capture day (one day of tolerance).
const TRUST_PERCENT: usize = 95;
/// Different capture days needed.
const TRUST_MIN_DAYS: usize = 3;
/// Photos a device needs in the folder before its numbers count.
const SERIES_MIN: usize = 5;
/// Largest time between the two neighbours.
const NEIGHBOUR_MAX: i64 = 62 * DAY;
/// Videos on one conversion day. More than half of them must contradict the numbers.
const CONVERTED_MIN: usize = 5;
/// A photo this close in number, taken the same day, confirms the header of a video.
const CONFIRM_NUMBERS: u32 = 20;
/// The date falls back although the number rises ...
const CLOCK_JUMP: i64 = 30 * DAY;
/// ... and lands on the first days of a year, where cameras start after a reset.
const CLOCK_START_DAYS: u32 = 3;

/// What is known about a file before the decision.
#[derive(Clone, Debug)]
pub struct FileInfo {
    /// Relative path with / between the folders.
    pub path: String,
    pub modified: Date,
    pub model: Option<String>,
    pub dates: Vec<(Source, Date)>,
}

/// Where the chosen date comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    File(Source),
    Modified,
    Neighbours,
}

impl Origin {
    pub fn name(self) -> &'static str {
        match self {
            Origin::File(source) => source.name(),
            Origin::Modified => "modified",
            Origin::Neighbours => "neighbours",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Certain,
    Estimated,
}

/// A file without a choice has no date that can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub time: Time,
    pub origin: Origin,
    pub level: Level,
}

/// Things the user should look at. Nothing is corrected without a question.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Warnings {
    /// Number of videos that only hold the day of conversion.
    pub converted_videos: usize,
    /// How often the clock of a camera fell back.
    pub camera_clock: usize,
    /// The folder name has a year in which no photo was taken.
    pub folder_year: Option<i64>,
}

impl Warnings {
    pub fn is_empty(&self) -> bool {
        *self == Warnings::default()
    }
}

/// Set by the camera at the moment of the recording.
pub fn is_capture(source: Source) -> bool {
    use Source::*;
    matches!(source, ExifOriginal | ExifDigitized | VideoApple | AviHeader | Avchd)
}

/// Depends on the clock of the camera.
fn is_clock(source: Source) -> bool {
    is_capture(source) || source == Source::VideoHeader
}

pub fn plausible(time: Time, now: Time) -> bool {
    let calendar = time.calendar();
    calendar.0 >= FIRST_YEAR && time.0 <= now.0 + DAY && calendar != (2000, 1, 1)
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Prefix and picture number: IMG_0123 (2).jpg. Some cameras put the number of their folder in front: 100_0123.
fn number_of(path: &str) -> Option<(String, u32)> {
    let name = split(path).1;
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let number = |s: &str| (3..=digits(s).min(5)).rev().find(|&n| is_copy_mark(&s[n..])).and_then(|n| s[..n].parse().ok());
    let start = stem.find(|c: char| c.is_ascii_digit())?;
    if let Some(n) = number(&stem[start..]) {
        return Some((stem[..start].to_lowercase(), n));
    }
    let folder = digits(stem) == 3 && stem[3..].starts_with('_');
    folder.then(|| number(&stem[4..])).flatten().map(|n| (stem[..4].to_string(), n))
}

/// Nothing or the mark of a copy: " (2)", "_2", "-2"
fn is_copy_mark(s: &str) -> bool {
    let mark = s.strip_prefix(['-', '_', ' ']).unwrap_or(s);
    let mark = mark.strip_prefix('(').unwrap_or(mark);
    s.is_empty() || matches!(mark.as_bytes(), [b'0'..=b'9'] | [b'0'..=b'9', b')'])
}

/// One date of a file after an optional correction of the camera clock.
#[derive(Clone, Copy, Debug)]
struct Dated {
    source: Source,
    time: Time,
    /// The date in the file, if it was corrected.
    before: Option<Time>,
}

struct Entry<'a> {
    file: &'a FileInfo,
    number: Option<(String, u32)>,
    dates: Vec<Dated>,
    capture: Option<Dated>,
    modified: Time,
    converted: bool,
}

/// Photos and videos of one device with the same name prefix and a certain date, ordered by number.
struct Series<'a> {
    prefix: String,
    model: Option<&'a str>,
    items: Vec<(u32, Time)>,
}

pub struct Folder<'a> {
    entries: Vec<Entry<'a>>,
    series: Vec<Series<'a>>,
    /// Prefix -> number and date of all files with a capture date, ordered.
    captured: HashMap<String, Vec<(u32, Time)>>,
    trust_modified: bool,
    now: Time,
    pub warnings: Warnings,
}

impl<'a> Folder<'a> {
    /// All files must lie in the same folder. Files are named by their place in the list from here on.
    /// Shifts: camera model or "" -> seconds the clock of that camera was behind.
    pub fn new(files: &[&'a FileInfo], now: Time, home: &TimeZone, shifts: &HashMap<String, i64>) -> Self {
        let entries = files.iter().map(|&file| {
            let shift = shifts.get(file.model.as_deref().unwrap_or("")).copied().unwrap_or(0);
            let dates: Vec<Dated> = file.dates.iter().filter_map(|&(s, d)| usable(s, d.time(home), now, shift)).collect();
            let capture = dates.iter().find(|d| is_capture(d.source)).copied();
            Entry { file, number: number_of(&file.path), dates, capture, modified: file.modified.time(home), converted: false }
        });
        let mut folder = Folder {
            entries: entries.collect(),
            series: Vec::new(),
            captured: HashMap::new(),
            trust_modified: false,
            now,
            warnings: Warnings::default(),
        };
        folder.build_series();
        folder.find_converted();
        folder.trust_modified = folder.check_modified();
        folder.check_clock();
        folder
    }

    fn build_series(&mut self) {
        let mut places = HashMap::new();
        for e in &self.entries {
            let (Some(capture), Some((prefix, n))) = (e.capture, &e.number) else { continue };
            let model = e.file.model.as_deref();
            let place = *places.entry((prefix, model)).or_insert_with(|| {
                self.series.push(Series { prefix: prefix.clone(), model, items: Vec::new() });
                self.series.len() - 1
            });
            self.series[place].items.push((*n, capture.time));
            self.captured.entry(prefix.clone()).or_default().push((*n, capture.time));
        }
        self.series.retain(|s| s.items.len() >= SERIES_MIN);
        self.series.iter_mut().for_each(|s| s.items.sort_unstable());
        self.captured.values_mut().for_each(|v| v.sort_unstable());
    }

    /// The photos before and after the file, for every device whose numbers enclose it.
    fn neighbours(&self, file: usize) -> Vec<[(u32, Time); 2]> {
        let Some((prefix, n)) = &self.entries[file].number else { return Vec::new() };
        let same_name = self.series.iter().filter(|s| s.prefix == *prefix);
        same_name
            .filter_map(|s| {
                let before = s.items[..s.items.partition_point(|x| x.0 < *n)].last()?;
                let after = s.items.get(s.items.partition_point(|x| x.0 <= *n))?;
                (before.1.0 <= after.1.0 + DAY).then_some([*before, *after])
            })
            .collect()
    }

    /// Date of the nearest photo of the same series. None if they are far apart in time or if devices disagree about the month.
    pub fn from_neighbours(&self, file: usize) -> Option<Time> {
        let n = self.entries[file].number.as_ref()?.1;
        let mut found: Option<Time> = None;
        for [before, after] in self.neighbours(file) {
            if after.1.0 - before.1.0 > NEIGHBOUR_MAX {
                return None;
            }
            let near = if n - before.0 <= after.0 - n { before.1 } else { after.1 };
            let month = |t: Time| (t.calendar().0, t.calendar().1);
            if found.is_some_and(|f| month(f) != month(near)) {
                return None;
            }
            found = Some(near);
        }
        found
    }

    /// Some photo with almost the same number was taken that day, even if its device has only a few photos here.
    fn confirmed(&self, file: usize, time: Time) -> bool {
        let Some((prefix, n)) = &self.entries[file].number else { return false };
        let Some(items) = self.captured.get(prefix) else { return false };
        let start = items.partition_point(|x| x.0 < n.saturating_sub(CONFIRM_NUMBERS));
        items[start..].iter().take_while(|x| x.0 <= n + CONFIRM_NUMBERS).any(|x| (x.1.0 - time.0).abs() <= DAY)
    }

    /// Videos whose header only holds the day of conversion: many on one day, although their numbers belong to other days.
    fn find_converted(&mut self) {
        let mut headers: Vec<(Time, usize)> = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            if e.capture.is_none() && reader::kind(Path::new(&e.file.path)) == Kind::Video {
                headers.extend(e.dates.iter().filter(|d| d.source == Source::VideoHeader).map(|d| (d.time, i)));
            }
        }
        headers.sort_unstable();
        let mut converted = BTreeSet::new();
        for group in headers.chunk_by(|a, b| b.0.0 - a.0.0 <= DAY) {
            let open: Vec<_> = group.iter().filter(|(t, i)| !self.confirmed(*i, *t)).collect();
            let (mut checked, mut wrong) = (0, 0);
            for (time, i) in &open {
                let near = self.neighbours(*i);
                if !near.is_empty() {
                    checked += 1;
                    let fits = near.iter().any(|[a, b]| (a.1.0 - DAY..=b.1.0 + DAY).contains(&time.0));
                    wrong += usize::from(!fits);
                }
            }
            if checked >= CONVERTED_MIN && wrong * 2 > checked {
                converted.extend(open.iter().map(|(_, i)| *i));
            }
        }
        self.warnings.converted_videos = converted.len();
        for i in converted {
            self.entries[i].converted = true;
        }
    }

    /// The change date may be used only if it is right for the files whose capture date is known.
    fn check_modified(&self) -> bool {
        let known: Vec<_> = self.entries.iter().filter_map(|e| Some((e.capture?.time.day(), e.modified.day()))).collect();
        let days: HashSet<_> = known.iter().map(|k| k.0).collect();
        let right = known.iter().filter(|(a, b)| (a - b).abs() <= 1).count();
        known.len() >= TRUST_MIN_FILES && days.len() >= TRUST_MIN_DAYS && right * 100 >= known.len() * TRUST_PERCENT
    }

    fn check_clock(&mut self) {
        // Without the start date it is only a new numbering, for example after 9999 or on a new phone.
        let start = |t: Time| matches!(t.calendar(), (_, 1, day) if day <= CLOCK_START_DAYS);
        let of_cameras = self.series.iter().filter(|s| s.model.is_some_and(|m| !m.is_empty()));
        let pairs = of_cameras.flat_map(|s| s.items.windows(2));
        self.warnings.camera_clock =
            pairs.filter(|p| p[0].0 < p[1].0 && p[0].1.0 - p[1].1.0 > CLOCK_JUMP && start(p[1].1)).count();
    }

    /// A year in the folder name that no photo has: wrong clock or wrong name.
    pub fn check_name(&mut self, name: &str) {
        let b = name.as_bytes();
        let years = b.chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
        let named: BTreeSet<i64> = years
            .filter(|y| y.len() == 4 && (y.starts_with(b"19") || y.starts_with(b"20")))
            .filter_map(|y| std::str::from_utf8(y).ok()?.parse().ok())
            .collect();
        let taken: BTreeSet<i64> = self.entries.iter().filter_map(|e| Some(e.capture?.time.year())).collect();
        if !taken.is_empty() && named.is_disjoint(&taken) {
            self.warnings.folder_year = named.first().copied();
        }
    }

    pub fn choose(&self, file: usize) -> Option<Choice> {
        let e = &self.entries[file];
        let first = |s: Source| e.dates.iter().find(|d| d.source == s);
        let from_file = |d: &Dated, level| Some(Choice { time: d.time, origin: Origin::File(d.source), level });
        if let Some(d) = &e.capture {
            return from_file(d, Level::Certain);
        }
        if !e.converted
            && let Some(d) = first(Source::VideoHeader)
        {
            return from_file(d, Level::Certain);
        }
        if let Some(d) = first(Source::Name).or_else(|| first(Source::NameUnix)) {
            return from_file(d, Level::Certain);
        }
        if let Some(d) = first(Source::NameMessenger) {
            return from_file(d, Level::Estimated);
        }
        if self.trust_modified
            && let Some(time) = self.modified(file)
        {
            return Some(Choice { time, origin: Origin::Modified, level: Level::Estimated });
        }
        let time = self.from_neighbours(file)?;
        Some(Choice { time, origin: Origin::Neighbours, level: Level::Estimated })
    }

    /// First date from one of these sources, in reading order.
    pub fn first(&self, file: usize, wanted: impl Fn(Source) -> bool) -> Option<Time> {
        self.entries[file].dates.iter().find(|d| wanted(d.source)).map(|d| d.time)
    }

    /// Change date, None if it is impossible.
    pub fn modified(&self, file: usize) -> Option<Time> {
        Some(self.entries[file].modified).filter(|t| plausible(*t, self.now))
    }

    pub fn has_capture(&self, file: usize) -> bool {
        self.entries[file].capture.is_some()
    }

    /// The date in the file, if this date is the result of a corrected camera clock.
    pub fn before_shift(&self, file: usize, time: Time) -> Option<Time> {
        self.entries[file].dates.iter().find(|d| d.time == time && d.before.is_some())?.before
    }

    /// Camera model or "" -> dates in the files, without any correction.
    pub fn cameras(&self, home: &TimeZone) -> BTreeMap<&'a str, Vec<Time>> {
        let mut result: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for e in &self.entries {
            if let Some((_, date)) = e.file.dates.iter().find(|(s, _)| is_clock(*s)) {
                result.entry(e.file.model.as_deref().unwrap_or("")).or_default().push(date.time(home));
            }
        }
        result
    }
}

fn usable(source: Source, time: Time, now: Time, shift: i64) -> Option<Dated> {
    if shift != 0 && is_clock(source) {
        let new = Time(time.0.checked_add(shift)?);
        // After a correction 1 January 2000 is as good as any other day.
        let possible = new.year() >= FIRST_YEAR && new.0 <= now.0 + DAY;
        return possible.then_some(Dated { source, time: new, before: Some(time) });
    }
    plausible(time, now).then_some(Dated { source, time, before: None })
}

/// Decides for every file, in the order of the list. Warnings are given per folder.
pub fn decide(files: &[FileInfo], now: Time, home: &TimeZone) -> (Vec<Option<Choice>>, BTreeMap<String, Warnings>) {
    let mut folders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        folders.entry(split(&f.path).0).or_default().push(i);
    }
    let (mut choices, mut warnings) = (vec![None; files.len()], BTreeMap::new());
    for (path, places) in folders {
        let content: Vec<&FileInfo> = places.iter().map(|&i| &files[i]).collect();
        let mut folder = Folder::new(&content, now, home, &HashMap::new());
        folder.check_name(split(path).1);
        for (at, &i) in places.iter().enumerate() {
            choices[i] = folder.choose(at);
        }
        if !folder.warnings.is_empty() {
            warnings.insert(path.to_string(), folder.warnings);
        }
    }
    (choices, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_in_names() {
        for (name, wanted) in [
            ("a/b/IMG_0123.JPG", Some(("img_", 123))),
            ("IMG_0123 (2).jpg", Some(("img_", 123))),
            ("IMG_0123-2.jpg", Some(("img_", 123))),
            ("100_0123.MOV", Some(("100_", 123))),
            ("100_2.jpg", Some(("", 100))),
            ("0123", Some(("", 123))),
            ("Größe 0123.jpg", Some(("größe ", 123))),
            ("IMG_12.jpg", None),
            ("IMG_1234567.jpg", None),
            ("IMG_0123_edited.jpg", None),
            ("IMG_0123(.jpg", None),
            ("photo.jpg", None),
            ("20220619_144208.jpg", None),
        ] {
            assert_eq!(number_of(name), wanted.map(|(p, n)| (p.to_string(), n)), "{name}");
        }
    }

    #[test]
    fn a_corrected_clock_keeps_the_date_in_the_file() {
        let home = TimeZone::UTC;
        let date = |s: &str| s.parse::<Date>().unwrap();
        let old = date("2011-01-03T12:00:00");
        let file = FileInfo {
            path: "Trip/PICT0001.JPG".into(),
            modified: date("2023-05-12T20:00:00Z"),
            model: Some("Cam B".into()),
            dates: vec![(Source::ExifOriginal, old), (Source::Name, date("2012-12-24T00:00:00"))],
        };
        let shifts = HashMap::from([("Cam B".to_string(), 100 * DAY)]);
        let folder = Folder::new(&[&file], date("2026-12-23T00:00:00").time(&home), &home, &shifts);
        let choice = folder.choose(0).unwrap();
        assert_eq!(choice.time.date(), Some(date("2011-04-13T12:00:00")));
        assert_eq!(folder.before_shift(0, choice.time), Some(old.time(&home)));
        // Names do not depend on the clock.
        assert_eq!(folder.before_shift(0, date("2012-12-24T00:00:00").time(&home)), None);
        assert_eq!(folder.cameras(&home), BTreeMap::from([("Cam B", vec![old.time(&home)])]));
    }
}
