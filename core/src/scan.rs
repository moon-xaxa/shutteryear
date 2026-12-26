//! Reads names, sizes and dates of all photos and videos in a folder. Changes nothing.

use crate::Context;
use crate::automatic::FileInfo;
use crate::date::Date;
use crate::disk::{modified, nanos};
use crate::job::Fail;
use crate::paths::{below, child, hidden, join, key, same, to_text};
use crate::reader::{self, Kind};
use crate::sys;
use std::path::Path;

/// Libraries of other programs. They look like one file, sorting their content would destroy them.
const PACKAGES: &[&str] =
    &[".photoslibrary", ".aplibrary", ".migratedphotolibrary", ".lrdata", ".lrlibrary", ".app", ".fcpbundle", ".imovielibrary"];

#[derive(Clone, Debug)]
pub struct ScannedFile {
    pub info: FileInfo,
    pub size: u64,
    /// Change date in nanoseconds since 1970.
    pub mtime: i64,
    pub created: Option<Date>,
}

#[derive(Clone, Debug, Default)]
pub struct Scan {
    /// Ordered by path.
    pub files: Vec<ScannedFile>,
    /// Number of files that are neither photo nor video. They stay where they are.
    pub others: usize,
    /// Number of files whose content is not on this computer.
    pub cloud: usize,
    pub packages: usize,
    pub unreadable: Vec<String>,
}

fn utc(ns: i64) -> Date {
    let seconds = ns.div_euclid(1_000_000_000);
    Date::unix(seconds).expect("nanoseconds do not reach further than the year 2262")
}

pub fn scan(source: &Path, target: &Path, cx: &Context) -> Result<Scan, Fail> {
    cx.job.start("search", 0);
    let skip = below(target, source).map(|t| key(&t));
    let mut result = Scan::default();
    let (mut found, mut folders) = (Vec::new(), vec![String::new()]);
    while let Some(folder) = folders.pop() {
        let entries = join(source, &folder).read_dir().and_then(Iterator::collect::<Result<Vec<_>, _>>);
        let Ok(entries) = entries else {
            result.unreadable.push(folder);
            continue;
        };
        for entry in entries {
            cx.job.check()?;
            let name = to_text(&entry.file_name());
            let rel = child(&folder, &name);
            let Ok(m) = entry.metadata() else {
                result.unreadable.push(rel);
                continue;
            };
            if m.is_symlink() || hidden(&name, &m) {
                continue;
            }
            if m.is_dir() {
                let lower = name.to_lowercase();
                if PACKAGES.iter().any(|p| lower.ends_with(p)) {
                    result.packages += 1;
                } else if skip.as_ref() != Some(&key(&rel)) || !same(&entry.path(), target) {
                    folders.push(rel);
                }
            } else if !m.is_file() {
                // a device or pipe
            } else if reader::kind(Path::new(&name)) == Kind::Other {
                result.others += 1;
            } else if sys::in_cloud(&m) {
                result.cloud += 1;
            } else {
                found.push((rel, m));
                cx.job.found(found.len(), &found[found.len() - 1].0);
            }
        }
    }
    found.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    cx.job.start("read", found.len());
    for (path, m) in found {
        cx.job.step(&path)?;
        // An .aae or .xmp file has no date of its own, it goes with its photo.
        let sidecar = reader::kind(Path::new(&path)) == Kind::Sidecar;
        let content = if sidecar { Ok(reader::Found::default()) } else { reader::read(&join(source, &path)) };
        let (Ok(content), Ok(mtime)) = (content, modified(&m)) else {
            result.unreadable.push(path);
            continue;
        };
        result.files.push(ScannedFile {
            info: FileInfo { path, modified: utc(mtime), model: content.model, dates: content.dates },
            size: m.len(),
            mtime,
            created: m.created().ok().map(|t| utc(nanos(t))),
        });
    }
    Ok(result)
}
