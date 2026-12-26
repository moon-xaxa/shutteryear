//! Carries out a plan. Every move is written to the journal before it happens, so that undo works after a crash as well.

use crate::Context;
use crate::automatic::Level;
use crate::date::Time;
use crate::disk::{BLOCK, Disk, Why, copy_checked, modified, reason, transfer};
use crate::job::{Fail, Problem};
use crate::paths::{below, check_folders, exists, join, to_text};
use crate::plan::{Move, Plan, REPORTS, Settings, space};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const JOURNAL: &str = "journal.jsonl";
/// How often a locked file is tried.
const TRIES: usize = 3;
/// Space that must stay free on the target drive.
const RESERVE: u64 = 100 * BLOCK as u64;

/// Why the work ended early.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stopped {
    Cancelled,
    DiskFull,
    DriveGone,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Failed {
    pub path: String,
    pub why: Why,
}

#[derive(Clone, Debug, Serialize)]
pub struct Outcome {
    /// Folder of this run inside of the reports, also its name for undo.
    pub run: String,
    pub done: usize,
    pub failed: Vec<Failed>,
    /// Files that the final check did not find where they should be.
    pub wrong: Vec<String>,
    /// Files that were not started.
    pub open: usize,
    pub stopped: Option<Stopped>,
    pub copy: bool,
    pub report: PathBuf,
}

pub(crate) struct Journal<'a> {
    file: File,
    disk: &'a dyn Disk,
}

impl<'a> Journal<'a> {
    pub fn path(folder: &Path) -> PathBuf {
        folder.join(JOURNAL)
    }

    pub fn open(folder: &Path, disk: &'a dyn Disk) -> io::Result<Self> {
        let mut file = File::options().read(true).append(true).create(true).open(Self::path(folder))?;
        let mut last = *b"\n";
        if file.metadata()?.len() > 0 {
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
        }
        if last != *b"\n" {
            file.write_all(b"\n")?; // a crash left half a line, the next one must not be glued to it
        }
        Ok(Journal { file, disk })
    }

    pub fn write(&mut self, line: Value) -> io::Result<()> {
        self.disk.log(&mut self.file, &format!("{line}\n"))
    }

    /// Returns when the lines are really on the drive.
    fn write_safely(&mut self, lines: impl Iterator<Item = Value>) -> io::Result<()> {
        let text: String = lines.map(|line| format!("{line}\n")).collect();
        self.disk.log(&mut self.file, &text)?;
        self.file.sync_all()
    }
}

/// Creates missing folders and notes them, so that undo can remove them again if they are empty.
fn make_folder(folder: &Path, target: &Path, journal: &mut Journal) -> io::Result<()> {
    let missing: Vec<&Path> = folder.ancestors().take_while(|f| !f.is_dir()).collect();
    if missing.len() == folder.ancestors().count() {
        return Err(io::ErrorKind::NotFound.into()); // the drive is gone
    }
    for f in missing.into_iter().rev() {
        if let Some(rel) = below(f, target).filter(|rel| !rel.is_empty()) {
            journal.write(json!({ "folder": rel }))?;
        }
        fs::create_dir(f)?;
    }
    Ok(())
}

struct Run<'a> {
    moves: Vec<&'a Move>,
    /// None: not started.
    results: Vec<Option<Result<(), Why>>>,
    settings: &'a Settings,
    cx: &'a Context<'a>,
    folder: PathBuf,
}

impl Run<'_> {
    fn paths(&self, i: usize) -> (PathBuf, PathBuf) {
        (join(&self.settings.source, &self.moves[i].from), join(&self.settings.target, &self.moves[i].to))
    }

    /// An error of the journal ends the work: nothing may happen without a note.
    fn work(&mut self, journal: &mut Journal) -> Result<Option<Stopped>, Fail> {
        self.cx.job.start(if self.settings.copy { "copy" } else { "move" }, self.moves.len());
        let mut waiting: Vec<usize> = (0..self.moves.len()).collect();
        for attempt in 1..=TRIES {
            let mut again = Vec::new();
            for i in waiting {
                self.cx.job.check()?;
                match self.one(i, journal) {
                    Err(Fail::Io(e)) => {
                        let why = reason(&e);
                        if self.results[i] != Some(Ok(())) {
                            self.results[i] = Some(Err(why)); // the file can be at its place although the journal is full
                        }
                        if !self.settings.source.is_dir() || !self.folder.is_dir() {
                            return Ok(Some(Stopped::DriveGone));
                        }
                        if why == Why::DiskFull {
                            return Ok(Some(Stopped::DiskFull));
                        }
                        if self.results[i] == Some(Err(Why::Locked)) && attempt < TRIES {
                            again.push(i);
                            continue;
                        }
                    }
                    other => other?,
                }
                if let Some(Err(why)) = self.results[i] {
                    journal.write(json!({ "failed": i, "why": why }))?;
                }
                self.cx.job.step(&self.moves[i].from)?;
            }
            if again.is_empty() {
                break;
            }
            waiting = again;
            self.cx.disk.wait();
        }
        Ok(None)
    }

    fn one(&mut self, i: usize, journal: &mut Journal) -> Result<(), Fail> {
        let (a, b) = self.paths(i);
        let now = fs::metadata(&a)?;
        if (now.len(), modified(&now)?) != (self.moves[i].size, self.moves[i].mtime) {
            self.results[i] = Some(Err(Why::Changed));
            return Ok(());
        }
        make_folder(b.parent().unwrap_or(&b), &self.settings.target, journal)?;
        journal.write(json!({ "do": i }))?;
        let action = if self.settings.copy { copy_checked } else { transfer };
        action(&a, &b, self.cx.job, self.cx.disk)?;
        self.results[i] = Some(Ok(()));
        journal.write(json!({ "done": i, "mtime": modified(&fs::metadata(&b)?)? }))?;
        Ok(())
    }

    /// Looks at the disk again. Returns files that are not where they should be.
    fn verify(&self) -> Vec<String> {
        self.cx.job.start("verify", self.moves.len());
        let mut wrong = Vec::new();
        for (i, m) in self.moves.iter().enumerate() {
            let (a, b) = self.paths(i);
            let fine = match self.results[i] {
                Some(Ok(())) => b.metadata().is_ok_and(|b| b.is_file() && b.len() == m.size) && exists(&a) == self.settings.copy,
                Some(Err(Why::Missing)) => true,
                _ => exists(&a),
            };
            if !fine {
                wrong.push(m.from.clone());
            }
            self.cx.job.count(&m.from);
        }
        wrong
    }
}

