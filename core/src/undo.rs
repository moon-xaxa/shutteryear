//! Puts the files of an earlier run back. Works after a crash as well.

use crate::Context;
use crate::disk::{Why, discard, modified, part_of, reason, restore_modified, transfer};
use crate::job::{Fail, Problem};
use crate::paths::{exists, join, listing, to_name};
use crate::plan::REPORTS;
use crate::run::{Failed, Journal, Stopped};
use serde::Serialize;
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

struct Planned {
    from: String,
    to: String,
    size: u64,
    mtime: i64,
}

/// What the journal of a run says.
#[derive(Default)]
struct Notes {
    plan: BTreeMap<u64, Planned>,
    started: BTreeSet<u64>,
    /// Change date at the new place.
    done: BTreeMap<u64, Option<i64>>,
    undone: HashSet<u64>,
    failed: HashSet<u64>,
    folders: BTreeSet<String>,
    start: Option<String>,
    end: Option<String>,
    source: String,
    copy: bool,
}

fn load(folder: &Path) -> io::Result<Notes> {
    let mut n = Notes::default();
    for line in fs::read(Journal::path(folder))?.split(|c| *c == b'\n') {
        let Ok(x) = serde_json::from_slice::<Value>(line) else { continue }; // half a line after a power cut
        let number = |name: &str| x[name].as_u64();
        let text = |name: &str| x[name].as_str().map(String::from);
        if let Some(i) = number("plan") {
            if let (Some(from), Some(to), Some(size), Some(mtime)) =
                (text("from"), text("to"), number("size"), x["mtime"].as_i64())
            {
                n.plan.insert(i, Planned { from, to, size, mtime });
            }
        } else if let Some(i) = number("do") {
            n.started.insert(i);
        } else if let Some(i) = number("done") {
            n.done.insert(i, x["mtime"].as_i64());
        } else if let Some(i) = number("undone") {
            n.undone.insert(i);
        } else if let Some(i) = number("failed") {
            n.failed.insert(i);
        } else if let Some(folder) = text("folder") {
            n.folders.insert(folder);
        } else if let (Some(start), Some(source)) = (text("start"), text("source")) {
            (n.start, n.source, n.copy) = (Some(start), source, x["copy"] == true);
        } else if let Some(end) = text("end") {
            n.end = Some(end);
        }
    }
    Ok(n)
}

/// An earlier run in the target folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Earlier {
    pub run: String,
    /// Files that are still at their new place.
    pub count: usize,
    pub copy: bool,
    /// "finished", the reason why it ended early, or None after a crash.
    pub finished: Option<String>,
    pub source: String,
    /// Undo is possible.
    pub undo: bool,
}

/// Newest first.
pub fn history(target: &Path) -> Vec<Earlier> {
    let top = join(target, REPORTS);
    let mut names = listing(&top);
    names.reverse();
    let notes = names.into_iter().filter_map(|name| Some((load(&top.join(to_name(&name))).ok()?, name)));
    let earlier = notes.filter(|(n, _)| n.start.is_some()).map(|(n, run)| {
        let count = if n.end.is_none() {
            n.started.iter().filter(|i| !n.failed.contains(i) && !n.undone.contains(i)).count()
        } else {
            n.done.keys().filter(|i| !n.undone.contains(i)).count()
        };
        Earlier { run, count, copy: n.copy, finished: n.end, source: n.source, undo: count > 0 && !n.copy }
    });
    earlier.collect()
}

#[derive(Clone, Debug, Serialize)]
pub struct Undone {
    pub undone: usize,
    pub failed: Vec<Failed>,
    pub stopped: Option<Stopped>,
}

