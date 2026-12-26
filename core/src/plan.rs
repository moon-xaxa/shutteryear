//! Decides where every file goes. Changes nothing.

use crate::Context;
use crate::automatic::{FileInfo, Folder, Level, Warnings, is_capture};
use crate::date::{DAY, Time};
use crate::disk::{PART, checksum};
use crate::duplicates;
pub use crate::duplicates::Cache;
use crate::job::{Fail, Problem};
use crate::paths::{below, child, join, key, listing, long, split, split_name, to_text};
use crate::reader::{self, Kind, Source};
use crate::scan::Scan;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const REPORTS: &str = "Shutteryear reports";
/// Folders for files without a date and for duplicates, in every language.
pub(crate) const SPECIAL: [(&str, &str); 2] = [("Undated", "Duplicates"), ("Ohne Datum", "Duplikate")];
const MONTHS: [[&str; 12]; 2] = [
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"],
    ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"],
];
/// Largest correction of a camera clock in minutes.
const LARGEST_SHIFT: i64 = 100 * 366 * 1440;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Auto,
    /// Nothing estimated.
    Certain,
    /// First match of Settings::order.
    Custom,
}

/// Kinds of dates the user can choose from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Capture,
    VideoHeader,
    Name,
    Messenger,
    Neighbours,
    Modified,
    Created,
}

impl Group {
    pub const ALL: [Group; 7] =
        [Group::Capture, Group::VideoHeader, Group::Name, Group::Messenger, Group::Neighbours, Group::Modified, Group::Created];

    fn name(self) -> &'static str {
        match self {
            Group::Capture => "capture",
            Group::VideoHeader => "video_header",
            Group::Name => "name",
            Group::Messenger => "messenger",
            Group::Neighbours => "neighbours",
            Group::Modified => "modified",
            Group::Created => "created",
        }
    }

    fn level(self) -> Level {
        match self {
            Group::Capture | Group::VideoHeader | Group::Name => Level::Certain,
            Group::Messenger | Group::Neighbours | Group::Modified | Group::Created => Level::Estimated,
        }
    }
}

/// Exception for one folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Override {
    Undated,
    /// The files stay where they are.
    Leave,
    #[serde(untagged)]
    Use(Group),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    #[default]
    #[serde(rename = "year/month name")]
    YearMonthName,
    #[serde(rename = "year/month")]
    YearMonth,
    #[serde(rename = "year/year-month")]
    YearYearMonth,
    #[serde(rename = "year")]
    Year,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    En,
    De,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub source: PathBuf,
    pub target: PathBuf,
    pub mode: Mode,
    pub order: Vec<Group>,
    pub overrides: HashMap<String, Override>,
    /// Folder -> camera model or "" -> minutes to add to its dates.
    pub shifts: HashMap<String, HashMap<String, i64>>,
    /// Folders that stay together, with everything in them.
    pub keep: Vec<String>,
    pub layout: Layout,
    pub copy: bool,
    pub duplicates: bool,
    pub language: Language,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            source: PathBuf::new(),
            target: PathBuf::new(),
            mode: Mode::Auto,
            order: Vec::new(),
            overrides: HashMap::new(),
            shifts: HashMap::new(),
            keep: Vec::new(),
            layout: Layout::default(),
            copy: false,
            duplicates: true,
            language: Language::En,
        }
    }
}

/// The date a file is sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pick {
    pub time: Time,
    pub source: &'static str,
    pub level: Level,
    /// Date in the file, if the user corrected the clock of the camera.
    pub was: Option<Time>,
}

/// Files that belong together, as numbers of the scan.
pub(crate) struct Unit {
    pub files: Vec<usize>,
    pub pick: Option<Pick>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    Dated,
    Undated,
    Duplicate,
}

