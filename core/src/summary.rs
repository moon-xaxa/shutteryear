//! The plan in the form the interface shows. The names of the fields are part of the interface.

use crate::automatic::{Level, Warnings};
use crate::date::Time;
use crate::plan::{Goal, Group, Home, Move, Override, Plan, Space, kind_of};
use crate::reader::Kind;
use crate::run::{level_name, short};
use crate::scan::Scan;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MonthCount {
    pub certain: usize,
    pub estimated: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct GoalCount {
    pub dated: usize,
    pub undated: usize,
    pub duplicate: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LevelCount {
    pub certain: usize,
    pub estimated: usize,
    pub unknown: usize,
}

impl LevelCount {
    fn add(&mut self, level: Option<Level>) {
        *match level {
            Some(Level::Certain) => &mut self.certain,
            Some(Level::Estimated) => &mut self.estimated,
            None => &mut self.unknown,
        } += 1;
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct HomeText {
    pub to: String,
    pub date: String,
    pub first: String,
    pub last: String,
    pub months: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct CameraText {
    pub model: String,
    pub count: usize,
    pub first: String,
    pub last: String,
    pub shift: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExampleText {
    pub name: String,
    pub dates: BTreeMap<Group, String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FolderSummary {
    pub name: String,
    pub count: usize,
    pub warnings: BTreeMap<&'static str, i64>,
    #[serde(rename = "override")]
    pub chosen: Option<Override>,
    #[serde(flatten)]
    pub levels: LevelCount,
    pub duplicate: usize,
    pub keep: Option<String>,
    pub home: Option<HomeText>,
    pub cameras: Vec<CameraText>,
    pub examples: Vec<ExampleText>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    /// Photos and videos.
    pub total: usize,
    /// .aae and .xmp files that go with them.
    pub extra: usize,
    pub bytes: u64,
    pub months: BTreeMap<String, MonthCount>,
    pub counts: GoalCount,
    pub levels: LevelCount,
    pub folders: Vec<FolderSummary>,
    pub left: usize,
    pub in_place: usize,
    pub sidecars: usize,
    pub space: Option<Space>,
    pub others: usize,
    pub cloud: usize,
    pub packages: usize,
    pub unreadable: usize,
}

fn text(time: Time) -> String {
    short(time, false)
}

fn home_text(h: &Home) -> HomeText {
    HomeText { to: h.to.clone(), date: text(h.date), first: text(h.first), last: text(h.last), months: h.months }
}

fn warning_text(w: &Warnings) -> BTreeMap<&'static str, i64> {
    let all = [
        ("converted_videos", w.converted_videos as i64),
        ("camera_clock", w.camera_clock as i64),
        ("folder_year", w.folder_year.unwrap_or(0)),
    ];
    all.into_iter().filter(|w| w.1 != 0).collect()
}

pub fn summary(plan: &Plan, scan: &Scan) -> Summary {
    let media: Vec<&Move> = plan.moves.iter().filter(|m| kind_of(&m.from) != Kind::Sidecar).collect();
    let mut months: BTreeMap<String, MonthCount> = BTreeMap::new();
    let (mut counts, mut levels) = (GoalCount::default(), LevelCount::default());
    let mut of_folder: HashMap<&str, (LevelCount, usize)> = HashMap::new();
    for m in &media {
        let folder = of_folder.entry(crate::paths::split(&m.from).0).or_default();
        if m.goal == Goal::Duplicate {
            counts.duplicate += 1;
            folder.1 += 1;
            continue;
        }
        levels.add(m.level);
        folder.0.add(m.level);
        match &m.month {
            Some(month) => {
                counts.dated += 1;
                let month = months.entry(month.clone()).or_default();
                *if m.level == Some(Level::Certain) { &mut month.certain } else { &mut month.estimated } += 1;
            }
            None => counts.undated += 1,
        }
    }
    let folders = plan.folders.iter().map(|f| {
        let (levels, duplicate) = of_folder.get(f.name.as_str()).copied().unwrap_or_default();
        let cameras = f.cameras.iter().map(|c| CameraText {
            model: c.model.clone(),
            count: c.count,
            first: text(c.first),
            last: text(c.last),
            shift: c.shift,
        });
        let examples = f.examples.iter().map(|e| ExampleText {
            name: e.name.clone(),
            dates: e.dates.iter().map(|(group, time)| (*group, text(*time))).collect(),
        });
        FolderSummary {
            name: f.name.clone(),
            count: f.count,
            warnings: warning_text(&f.warnings),
            chosen: f.chosen,
            levels,
            duplicate,
            keep: f.keep.clone(),
            home: f.home.as_ref().map(home_text),
            cameras: cameras.collect(),
            examples: examples.collect(),
        }
    });
    Summary {
        total: media.len(),
        extra: plan.moves.len() - media.len(),
        bytes: plan.moves.iter().map(|m| m.size).sum(),
        months,
        counts,
        levels,
        folders: folders.collect(),
        left: plan.left,
        in_place: plan.in_place,
        sidecars: plan.sidecars,
        space: plan.space,
        others: scan.others,
        cloud: scan.cloud,
        packages: scan.packages,
        unreadable: scan.unreadable.len(),
    }
}

/// Part of the plan that is shown as a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket<'a> {
    Undated,
    Duplicate,
    /// 2021-05
    Month(&'a str),
}

#[derive(Clone, Debug, Serialize)]
pub struct FileText {
    pub from: String,
    pub to: String,
    pub date: Option<String>,
    pub was: Option<String>,
    pub source: Option<&'static str>,
    pub level: &'static str,
    pub twin: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Listing {
    pub total: usize,
    /// Only the first files.
    pub files: Vec<FileText>,
}

pub fn listing(plan: &Plan, bucket: Bucket, limit: usize) -> Listing {
    let wanted = |m: &&Move| match bucket {
        Bucket::Undated => m.goal == Goal::Undated,
        Bucket::Duplicate => m.goal == Goal::Duplicate,
        Bucket::Month(month) => m.month.as_deref() == Some(month),
    };
    let mut found: Vec<&Move> = plan.moves.iter().filter(wanted).collect();
    found.sort_by_key(|m| (m.date, m.from.as_str()));
    let files = found.iter().take(limit).map(|m| FileText {
        from: m.from.clone(),
        to: m.to.clone(),
        date: m.date.map(text),
        was: m.was.map(text),
        source: m.source,
        level: level_name(m.level),
        twin: m.twin.clone(),
    });
    Listing { total: found.len(), files: files.collect() }
}
