//! Names and folders. Inside the program a path is a text with / between the folders, relative to source or target.

use crate::job::Problem;
use crate::sys;
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// Old drives can hold names that are not valid text. Their broken parts become characters from the private area of Unicode,
/// so that to_name() finds the exact name again.
#[cfg(unix)]
mod broken {
    use super::*;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    const BASE: u32 = 0x10_FE00; // + byte 80 to FF

    fn mark(byte: u8) -> char {
        char::from_u32(BASE + u32::from(byte)).unwrap_or_default()
    }

    fn marked(c: char) -> Option<u8> {
        u8::try_from(u32::from(c).checked_sub(BASE)?).ok().filter(|b| *b >= 0x80)
    }

    pub fn to_text(name: &OsStr) -> String {
        let mut text = String::new();
        for part in name.as_bytes().utf8_chunks() {
            for c in part.valid().chars() {
                match marked(c) {
                    Some(_) => text.extend(c.encode_utf8(&mut [0; 4]).bytes().map(mark)), // the character itself was in the name
                    None => text.push(c),
                }
            }
            text.extend(part.invalid().iter().copied().map(mark));
        }
        text
    }

    pub fn to_name(text: &str) -> OsString {
        let mut name = Vec::new();
        for c in text.chars() {
            match marked(c) {
                Some(b) => name.push(b),
                None => name.extend(c.encode_utf8(&mut [0; 4]).bytes()),
            }
        }
        OsString::from_vec(name)
    }
}

#[cfg(windows)]
mod broken {
    use super::*;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const BASE: u32 = 0x10_F000; // + half of a surrogate pair, D800 to DFFF

    fn mark(half: u16) -> char {
        char::from_u32(BASE + u32::from(half) - 0xD800).unwrap_or_default()
    }

    fn marked(c: char) -> Option<u16> {
        let n = u32::from(c).checked_sub(BASE).filter(|n| *n < 0x800)?;
        Some(0xD800 + n as u16)
    }

    pub fn to_text(name: &OsStr) -> String {
        let mut text = String::new();
        for c in char::decode_utf16(name.encode_wide()) {
            match c {
                Ok(c) if marked(c).is_some() => text.extend(c.encode_utf16(&mut [0; 2]).iter().copied().map(mark)),
                Ok(c) => text.push(c),
                Err(e) => text.push(mark(e.unpaired_surrogate())),
            }
        }
        text
    }

    pub fn to_name(text: &str) -> OsString {
        let mut name = Vec::new();
        for c in text.chars() {
            match marked(c) {
                Some(half) => name.push(half),
                None => name.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            }
        }
        OsString::from_wide(&name)
    }
}

pub use broken::{to_name, to_text};

/// Absolute path. On Windows in the form that allows more than 260 characters and names like "a.".
pub fn long(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(p)) = path.components().next() {
            let (start, rest) = match p.kind() {
                Prefix::Disk(_) => (r"\\?\", path.clone().into_os_string()),
                Prefix::UNC(..) => {
                    use std::os::windows::ffi::{OsStrExt, OsStringExt};
                    let rest: Vec<u16> = path.as_os_str().encode_wide().skip(2).collect();
                    (r"\\?\UNC\", OsString::from_wide(&rest))
                }
                _ => return path,
            };
            let mut long = OsString::from(start);
            long.push(rest);
            return long.into();
        }
    }
    path
}

pub fn join(root: &Path, rel: &str) -> PathBuf {
    let mut path = long(root);
    path.extend(rel.split('/').filter(|part| !part.is_empty()).map(to_name));
    path
}

/// Names that at least one file system treats as the same: Trip and trip, or an umlaut as one or two characters.
pub fn key(name: &str) -> String {
    name.nfc().flat_map(char::to_uppercase).flat_map(char::to_lowercase).collect()
}

/// Folder and name.
pub fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Name without extension, extension with its dot.
pub fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if name[..i].contains(|c| c != '.') => name.split_at(i),
        _ => (name, ""),
    }
}

pub fn child(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") }
}

/// Also true for a link that leads nowhere.
pub fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

fn identity(path: &Path) -> Option<(u64, u64)> {
    sys::identity(path).ok().filter(|id| id.1 != 0)
}

/// Without links. The end of the path does not have to exist yet.
pub fn real(path: &Path) -> PathBuf {
    let path = long(path);
    for start in path.ancestors() {
        if let Ok(found) = start.canonicalize() {
            return match path.strip_prefix(start) {
                Ok(rest) if !rest.as_os_str().is_empty() => found.join(rest),
                _ => found,
            };
        }
    }
    path
}