#[derive(Clone, Debug)]
pub struct Move {
    pub from: String,
    pub to: String,
    pub size: u64,
    /// Change date in nanoseconds since 1970.
    pub mtime: i64,
    pub goal: Goal,
    /// 2021-05, only for dated files.
    pub month: Option<String>,
    pub date: Option<Time>,
    /// Date in the file before the correction of the camera clock.
    pub was: Option<Time>,
    /// Where the date comes from.
    pub source: Option<&'static str>,
    pub level: Option<Level>,
    /// For duplicates: the file that stays.
    pub twin: Option<String>,
    /// Only for information, a duplicate is not copied.
    pub skip: bool,
}

/// Where a folder goes that stays together.
#[derive(Clone, Debug)]
pub struct Home {
    pub to: String,
    pub date: Time,
    pub first: Time,
    pub last: Time,
    pub months: usize,
}

#[derive(Clone, Debug)]
pub struct Camera {
    /// "" if unknown.
    pub model: String,
    pub count: usize,
    pub first: Time,
    pub last: Time,
    /// Correction in minutes.
    pub shift: i64,
}

#[derive(Clone, Debug)]
pub struct Example {
    pub name: String,
    pub dates: BTreeMap<Group, Time>,
}

/// What the user should know about a folder of the source.
#[derive(Clone, Debug)]
pub struct FolderPlan {
    pub name: String,
    pub count: usize,
    pub warnings: Warnings,
    pub chosen: Option<Override>,
    /// The folder that stays together and holds this one.
    pub keep: Option<String>,
    pub home: Option<Home>,
    pub cameras: Vec<Camera>,
    pub examples: Vec<Example>,
}

/// Bytes needed and free.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Space {
    pub needed: u64,
    pub free: u64,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub moves: Vec<Move>,
    pub folders: Vec<FolderPlan>,
    /// Files in folders the user wants to leave alone.
    pub left: usize,
    pub in_place: usize,
    /// .aae and .xmp files without a photo. They stay where they are.
    pub sidecars: usize,
    /// None if the files stay on the same drive.
    pub space: Option<Space>,
}

pub(crate) fn kind_of(path: &str) -> Kind {
    reader::kind(Path::new(path))
}

fn group_date(folder: &Folder, at: usize, group: Group, created: Option<Time>) -> Option<Time> {
    match group {
        Group::Capture => folder.first(at, is_capture),
        Group::VideoHeader => folder.first(at, |s| s == Source::VideoHeader),
        Group::Name => folder.first(at, |s| matches!(s, Source::Name | Source::NameUnix)),
        Group::Messenger => folder.first(at, |s| s == Source::NameMessenger),
        Group::Neighbours => folder.from_neighbours(at),
        Group::Modified => folder.modified(at),
        Group::Created => created,
    }
}

fn pick(folder: &Folder, at: usize, settings: &Settings, chosen: Option<Override>, created: Option<Time>) -> Option<Pick> {
    let by = |group: Group| {
        let time = group_date(folder, at, group, created)?;
        Some((time, group.name(), group.level()))
    };
    let automatic = || folder.choose(at).map(|c| (c.time, c.origin.name(), c.level));
    let wanted = match chosen {
        Some(Override::Undated) => return None,
        Some(Override::Use(group)) => by(group),
        _ => None,
    };
    let (time, source, level) = wanted.or_else(|| match settings.mode {
        Mode::Custom => settings.order.iter().find_map(|g| by(*g)),
        Mode::Certain => automatic().filter(|c| c.2 == Level::Certain),
        Mode::Auto => automatic(),
    })?;
    Some(Pick { time, source, level, was: folder.before_shift(at, time) })
}

/// Name and extension. The number for a taken name goes in between, also for IMG_1.CR2.xmp.
fn name_parts(path: &str) -> (&str, &str) {
    let name = split(path).1;
    let (stem, ext) = split_name(name);
    let inner = split_name(stem);
    if kind_of(name) == Kind::Sidecar && matches!(kind_of(stem), Kind::Photo | Kind::Video) {
        return (inner.0, &name[inner.0.len()..]);
    }
    (stem, ext)
}

