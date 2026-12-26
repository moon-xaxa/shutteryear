//! Moving and copying single files. The only place where something on a drive is renamed or removed.

use crate::job::{Fail, Job};
use crate::paths::exists;
use crate::sys;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File, FileTimes, Metadata};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Ending of a copy that is not finished or not checked yet.
pub const PART: &str = ".shutteryear-part";
pub(crate) const BLOCK: usize = 1 << 20;
/// Enough to see that two files of the same size are different.
const SAMPLE: u64 = 1 << 16;

pub type Hash = [u8; 32];

/// The real drive. The tests replace single operations to simulate full, damaged and missing drives.
pub trait Disk: Sync {
    fn device(&self, path: &Path) -> io::Result<u64> {
        Ok(sys::identity(path)?.0)
    }

    fn free(&self, folder: &Path) -> io::Result<u64> {
        sys::free(folder)
    }

    /// Never overwrites.
    fn rename(&self, a: &Path, b: &Path) -> io::Result<()> {
        sys::rename(a, b)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    /// Reads a finished copy again.
    fn checksum(&self, path: &Path, job: &Job) -> Result<Hash, Fail> {
        checksum(path, job)
    }

    /// Dates and write protection of the original.
    fn copy_details(&self, original: &Path, copy: &Path) -> io::Result<()> {
        copy_details(original, copy)
    }

    /// Adds lines to the journal.
    fn log(&self, journal: &mut File, lines: &str) -> io::Result<()> {
        journal.write_all(lines.as_bytes())
    }

    /// Before locked files are tried again.
    fn wait(&self) {
        std::thread::sleep(Duration::from_secs(2));
    }
}

pub struct Real;

impl Disk for Real {}

/// Why a file is not where the plan wants it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Missing,
    NameTaken,
    Locked,
    DiskFull,
    /// Not the file from the preview any more.
    Changed,
    /// Original and copy exist. Only possible after a crash.
    Both,
    Error,
}

pub(crate) fn reason(e: &io::Error) -> Why {
    if cfg!(windows) {
        match e.raw_os_error() {
            Some(32 | 33) => return Why::Locked,
            Some(39 | 112) => return Why::DiskFull,
            _ => {}
        }
    }
    match e.kind() {
        ErrorKind::NotFound => Why::Missing,
        ErrorKind::AlreadyExists => Why::NameTaken,
        ErrorKind::PermissionDenied => Why::Locked,
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Why::DiskFull,
        _ => Why::Error,
    }
}

/// Nanoseconds since 1970. Dates outside of the years 1677 to 2262 all get the same value, no camera writes them.
pub(crate) fn nanos(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_nanos()).map_or(i64::MIN, |n| -n),
    }
}

pub(crate) fn modified(m: &Metadata) -> io::Result<i64> {
    Ok(nanos(m.modified()?))
}

pub(crate) fn checksum(path: &Path, job: &Job) -> Result<Hash, Fail> {
    let (mut file, mut hash, mut block) = (File::open(path)?, Sha256::new(), vec![0; BLOCK]);
    loop {
        let n = read(&mut file, &mut block)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&block[..n]);
        job.check()?;
    }
}

/// Start and end of the file.
pub(crate) fn sample(path: &Path) -> io::Result<Hash> {
    let (mut file, mut part) = (File::open(path)?, Vec::new());
    let size = file.metadata()?.len();
    (&mut file).take(SAMPLE).read_to_end(&mut part)?;
    file.seek(SeekFrom::Start(size.saturating_sub(SAMPLE)))?;
    file.take(SAMPLE).read_to_end(&mut part)?;
    Ok(Sha256::digest(&part).into())
}