/// Path relative to the folder, "" if it is the folder itself, None if it is outside.
///
/// Compares the folders on the disk, not only their names: Pictures and pictures are the same folder on most Macs.
pub fn below(path: &Path, folder: &Path) -> Option<String> {
    let (mut path, folder) = (real(path), real(folder));
    let wanted = identity(&folder);
    let mut names = Vec::new();
    loop {
        let same_name =
            if cfg!(windows) { key(&to_text(path.as_os_str())) == key(&to_text(folder.as_os_str())) } else { path == folder };
        if same_name || wanted.is_some() && identity(&path) == wanted {
            break;
        }
        names.push(to_text(path.file_name()?));
        path.pop();
    }
    names.reverse();
    Some(names.join("/"))
}

pub fn inside(path: &Path, folder: &Path) -> bool {
    below(path, folder).is_some()
}

pub fn same(a: &Path, b: &Path) -> bool {
    below(a, b).is_some_and(|rest| rest.is_empty())
}

/// Hidden files and folders, also the recycle bin of every system.
pub fn hidden(name: &str, m: &Metadata) -> bool {
    name.starts_with('.') || sys::marked_hidden(m)
}

/// Names of everything in a folder, in a fixed order. Nothing if it does not exist.
pub(crate) fn listing(folder: &Path) -> Vec<String> {
    let entries = folder.read_dir().into_iter().flatten().flatten();
    let mut names: Vec<_> = entries.map(|e| to_text(&e.file_name())).collect();
    names.sort_unstable();
    names
}

/// Can files be sorted from this folder into that one?
pub fn check_folders(source: &Path, target: &Path) -> Result<(), Problem> {
    if !source.is_dir() {
        return Err(Problem::SourceMissing);
    }
    let drive = target.ancestors().last().unwrap_or(target);
    if !target.is_absolute() || !drive.is_dir() || target.exists() && !target.is_dir() {
        return Err(Problem::TargetMissing);
    }
    if same(source, target) {
        return Err(Problem::SameFolder);
    }
    let system: Vec<PathBuf> = if cfg!(windows) {
        ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"]
            .iter()
            .filter_map(std::env::var_os)
            .map(Into::into)
            .collect()
    } else {
        let mut folders = vec!["/usr", "/etc", "/System", "/Library", "/Applications", "/bin"];
        if !cfg!(target_os = "macos") {
            folders.push("/var"); // on a Mac it also holds the temporary folders of the user
        }
        folders.into_iter().map(Into::into).collect()
    };
    if system.iter().filter(|s| s.is_dir()).any(|s| inside(source, s) || inside(s, source) || inside(target, s)) {
        return Err(Problem::SystemFolder);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_are_not_text() {
        #[cfg(unix)]
        let broken: Vec<OsString> = {
            use std::os::unix::ffi::OsStringExt;
            [&b"b\xff\xe4.jpg"[..], b"\xf0\x9f", "\u{10FEFF}\u{10FE80}x".as_bytes()]
                .iter()
                .map(|b| OsString::from_vec(b.to_vec()))
                .collect()
        };
        #[cfg(windows)]
        let broken: Vec<OsString> = {
            use std::os::windows::ffi::OsStringExt;
            [&[0x62, 0xD800, 0x2E][..], &[0xDC00, 0xD83D], &[0xDBFC, 0xDC05, 0x78]]
                .iter()
                .map(|b| OsString::from_wide(b))
                .collect()
        };
        for name in broken {
            assert_eq!(to_name(&to_text(&name)), name);
        }
        assert_eq!(to_text(OsStr::new("Bär 📷.jpg")), "Bär 📷.jpg");
        assert_eq!(to_name("Bär 📷.jpg"), "Bär 📷.jpg");
    }

    #[test]
    fn keys() {
        for (a, b) in [("Bär", "BA\u{308}R"), ("Straße", "STRASSE"), ("ΣΑΣ", "σας"), ("Trip", "trip")] {
            assert_eq!(key(a), key(b));
        }
        assert_ne!(key("a"), key("ä"));
    }

    #[test]
    fn parts_of_a_name() {
        for (name, parts) in
            [("a.jpg", ("a", ".jpg")), ("a.b.jpg", ("a.b", ".jpg")), ("a.", ("a", ".")), ("a", ("a", "")), ("..a", ("..a", ""))]
        {
            assert_eq!(split_name(name), parts);
        }
        assert_eq!((split("a/b/c"), split("c")), (("a/b", "c"), ("", "c")));
    }

    #[test]
    #[cfg(windows)]
    fn long_paths() {
        assert_eq!(long(Path::new(r"C:\a\..\b/c")), Path::new(r"\\?\C:\b\c"));
        assert_eq!(long(Path::new(r"\\server\share\a")), Path::new(r"\\?\UNC\server\share\a"));
        assert_eq!(long(Path::new(r"\\?\C:\a")), Path::new(r"\\?\C:\a"));
    }
}