/// Photo, its live video, RAW next to JPG, .aae and .xmp.
fn build_units(files: &[usize], scan: &Scan, picks: &[Option<Pick>], whole: impl Fn(usize) -> bool) -> Vec<Unit> {
    let path = |i: usize| scan.files[i].info.path.as_str();
    let names: HashSet<String> = files.iter().map(|&i| key(path(i))).collect();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut places: HashMap<(&str, String, usize), usize> = HashMap::new();
    let mut seen: HashMap<(&str, String), usize> = HashMap::new();
    for &i in files {
        let (folder, name) = split(path(i));
        let mut stem = split_name(name).0.to_string();
        if kind_of(name) == Kind::Sidecar {
            let b = stem.as_bytes();
            if b.len() > 5 && b[..5].eq_ignore_ascii_case(b"IMG_O") && b[5].is_ascii_digit() {
                stem.remove(4); // IMG_O1234.AAE belongs to IMG_1234
            }
            if names.contains(&key(&child(folder, &stem))) {
                stem = split_name(&stem).0.to_string(); // IMG_1.CR2.xmp
            }
        }
        // a.jpg and A.jpg in one folder (Linux) are two photos
        let number = seen.entry((folder, key(name))).or_default();
        let place = *places.entry((folder, key(&stem), *number)).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[place].push(i);
        *number += 1;
    }
    let level = |i: usize| picks[i].map_or(2, |p| p.level as usize);
    let day = |p: Pick| p.was.unwrap_or(p.time).0; // a corrected clock must not separate a photo from its video
    let mut units = Vec::new();
    for members in groups {
        let mut media: Vec<usize> = members.iter().copied().filter(|&i| kind_of(path(i)) != Kind::Sidecar).collect();
        media.sort_by_key(|&i| (level(i), kind_of(path(i)) == Kind::Video, path(i)));
        let Some((&first, others)) = media.split_first() else {
            if whole(members[0]) {
                units.push(Unit { files: members, pick: None });
            }
            continue; // a sidecar alone stays where it is
        };
        let far = |i: &usize| match (picks[*i], picks[first]) {
            (Some(own), Some(first)) => own.level == Level::Certain && (day(own) - day(first)).abs() > DAY,
            _ => false,
        };
        let apart: Vec<usize> = others.iter().copied().filter(far).collect();
        units.push(Unit { files: members.into_iter().filter(|i| !apart.contains(i)).collect(), pick: picks[first] });
        units.extend(apart.into_iter().map(|i| Unit { files: vec![i], pick: picks[i] }));
    }
    units
}

fn month_of(time: Time) -> (i64, u32) {
    let (year, month, _) = time.calendar();
    (year, month)
}

fn month_folder(time: Time, settings: &Settings) -> String {
    let (y, m) = month_of(time);
    match settings.layout {
        Layout::YearMonthName => format!("{y:04}/{m:02} {}", MONTHS[settings.language as usize][m as usize - 1]),
        Layout::YearMonth => format!("{y:04}/{m:02}"),
        Layout::YearYearMonth => format!("{y:04}/{y:04}-{m:02}"),
        Layout::Year => format!("{y:04}"),
    }
}

/// The outermost folder around this one that stays together.
fn top_of<'k>(folder: &str, keep: &HashSet<&'k str>) -> Option<&'k str> {
    let ends = folder.match_indices('/').map(|(i, _)| i).chain([folder.len()]);
    ends.filter_map(|i| keep.get(&folder[..i]).copied()).next()
}