fn read(file: &mut File, block: &mut [u8]) -> io::Result<usize> {
    loop {
        match file.read(block) {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// Must come after the change date: a Mac moves the creation date back if a file was changed before it was created.
/// Useful, but no reason to give up. Linux cannot do this.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(unused_variables))]
fn set_created(file: &File, like: &Metadata) {
    #[cfg(target_os = "macos")]
    use std::os::darwin::fs::FileTimesExt;
    #[cfg(windows)]
    use std::os::windows::fs::FileTimesExt;
    #[cfg(any(windows, target_os = "macos"))]
    if let Ok(created) = like.created() {
        let _ = file.set_times(FileTimes::new().set_created(created));
    }
}

fn copy_details(original: &Path, copy: &Path) -> io::Result<()> {
    sys::copy_attributes(original, copy);
    let m = fs::metadata(original)?;
    let file = File::options().write(true).open(copy)?;
    let mut times = FileTimes::new().set_modified(m.modified()?);
    if let Ok(accessed) = m.accessed() {
        times = times.set_accessed(accessed);
    }
    file.set_times(times)?;
    set_created(&file, &m);
    drop(file);
    let _ = fs::set_permissions(copy, m.permissions()); // USB sticks know no permissions
    Ok(())
}

/// Some drives (exFAT) round the change date to 2 seconds. On the way back the exact value is known.
pub(crate) fn restore_modified(path: &Path, wanted: i64) {
    let Ok(m) = fs::metadata(path) else { return };
    let Ok(now) = modified(&m) else { return };
    if now != wanted && now.abs_diff(wanted) <= 2_000_000_000 {
        let distance = Duration::from_nanos(wanted.unsigned_abs());
        let date = if wanted < 0 { UNIX_EPOCH.checked_sub(distance) } else { UNIX_EPOCH.checked_add(distance) };
        if let (Some(date), Ok(file)) = (date, open_for_dates(path)) {
            let _ = file.set_times(FileTimes::new().set_modified(date));
            set_created(&file, &m);
        }
    }
}

/// Also works for write protected files.
fn open_for_dates(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        File::options().access_mode(windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES).open(path)
    }
    #[cfg(not(windows))]
    File::open(path)
}

/// After a power cut the new name must still be there before the original may go. Not every drive supports this.
fn settle(path: &Path) {
    let file = if cfg!(windows) { File::options().write(true).open(path) } else { File::open(path.parent().unwrap_or(path)) };
    let _ = file.and_then(|f| f.sync_all());
}

fn allow_writing(path: &Path, m: &Metadata) -> io::Result<()> {
    let mut p = m.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.set_mode(p.mode() | 0o600);
    }
    #[cfg(not(unix))]
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    fs::set_permissions(path, p)
}

/// Removes a copy made by this program.
pub(crate) fn discard(path: &Path, disk: &dyn Disk) -> io::Result<()> {
    let Ok(m) = path.symlink_metadata() else { return Ok(()) };
    let _ = allow_writing(path, &m);
    disk.remove(path)
}

pub(crate) fn part_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PART);
    name.into()
}

fn check_unchanged(path: &Path, before: &Metadata) -> io::Result<()> {
    let now = fs::metadata(path)?;
    if (now.len(), modified(&now)?) != (before.len(), modified(before)?) {
        return Err(io::Error::other("original changed while copying"));
    }
    Ok(())
}

/// Copy under a temporary name, compare the checksum, then give it the real name.
pub(crate) fn copy_checked(a: &Path, b: &Path, job: &Job, disk: &dyn Disk) -> Result<(), Fail> {
    if exists(b) {
        return Err(io::Error::from(ErrorKind::AlreadyExists).into());
    }
    let part = part_of(b);
    let source = File::open(a)?;
    let target = File::options().write(true).create_new(true).open(&part)?;
    let result = fill(source, target, a, &part, b, job, disk);
    if result.is_err() {
        let _ = discard(&part, disk); // only the unfinished copy. The first error is the one that counts.
    }
    result
}

fn fill(mut source: File, mut target: File, a: &Path, part: &Path, b: &Path, job: &Job, disk: &dyn Disk) -> Result<(), Fail> {
    let before = source.metadata()?;
    let (mut hash, mut block) = (Sha256::new(), vec![0; BLOCK]);
    loop {
        let n = read(&mut source, &mut block)?;
        if n == 0 {
            break;
        }
        target.write_all(&block[..n])?;
        hash.update(&block[..n]);
        job.check()?;
    }
    target.sync_all()?;
    drop((source, target));
    if disk.checksum(part, job)? != Hash::from(hash.finalize()) {
        return Err(io::Error::other("copy differs from original").into());
    }
    disk.copy_details(a, part)?;
    check_unchanged(a, &before)?;
    disk.rename(part, b)?;
    settle(b);
    Ok(())
}

/// Move. On the same drive only the name changes. Otherwise the original goes after a checked copy.
pub(crate) fn transfer(a: &Path, b: &Path, job: &Job, disk: &dyn Disk) -> Result<(), Fail> {
    if disk.device(a)? == disk.device(b.parent().unwrap_or(b))? {
        match disk.rename(a, b) {
            Err(e) if e.kind() == ErrorKind::CrossesDevices => {} // two drives that look like one, for example a mounted folder
            result => return Ok(result?),
        }
    }
    let before = fs::metadata(a)?;
    copy_checked(a, b, job, disk)?;
    let removed = check_unchanged(a, &before).and_then(|()| remove_original(a, &before, disk));
    if removed.is_err() && exists(a) {
        discard(b, disk)?; // the original stays, so take back the copy
    }
    Ok(removed?)
}

fn remove_original(path: &Path, m: &Metadata, disk: &dyn Disk) -> io::Result<()> {
    match disk.remove(path) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied && m.permissions().readonly() => {
            allow_writing(path, m)?;
            disk.remove(path).inspect_err(|_| {
                let _ = fs::set_permissions(path, m.permissions());
            })
        }
        result => result,
    }
}