pub fn undo(target: &Path, run: &str, cx: &Context) -> Result<Undone, Fail> {
    let single = Path::new(run).components().count() == 1 && !run.contains(['/', '\\']) && !matches!(run, "." | "..");
    let folder = join(target, REPORTS).join(to_name(run));
    if !single || !Journal::path(&folder).is_file() {
        return Err(Problem::RunMissing.into());
    }
    let notes = load(&folder)?;
    if notes.copy {
        return Err(Problem::UndoCopy.into());
    }
    let source = PathBuf::from(to_name(&notes.source));
    if notes.start.is_none() || !source.is_dir() {
        return Err(Problem::SourceMissing.into());
    }
    // After a crash the last lines can be missing, so the whole plan is compared with the disk.
    let mut todo: BTreeSet<u64> = notes.started.iter().chain(notes.done.keys()).copied().collect();
    if notes.end.is_none() {
        todo.extend(notes.plan.keys());
    }
    todo.retain(|i| !notes.undone.contains(i) && !notes.failed.contains(i));
    cx.job.start("undo", todo.len());
    let mut journal = Journal::open(&folder, cx.disk)?;
    let mut result = Undone { undone: 0, failed: Vec::new(), stopped: None };
    for &i in todo.iter().rev() {
        if cx.job.check().is_err() {
            result.stopped = Some(Stopped::Cancelled);
            break;
        }
        let Some(m) = notes.plan.get(&i) else {
            result.failed.push(Failed { path: format!("{i}?"), why: Why::Error }); // damaged journal
            continue;
        };
        let why = match put_back(i, m, &notes, &source, target, cx) {
            Ok(moved) => {
                result.undone += usize::from(moved);
                journal.write(json!({ "undone": i }))?;
                None
            }
            Err(Stop::Because(why)) => Some(why),
            Err(Stop::Fail(Fail::Io(e))) => Some(reason(&e)),
            Err(Stop::Fail(Fail::Cancelled)) => {
                result.stopped = Some(Stopped::Cancelled);
                break;
            }
            Err(Stop::Fail(problem)) => return Err(problem),
        };
        if let Some(why) = why {
            result.failed.push(Failed { path: m.to.clone(), why });
        }
        cx.job.count(&m.to);
    }
    cx.job.resume();
    let mut folders: Vec<&String> = notes.folders.iter().collect();
    folders.sort_by_key(|f| Reverse(f.len()));
    for f in folders {
        let _ = fs::remove_dir(join(target, f)); // removes empty folders only
    }
    Ok(result)
}

enum Stop {
    Because(Why),
    Fail(Fail),
}

impl<E: Into<Fail>> From<E> for Stop {
    fn from(e: E) -> Self {
        Stop::Fail(e.into())
    }
}

/// True if the file was moved, false if it is still at its old place.
fn put_back(i: u64, m: &Planned, notes: &Notes, source: &Path, target: &Path, cx: &Context) -> Result<bool, Stop> {
    let (a, mut b) = (join(source, &m.from), join(target, &m.to));
    let (started, done) = (notes.started.contains(&i), notes.done.contains_key(&i));
    let part = part_of(&b);
    if !done && a.is_file() && exists(&part) {
        discard(&part, cx.disk)?; // unfinished copy from the crash, the original is still there
    }
    if exists(&a) {
        return match (done, started && exists(&b)) {
            (true, _) => Err(Stop::Because(Why::NameTaken)),
            (_, true) => Err(Stop::Because(Why::Both)),
            _ => Ok(false),
        };
    }
    let back = part_of(&a);
    if exists(&b) {
        discard(&back, cx.disk)?; // unfinished copy of an undo that crashed
    } else if started && !done && part.is_file() {
        b = part; // power cut: the original was already removed, so this copy was checked and complete
    } else if back.metadata().is_ok_and(|p| p.is_file() && p.len() == m.size) {
        cx.disk.rename(&back, &a)?; // the same during an undo
        restore_modified(&a, m.mtime);
        return Ok(true);
    } else if started {
        return Err(Stop::Because(Why::Missing));
    } else {
        return Ok(false);
    }
    let now = fs::metadata(&b)?;
    let date = modified(&now)?;
    if now.len() != m.size || notes.done.get(&i).copied().flatten().is_some_and(|d| d != date) {
        return Err(Stop::Because(Why::Changed));
    }
    fs::create_dir_all(a.parent().unwrap_or(&a))?;
    transfer(&b, &a, cx.job, cx.disk)?;
    restore_modified(&a, m.mtime);
    Ok(true)
}