/// Into the month most of its files are from. None if no file has a date.
fn place_whole(
    top: &str,
    members: &[&Unit],
    there: &HashMap<usize, Vec<String>>,
    settings: &Settings,
    base: Option<&str>,
    used: &mut HashSet<String>,
) -> Option<Home> {
    let of_level = |level| {
        let mut dates: Vec<Time> = members.iter().filter_map(|u| u.pick).filter(|p| p.level == level).map(|p| p.time).collect();
        dates.sort_unstable();
        Some(dates).filter(|d| !d.is_empty())
    };
    let dates = of_level(Level::Certain).or_else(|| of_level(Level::Estimated))?;
    let mut months: BTreeMap<_, usize> = BTreeMap::new();
    dates.iter().for_each(|d| *months.entry(month_of(*d)).or_default() += 1);
    let best = *months.iter().min_by_key(|(month, n)| (Reverse(**n), **month))?.0;
    let date = *dates.iter().find(|d| month_of(**d) == best)?;
    let month = month_folder(date, settings);
    let wanted = child(&month, split(top).1);
    let mut to = wanted.clone();
    if base.is_none_or(|base| key(&child(base, top)) != key(&to)) {
        let present: HashSet<String> = listing(&join(&settings.target, &month)).iter().map(|n| key(&child(&month, n))).collect();
        // Two folders with the same name are two events. Only a repeated copy goes into the same folder again.
        let copied = |to: &str| {
            let inside = key(to) + "/";
            settings.copy
                && members
                    .iter()
                    .flat_map(|u| &u.files)
                    .filter_map(|f| there.get(f))
                    .flatten()
                    .any(|t| key(t).starts_with(&inside))
        };
        let mut n = 1;
        while used.contains(&key(&to)) || present.contains(&key(&to)) && !copied(&to) {
            n += 1;
            to = format!("{wanted} ({n})");
        }
    }
    used.insert(key(&to));
    Some(Home { to, date, first: dates[0], last: dates[dates.len() - 1], months: months.len() })
}

