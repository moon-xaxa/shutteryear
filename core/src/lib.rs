//! Sorting logic of Shutteryear, without any user interface.
//!
//! Rules: nothing is overwritten, no plan changes a file, every move is written to the journal before it happens.
//! An original is removed in one place only (disk::transfer), after its copy on the other drive had the same SHA-256.

pub mod automatic;
pub mod date;
pub mod disk;
mod duplicates;
pub mod job;
pub mod paths;
pub mod plan;
pub mod reader;
pub mod run;
pub mod scan;
pub mod session;
pub mod summary;
mod sys;
pub mod undo;

/// What every step needs from outside.
pub struct Context<'a> {
    pub job: &'a job::Job,
    pub disk: &'a dyn disk::Disk,
    pub now: date::Time,
    /// Time zone of the user.
    pub home: &'a jiff::tz::TimeZone,
}
