//! Shared by the test programs. Not every program needs everything.
#![allow(dead_code, clippy::type_complexity)]

use jiff::tz::TimeZone;
use shutteryear_core::Context;
use shutteryear_core::date::{Date, Time};
use shutteryear_core::disk::{Disk, Hash, Real};
use shutteryear_core::job::{Fail, Job};
use shutteryear_core::paths::{check_folders, join, long, to_text};
use shutteryear_core::plan::{Cache, Plan, REPORTS, Settings, make_plan};
use shutteryear_core::run::{Outcome, run};
use shutteryear_core::scan::{Scan, scan};
use shutteryear_core::undo::{Undone, undo};
use std::collections::BTreeMap;
use std::fs::{self, File, FileTimes};
use std::hash::{DefaultHasher, Hash as _, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, UNIX_EPOCH};

/// Creates the artificial files from testdata. Needs Python with Pillow.
///
/// Folder with the files, and what expected.json says about them. Every test program needs its own name.
pub fn testdata(name: &str) -> (PathBuf, serde_json::Value) {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if target.exists() {
        fs::remove_dir_all(&target).unwrap(); // from the last run
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/make_testdata.py");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let made = Command::new(python).args(["-B", "-X", "utf8"]).arg(script).arg(&target).output().expect("Python is missing");
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let expected = fs::read_to_string(target.join("expected.json")).unwrap();
    (target, serde_json::from_str(&expected).unwrap())
}

pub fn home() -> TimeZone {
    TimeZone::get("Europe/Berlin").unwrap()
}

pub fn time(text: &str) -> Time {
    text.parse::<Date>().unwrap().time(&TimeZone::UTC)
}

/// Smallest JPG with a capture date and a camera with three letters.
pub fn jpg_of(model: &str, date: &str, extra: &[u8]) -> Vec<u8> {
    if date.is_empty() {
        return [b"\xff\xd8\xff\xd9", extra].concat();
    }
    let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x02\0\x10\x01\x02\0\x04\0\0\0".to_vec();
    exif.extend([model.as_bytes(), b"\0\x69\x87\x04\0\x01\0\0\0\x26\0\0\0\0\0\0\0"].concat());
    exif.extend(b"\x01\0\x03\x90\x02\0\x14\0\0\0\x38\0\0\0\0\0\0\0");
    exif.extend([date.as_bytes(), b"\0"].concat());
    let size = (exif.len() as u16 + 2).to_be_bytes();
    [b"\xff\xd8\xff\xe1", &size[..], &exif, b"\xff\xd9", extra].concat()
}

pub fn jpg(date: &str, extra: &[u8]) -> Vec<u8> {
    jpg_of("Cam", date, extra)
}

type Hook<'a, F> = Option<&'a F>;

/// A drive that goes wrong where the test wants it. Without hooks it is the real one.
#[derive(Default)]
pub struct Fake<'a> {
    /// Everything below this folder pretends to be on another drive.
    pub other_drive: Option<PathBuf>,
    pub free: Option<u64>,
    pub remove: Hook<'a, dyn Fn(&Path) -> io::Result<()> + Sync + 'a>,
    pub rename: Hook<'a, dyn Fn(&Path, &Path) -> io::Result<()> + Sync + 'a>,
    pub renamed: Hook<'a, dyn Fn(&Path, &Path) + Sync + 'a>,
    pub copy_details: Hook<'a, dyn Fn() -> io::Result<()> + Sync + 'a>,
    pub damaged_copies: bool,
    /// Before and after a text is written to the journal.
    pub log: Hook<'a, dyn Fn(&str, bool) -> io::Result<()> + Sync + 'a>,
}

impl Disk for Fake<'_> {
    fn device(&self, path: &Path) -> io::Result<u64> {
        let real = Real.device(path)?;
        Ok(if self.other_drive.as_ref().is_some_and(|o| long(path).starts_with(long(o))) { !real } else { real })
    }

    fn free(&self, folder: &Path) -> io::Result<u64> {
        self.free.map_or_else(|| Real.free(folder), Ok)
    }

    fn rename(&self, a: &Path, b: &Path) -> io::Result<()> {
        self.rename.map_or(Ok(()), |f| f(a, b))?;
        Real.rename(a, b)?;
        if let Some(f) = self.renamed {
            f(a, b);
        }
        Ok(())
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        self.remove.map_or(Ok(()), |f| f(path))?;
        Real.remove(path)
    }

    fn checksum(&self, path: &Path, job: &Job) -> Result<Hash, Fail> {
        if self.damaged_copies { Ok([0; 32]) } else { Real.checksum(path, job) }
    }

    fn copy_details(&self, a: &Path, b: &Path) -> io::Result<()> {
        self.copy_details.map_or(Ok(()), |f| f())?;
        Real.copy_details(a, b)
    }

    fn log(&self, journal: &mut File, lines: &str) -> io::Result<()> {
        self.log.map_or(Ok(()), |f| f(lines, false))?;
        journal.write_all(lines.as_bytes())?;
        self.log.map_or(Ok(()), |f| f(lines, true))
    }

    fn wait(&self) {}
}

/// Path -> checksum and change date.
pub type Tree = BTreeMap<String, (u64, i64)>;

/// Two empty folders for one test, removed at the end.
///
/// SHUTTERYEAR_SOURCE_DRIVE and SHUTTERYEAR_TARGET_DRIVE are folders on two real drives, to run all tests between them.
pub struct Case {
    tops: Vec<PathBuf>,
    pub s: Settings,
    pub scanned: Scan,
    pub job: Job,
    pub now: Time,
}