/// Are these files already in the folder where they should go?
fn already_copied(
    unit: &Unit,
    folder: &str,
    scan: &Scan,
    there: &HashMap<usize, Vec<String>>,
    settings: &Settings,
    cx: &Context,
) -> Result<bool, Fail> {
    let path = |i: usize| scan.files[i].info.path.as_str();
    let goal = |i: usize| child(folder, split(path(i)).1);
    let mut media = unit.files.iter().copied().filter(|&i| kind_of(path(i)) != Kind::Sidecar).peekable();
    if media.peek().is_some() {
        return Ok(media.all(|i| there.get(&i).is_some_and(|t| t.iter().any(|t| key(t) == key(&goal(i))))));
    }
    // An .aae or .xmp file without a photo was not compared before.
    for &i in &unit.files {
        let hash = |root: &Path, path: &str| match checksum(&join(root, path), cx.job) {
            Err(Fail::Io(_)) => Ok(None),
            result => result.map(Some),
        };
        let (a, b) = (hash(&settings.source, path(i))?, hash(&settings.target, &goal(i))?);
        if a.is_none() || a != b {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn make_plan(scan: &Scan, settings: &Settings, cache: &mut Cache, cx: &Context) -> Result<Plan, Fail> {
    let files = &scan.files;
    let path = |i: usize| files[i].info.path.as_str();
    let folder_of = |i: usize| split(path(i)).0;
    let is_media = |i: usize| kind_of(path(i)) != Kind::Sidecar;
    let keep: HashSet<&str> = settings.keep.iter().map(String::as_str).filter(|k| !k.is_empty()).collect();
    let whole = |i: usize| top_of(folder_of(i), &keep);

    let mut by_folder: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for i in 0..files.len() {
        by_folder.entry(folder_of(i)).or_default().push(i);
    }
    let (mut picks, mut folders) = (vec![None; files.len()], Vec::new());
    cx.job.start("dates", by_folder.len());
    for (name, mut media) in by_folder {
        cx.job.step(name)?;
        media.retain(|&i| is_media(i));
        if media.is_empty() {
            continue;
        }
        let minutes = settings
            .shifts
            .get(name)
            .into_iter()
            .flatten()
            .filter(|(_, m)| **m != 0 && (-LARGEST_SHIFT..=LARGEST_SHIFT).contains(*m));
        let shifts: HashMap<String, i64> = minutes.map(|(model, m)| (model.clone(), m * 60)).collect();
        let infos: Vec<&FileInfo> = media.iter().map(|&i| &files[i].info).collect();
        let mut folder = Folder::new(&infos, cx.now, cx.home, &shifts);
        let own_name = split(name).1;
        let source_name = long(&settings.source).file_name().map(to_text).unwrap_or_default();
        folder.check_name(if own_name.is_empty() { &source_name } else { own_name });
        let created = |i: usize| files[i].created.map(|d| d.time(cx.home)).filter(|t| crate::automatic::plausible(*t, cx.now));
        let chosen = settings.overrides.get(name).copied();
        for (at, &i) in media.iter().enumerate() {
            picks[i] = pick(&folder, at, settings, chosen, created(i));
        }
        let cameras = folder.cameras(cx.home).into_iter().map(|(model, mut dates)| {
            dates.sort_unstable();
            let shift = shifts.get(model).map_or(0, |s| s / 60);
            Camera { model: model.into(), count: dates.len(), first: dates[0], last: dates[dates.len() - 1], shift }
        });
        // Files without a capture date are the interesting ones.
        let mut some: Vec<usize> = (0..media.len()).collect();
        some.sort_by_key(|&at| folder.has_capture(at));
        if some.len() > 2 {
            some = vec![some[0], some[1], some[some.len() - 1]];
        }
        let examples = some.into_iter().map(|at| {
            let i = media[at];
            let dates = Group::ALL.into_iter().filter_map(|g| Some((g, group_date(&folder, at, g, created(i))?)));
            Example { name: split(path(i)).1.into(), dates: dates.collect() }
        });
        folders.push(FolderPlan {
            name: name.into(),
            count: media.len(),
            chosen,
            keep: top_of(name, &keep).map(Into::into),
            home: None,
            cameras: cameras.collect(),
            examples: examples.collect(),
            warnings: folder.warnings.clone(),
        });
    }

    let leave = |i: &usize| settings.overrides.get(folder_of(*i)) == Some(&Override::Leave);
    let (left, sorted): (Vec<usize>, Vec<usize>) = (0..files.len()).partition(leave);
    let mut units = build_units(&sorted, scan, &picks, |i| whole(i).is_some());
    units.sort_by_key(|u| path(u.files[0]));
    let unit_top: Vec<Option<&str>> = units.iter().map(|u| whole(u.files[0])).collect();
    let mut twins = duplicates::Duplicates::default();
    if settings.duplicates {
        let stays: Vec<bool> = unit_top.iter().map(Option::is_some).collect();
        twins = duplicates::find(&units, scan, settings, &stays, cache, cx)?;
    }
    let there = twins.there;

    let base = below(&settings.source, &settings.target);
    let mut together: Vec<(&str, Vec<&Unit>)> = Vec::new();
    for (u, top) in units.iter().zip(&unit_top) {
        let Some(top) = *top else { continue };
        match together.iter_mut().find(|t| t.0 == top) {
            Some(t) => t.1.push(u),
            None => together.push((top, vec![u])),
        }
    }
    let mut used = HashSet::new();
    let homes: HashMap<&str, Home> = together
        .iter()
        .filter_map(|(top, members)| Some((*top, place_whole(top, members, &there, settings, base.as_deref(), &mut used)?)))
        .collect();
    for f in &mut folders {
        f.home = f.keep.as_deref().and_then(|top| homes.get(top)).cloned();
    }

    let (undated, duplicates) = SPECIAL[settings.language as usize];
    let mut taken: HashMap<String, HashSet<String>> = HashMap::new();
    let mut listed = HashSet::new();
    let (mut moves, mut in_place) = (Vec::new(), 0);
    for (n, unit) in units.iter().enumerate() {
        let source_folder = folder_of(unit.files[0]);
        let home = unit_top[n].and_then(|top| homes.get(top));
        let mut twin = twins.twins.get(&n).cloned();
        let (mut goal, date) = match (home, unit.pick) {
            _ if twin.is_some() => (Goal::Duplicate, None),
            (Some(home), _) => (Goal::Dated, Some(home.date)),
            (None, Some(pick)) if unit_top[n].is_none() => (Goal::Dated, Some(pick.time)),
            _ => (Goal::Undated, None),
        };
        let folder = if let (Some(home), Some(top)) = (home, unit_top[n]) {
            let folder = format!("{}{}", home.to, &source_folder[top.len()..]);
            if settings.copy && already_copied(unit, &folder, scan, &there, settings, cx)? {
                goal = Goal::Duplicate;
                twin = Some(child(&folder, split(path(unit.files[0])).1));
            }
            folder
        } else {
            match (goal, date) {
                (Goal::Dated, Some(date)) => month_folder(date, settings),
                (Goal::Duplicate, _) => child(duplicates, source_folder),
                _ => child(undated, source_folder),
            }
        };
        let folder = folder.trim_end_matches('/').to_string();
        if base.as_ref().is_some_and(|base| key(child(base, source_folder).trim_end_matches('/')) == key(&folder)) {
            in_place += unit.files.len();
            continue;
        }
        let busy = taken.entry(key(&folder)).or_default(); // Trip and trip are one folder on most drives
        if listed.insert(folder.clone()) {
            for name in listing(&join(&settings.target, &folder)) {
                // Next to an unfinished copy from a crash the name counts as taken as well, undo may still need it.
                busy.insert(key(name.strip_suffix(PART).unwrap_or(&name)));
            }
        }
        let names: Vec<_> = unit.files.iter().map(|&i| name_parts(path(i))).collect();
        let numbered =
            |(stem, ext): &(&str, &str), n: usize| if n > 1 { format!("{stem} ({n}){ext}") } else { format!("{stem}{ext}") };
        let number = (1..).find(|&n| names.iter().all(|name| !busy.contains(&key(&numbered(name, n))))).unwrap_or(1);
        for (&i, parts) in unit.files.iter().zip(&names) {
            let name = numbered(parts, number);
            busy.insert(key(&name));
            let own = picks[i];
            let (source, level) = match unit.pick {
                Some(pick) => (Some(if own == unit.pick { pick.source } else { "pair" }), Some(pick.level)),
                None if home.is_some() => (Some("folder"), Some(Level::Estimated)),
                None => (None, None),
            };
            moves.push(Move {
                from: path(i).into(),
                to: child(&folder, &name),
                size: files[i].size,
                mtime: files[i].mtime,
                goal,
                month: date.filter(|_| goal == Goal::Dated).map(month_of).map(|(y, m)| format!("{y:04}-{m:02}")),
                date: unit.pick.map(|p| p.time),
                was: own.and_then(|p| p.was),
                source,
                level,
                twin: twin.clone(),
                skip: false,
            });
        }
    }
    let sidecars = files.len() - left.len() - moves.len() - in_place;
    if settings.copy {
        // The original stays, a second copy of a duplicate would be useless.
        moves.iter_mut().for_each(|m| m.skip = m.goal == Goal::Duplicate);
        moves.sort_by_key(|m| m.skip);
    }
    let space = space(settings, &moves, cx)?;
    Ok(Plan { moves, folders, left: left.len(), in_place, sidecars, space })
}

pub(crate) fn space(settings: &Settings, moves: &[Move], cx: &Context) -> Result<Option<Space>, Fail> {
    let target = long(&settings.target);
    let existing = target.ancestors().find(|p| p.is_dir()).ok_or(Problem::TargetMissing)?; // the drive is gone
    if !settings.copy && cx.disk.device(existing)? == cx.disk.device(&long(&settings.source))? {
        return Ok(None);
    }
    let needed = moves.iter().filter(|m| !m.skip).map(|m| m.size).sum();
    Ok(Some(Space { needed, free: cx.disk.free(existing)? }))
}