pub fn run(plan: &Plan, settings: &Settings, cx: &Context) -> Result<Outcome, Fail> {
    check_folders(&settings.source, &settings.target)?;
    if let Some(s) = space(settings, &plan.moves, cx)?
        && s.needed + RESERVE > s.free
    {
        return Err(Problem::DiskFull { needed: s.needed, free: s.free }.into());
    }
    let start = short(Time::now(cx.home), true).replace(':', "-");
    let reports = join(&settings.target, REPORTS);
    fs::create_dir_all(&reports)?;
    let mut name = start.clone();
    let mut n = 1;
    while let Err(e) = fs::create_dir(reports.join(&name)) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
        n += 1;
        name = format!("{start} ({n})");
    }
    let folder = reports.join(&name);

    let moves: Vec<&Move> = plan.moves.iter().filter(|m| !m.skip).collect();
    let mut run = Run { results: vec![None; moves.len()], moves, settings, cx, folder };
    let mut journal = Journal::open(&run.folder, cx.disk)?;
    let source = to_text(std::path::absolute(&settings.source)?.as_os_str());
    let head = json!({ "start": start, "version": VERSION, "source": source, "copy": settings.copy });
    let lines = run
        .moves
        .iter()
        .enumerate()
        .map(|(i, m)| json!({ "plan": i, "from": m.from, "to": m.to, "size": m.size, "mtime": m.mtime }));
    let result = match journal.write_safely([head].into_iter().chain(lines)) {
        Ok(()) => run.work(&mut journal),
        Err(e) => Err(e.into()),
    };
    let mut stopped = match result {
        Ok(stopped) => stopped,
        Err(Fail::Cancelled) => Some(Stopped::Cancelled),
        Err(Fail::Io(e)) if reason(&e) == Why::DiskFull => Some(Stopped::DiskFull),
        Err(Fail::Io(_)) => Some(Stopped::DriveGone),
        Err(problem) => return Err(problem),
    };
    cx.job.resume();
    let mut wrong = Vec::new();
    if stopped != Some(Stopped::DriveGone) {
        wrong = run.verify();
        let end = json!({ "end": stopped.map_or(json!("finished"), |s| json!(s)) });
        let written = journal.write_safely([end].into_iter()).and_then(|()| write_report(&run, plan));
        if written.is_err() {
            stopped = stopped.or(Some(Stopped::DriveGone));
        }
    }
    let failed = run.moves.iter().zip(&run.results).filter_map(|(m, r)| Some(Failed { path: m.from.clone(), why: (*r)?.err()? }));
    Ok(Outcome {
        run: name,
        done: run.results.iter().filter(|r| **r == Some(Ok(()))).count(),
        failed: failed.collect(),
        wrong,
        open: run.results.iter().filter(|r| r.is_none()).count(),
        stopped,
        copy: settings.copy,
        report: settings.target.join(REPORTS),
    })
}

/// 2021-05-03 14:07, with seconds if wanted.
pub(crate) fn short(time: Time, seconds: bool) -> String {
    let text = time.date().map(|d| d.to_string().replace('T', " ")).unwrap_or_default();
    text.get(..if seconds { 19 } else { 16 }).unwrap_or_default().to_string()
}

pub(crate) fn level_name(level: Option<Level>) -> &'static str {
    match level {
        Some(Level::Certain) => "certain",
        Some(Level::Estimated) => "estimated",
        None => "unknown",
    }
}

/// For Excel: with a mark for UTF-8 and semicolons.
fn write_report(run: &Run, plan: &Plan) -> io::Result<()> {
    let field = |text: &str| {
        // A name like "=1+1.jpg" must not become a formula.
        let text = if text.starts_with(['=', '+', '-', '@']) { format!("'{text}") } else { text.to_string() };
        if text.contains([';', '"', '\n', '\r']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text }
    };
    let mut lines =
        String::from("\u{FEFF}from;to;date;date source;certainty;date in the file before clock correction;same as;result\r\n");
    let mut results = run.results.iter();
    // Skipped files do not have a result.
    for m in &plan.moves {
        let result = match if m.skip { None } else { results.next() } {
            None => "duplicate, not copied".to_string(),
            Some(None) => "not started".to_string(),
            Some(Some(Ok(()))) => "done".to_string(),
            Some(Some(Err(why))) => json!(why).as_str().unwrap_or_default().to_string(),
        };
        let date = |t: Option<Time>| t.map(|t| short(t, false)).unwrap_or_default();
        let row = [
            &m.from,
            &m.to,
            &date(m.date),
            m.source.unwrap_or_default(),
            level_name(m.level),
            &date(m.was),
            m.twin.as_deref().unwrap_or_default(),
            &result,
        ];
        lines += &(row.map(field).join(";") + "\r\n");
    }
    fs::write(run.folder.join("report.csv"), lines)
}