fn new_folder(variable: &str) -> PathBuf {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let top = std::env::var_os(variable).map_or_else(|| env!("CARGO_TARGET_TMPDIR").into(), PathBuf::from);
    let top = top.join(format!("case {} {}", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&top).unwrap();
    top
}

impl Case {
    pub fn new() -> Self {
        let source = new_folder("SHUTTERYEAR_SOURCE_DRIVE");
        let mut tops = vec![source.clone()];
        let mut target = source.clone();
        if std::env::var_os("SHUTTERYEAR_SOURCE_DRIVE").is_some() || std::env::var_os("SHUTTERYEAR_TARGET_DRIVE").is_some() {
            target = new_folder("SHUTTERYEAR_TARGET_DRIVE");
            tops.push(target.clone());
            assert_ne!(Real.device(&source).unwrap(), Real.device(&target).unwrap(), "both folders are on the same drive");
        }
        fs::create_dir(source.join("in")).unwrap();
        let s = Settings { source: source.join("in"), target: target.join("out"), ..Settings::default() };
        let mut case = Case::of(s);
        case.tops = tops;
        case
    }

    /// With folders that belong to somebody else.
    pub fn of(s: Settings) -> Self {
        Case { tops: Vec::new(), s, scanned: Scan::default(), job: Job::default(), now: time("2026-12-23T00:00:00") }
    }

    pub fn top(&self) -> &Path {
        &self.tops[0]
    }

    pub fn put_in(&self, root: &Path, rel: &str, content: &[u8]) -> PathBuf {
        let path = join(root, rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        set_modified(&path, 1_600_000_000_000_000_000);
        path
    }

    pub fn put(&self, rel: &str, content: &[u8]) -> PathBuf {
        self.put_in(&self.s.source, rel, content)
    }

    pub fn tree(&self) -> Tree {
        tree(&self.s.source)
    }

    pub fn target_tree(&self) -> Tree {
        tree(&self.s.target)
    }

    pub fn context<'a>(&'a self, disk: &'a dyn Disk, home: &'a TimeZone) -> Context<'a> {
        Context { job: &self.job, disk, now: self.now, home }
    }

    pub fn try_plan(&mut self, disk: &dyn Disk) -> Result<Plan, Fail> {
        check_folders(&self.s.source, &self.s.target)?;
        self.scanned = scan(&self.s.source, &self.s.target, &self.context(disk, &home()))?;
        make_plan(&self.scanned, &self.s, &mut Cache::default(), &self.context(disk, &home()))
    }

    pub fn plan(&mut self) -> Plan {
        self.try_plan(&Real).unwrap()
    }

    pub fn try_run(&self, plan: &Plan, disk: &dyn Disk) -> Result<Outcome, Fail> {
        run(plan, &self.s, &self.context(disk, &home()))
    }

    pub fn run(&self, plan: &Plan, disk: &dyn Disk) -> Outcome {
        self.try_run(plan, disk).unwrap()
    }

    pub fn sort(&mut self, disk: &dyn Disk) -> (Plan, Outcome) {
        let plan = self.try_plan(disk).unwrap();
        let result = self.run(&plan, disk);
        (plan, result)
    }

    pub fn try_undo(&self, run: &str, disk: &dyn Disk) -> Result<Undone, Fail> {
        undo(&self.s.target, run, &self.context(disk, &home()))
    }

    pub fn undo(&self, run: &str, disk: &dyn Disk) -> Undone {
        self.try_undo(run, disk).unwrap()
    }

    /// Pretends that source and target are on different drives.
    pub fn other_drive(&self) -> Fake<'static> {
        Fake { other_drive: Some(self.s.target.clone()), ..Fake::default() }
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        for top in &self.tops {
            let _ = fs::remove_dir_all(long(top));
        }
    }
}

pub fn set_modified(path: &Path, ns: i64) {
    try_set_modified(path, ns).unwrap();
}

pub fn try_set_modified(path: &Path, ns: i64) -> io::Result<()> {
    let distance = Duration::from_nanos(ns.unsigned_abs());
    let date = if ns < 0 { UNIX_EPOCH - distance } else { UNIX_EPOCH + distance };
    File::options().write(true).open(path)?.set_times(FileTimes::new().set_modified(date))
}

pub fn modified(path: &Path) -> i64 {
    match fs::metadata(path).unwrap().modified().unwrap().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i64,
        Err(e) => -(e.duration().as_nanos() as i64),
    }
}

/// All files except the reports.
pub fn tree(root: &Path) -> Tree {
    let (mut result, mut folders) = (Tree::new(), vec![String::new()]);
    while let Some(folder) = folders.pop() {
        for entry in join(root, &folder).read_dir().into_iter().flatten() {
            let entry = entry.unwrap();
            let name = to_text(&entry.file_name());
            let rel = if folder.is_empty() { name } else { format!("{folder}/{name}") };
            if entry.file_type().unwrap().is_dir() {
                if rel != REPORTS {
                    folders.push(rel);
                }
            } else {
                let mut hash = DefaultHasher::new();
                fs::read(entry.path()).unwrap().hash(&mut hash);
                result.insert(rel, (hash.finish(), modified(&entry.path())));
            }
        }
    }
    result
}

/// Only the files themselves, wherever they are.
pub fn content<'a>(trees: impl IntoIterator<Item = &'a Tree>) -> Vec<u64> {
    let mut all: Vec<_> = trees.into_iter().flat_map(|t| t.values()).map(|f| f.0).collect();
    all.sort_unstable();
    all
}

pub fn goals(plan: &Plan) -> BTreeMap<&str, &str> {
    plan.moves.iter().map(|m| (m.from.as_str(), m.to.as_str())).collect()
}
