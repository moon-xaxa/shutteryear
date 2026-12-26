//! Progress, cancel switch and errors, shared with the interface.

use serde::Serialize;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub phase: &'static str,
    pub done: u64,
    pub total: u64,
    /// File that is worked on.
    pub current: String,
}

#[derive(Default)]
pub struct Job {
    progress: Mutex<Progress>,
    cancelled: AtomicBool,
}

impl Job {
    fn lock(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn progress(&self) -> Progress {
        self.lock().clone()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn start(&self, phase: &'static str, total: usize) {
        *self.lock() = Progress { phase, total: total as u64, ..Progress::default() };
    }

    /// Cannot be cancelled.
    pub(crate) fn count(&self, current: &str) {
        let mut p = self.lock();
        p.done += 1;
        p.current.replace_range(.., current);
    }

    pub(crate) fn step(&self, current: &str) -> Result<(), Fail> {
        self.count(current);
        self.check()
    }

    /// While the number of files is not known yet.
    pub(crate) fn found(&self, total: usize, current: &str) {
        let mut p = self.lock();
        p.total = total as u64;
        p.current.replace_range(.., current);
    }

    pub(crate) fn check(&self) -> Result<(), Fail> {
        if self.cancelled.load(Ordering::Relaxed) { Err(Fail::Cancelled) } else { Ok(()) }
    }

    /// What was cancelled has ended, the next step runs normally.
    pub(crate) fn resume(&self) {
        self.cancelled.store(false, Ordering::Relaxed);
    }
}

/// Something the user has to change. The interface translates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "problem", content = "values", rename_all = "snake_case")]
pub enum Problem {
    SourceMissing,
    TargetMissing,
    SameFolder,
    SystemFolder,
    DiskFull {
        needed: u64,
        free: u64,
    },
    RunMissing,
    /// After copying there is nothing to undo, the originals are still there.
    UndoCopy,
    /// Only one work at a time.
    Busy,
    /// Nothing was searched yet, or the plan was already carried out.
    NoScan,
}

#[derive(Debug)]
pub enum Fail {
    Cancelled,
    Io(io::Error),
    Problem(Problem),
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        Fail::Io(e)
    }
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Fail::Problem(p)
    }
}
