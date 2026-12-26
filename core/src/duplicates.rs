//! Finds files with exactly the same content, among the files to sort and in the target folder.

use crate::Context;
use crate::disk::{Hash, PART, checksum, modified, sample};
use crate::job::Fail;
use crate::paths::{child, hidden, join, key, real, split, split_name, to_text};
use crate::plan::{REPORTS, SPECIAL, Settings, Unit, kind_of};
use crate::reader::Kind;
use crate::scan::Scan;
use crate::sys;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Place {
    /// Number of the file in the scan.
    Source(usize),
    Target,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Entry {
    place: Place,
    path: String,
    mtime: i64,
}

/// Checksums that are known already, so that a changed setting does not read all files again. Belongs to one scan.
#[derive(Default)]
pub struct Cache {
    samples: HashMap<Entry, Option<Hash>>,
    checksums: HashMap<Entry, Option<Hash>>,
}

#[derive(Default)]
pub(crate) struct Duplicates {
    /// Unit -> path of the file that stays.
    pub twins: HashMap<usize, String>,
    /// File -> same files in the target folder.
    pub there: HashMap<usize, Vec<String>>,
}

/// Files in folders that stay together are never duplicates, but others can be duplicates of them.
pub(crate) fn find(
    units: &[Unit],
    scan: &Scan,
    settings: &Settings,
    whole: &[bool],
    cache: &mut Cache,
    cx: &Context,
) -> Result<Duplicates, Fail> {
    let is_media = |file: usize| kind_of(&scan.files[file].info.path) != Kind::Sidecar;
    let mut sizes: HashMap<u64, Vec<Entry>> = HashMap::new();
    for &i in units.iter().flat_map(|u| &u.files) {
        let f = &scan.files[i];
        if f.size > 0 && is_media(i) {
            let entry = Entry { place: Place::Source(i), path: f.info.path.clone(), mtime: f.mtime };
            sizes.entry(f.size).or_default().push(entry);
        }
    }
    add_target(&mut sizes, settings, cx)?;

    let mut candidates: Vec<_> = sizes.into_iter().filter(|(_, g)| g.len() > 1).collect();
    candidates.sort_unstable_by_key(|g| g.0);
    cx.job.start("compare", 2 * candidates.iter().map(|g| g.1.len()).sum::<usize>());
    let mut content = HashMap::new();
    let mut kept: HashMap<Hash, String> = HashMap::new();
    let mut in_target: HashMap<Hash, Vec<String>> = HashMap::new();
    for (_, group) in candidates {
        let path = |e: &Entry| join(if e.place == Place::Target { &settings.target } else { &settings.source }, &e.path);
        for (_, group) in equal(group, &mut cache.samples, cx, |e| Ok(sample(&path(e))?))? {
            for (hash, group) in equal(group, &mut cache.checksums, cx, |e| checksum(&path(e), cx.job))? {
                for e in group {
                    if let Place::Source(i) = e.place {
                        content.insert(i, hash);
                    } else {
                        kept.entry(hash).or_insert_with(|| e.path.clone());
                        in_target.entry(hash).or_default().push(e.path);
                    }
                }
            }
        }
    }

    // The best copy comes first and stays.
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_by_cached_key(|&i| {
        let first = scan.files[units[i].files[0]].info.path.as_str();
        let stem = split_name(split(first).1).0;
        let level = units[i].pick.map_or(2, |p| p.level as usize);
        (!whole[i], usize::MAX - units[i].files.len(), level, looks_copied(stem), first.chars().count(), first)
    });
    let mut result = Duplicates::default();
    for i in order {
        let media: Vec<usize> = units[i].files.iter().copied().filter(|&f| is_media(f)).collect();
        let known = |f: &usize| kept.get(content.get(f)?);
        if let Some(twin) = media.first().and_then(known)
            && !whole[i]
            && media.iter().all(|f| known(f).is_some())
        {
            result.twins.insert(i, twin.clone());
        } else {
            for f in media {
                if let Some(hash) = content.get(&f) {
                    kept.entry(*hash).or_insert_with(|| scan.files[f].info.path.clone());
                }
            }
        }
    }
    let there = content.iter().filter_map(|(file, hash)| Some((*file, in_target.get(hash)?.clone())));
    result.there = there.collect();
    Ok(result)
}

fn looks_copied(stem: &str) -> bool {
    let lower = stem.to_lowercase();
    let number = stem.strip_suffix(')').map(|s| (s, s.trim_end_matches(|c: char| c.is_ascii_digit())));
    number.is_some_and(|(s, rest)| s.len() > rest.len() && rest.ends_with('('))
        || lower.contains("copy")
        || lower.contains("kopie")
}

/// Adds the files of the target folder that have the size of a file to sort.
fn add_target(sizes: &mut HashMap<u64, Vec<Entry>>, settings: &Settings, cx: &Context) -> Result<(), Fail> {
    let skip: HashSet<String> = SPECIAL.iter().map(|s| key(s.1)).chain([key(REPORTS)]).collect();
    let top = real(&settings.target);
    let own = key(&to_text(real(&settings.source).as_os_str())); // the source may lie inside the target
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        cx.job.check()?;
        let Ok(entries) = join(&top, &folder).read_dir() else { continue };
        let mut entries: Vec<_> = entries.flatten().map(|e| (to_text(&e.file_name()), e)).collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (name, entry) in entries {
            let Ok(m) = entry.metadata() else { continue };
            // A photo in the recycle bin is not a second copy.
            if m.is_symlink() || hidden(&name, &m) || folder.is_empty() && m.is_dir() && skip.contains(&key(&name)) {
                continue;
            }
            let path = child(&folder, &name);
            if m.is_dir() {
                if key(&to_text(entry.path().as_os_str())) != own {
                    folders.push(path);
                }
            } else if m.is_file()
                && !sys::in_cloud(&m)
                && !name.ends_with(PART)
                && let Some(group) = sizes.get_mut(&m.len())
            {
                group.push(Entry { place: Place::Target, path, mtime: modified(&m)? });
            }
        }
    }
    Ok(())
}

/// Groups of files with the same checksum. Files that cannot be read are equal to nothing.
fn equal(
    entries: Vec<Entry>,
    cache: &mut HashMap<Entry, Option<Hash>>,
    cx: &Context,
    calculate: impl Fn(&Entry) -> Result<Hash, Fail>,
) -> Result<Vec<(Hash, Vec<Entry>)>, Fail> {
    let mut groups: HashMap<Hash, Vec<Entry>> = HashMap::new();
    for e in entries {
        let hash = match cache.get(&e) {
            Some(hash) => *hash,
            None => {
                let hash = match calculate(&e) {
                    Ok(hash) => Some(hash),
                    Err(Fail::Io(_)) => None,
                    Err(other) => return Err(other),
                };
                cache.insert(e.clone(), hash);
                hash
            }
        };
        cx.job.step(&e.path)?;
        if let Some(hash) = hash {
            groups.entry(hash).or_default().push(e);
        }
    }
    Ok(groups.into_iter().filter(|g| g.1.len() > 1).collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn copied_names() {
        for (stem, wanted) in
            [("x (1)", true), ("x (12)", true), ("Kopie von x", true), ("x COPY", true), ("x ()", false), ("x 1)", false)]
        {
            assert_eq!(super::looks_copied(stem), wanted, "{stem}");
        }
    }
}
