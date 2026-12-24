//! Checks the reader against every file from testdata. Needs Python with Pillow to create the files.

mod common;

use shutteryear_core::reader::{self, Found};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static DATA: LazyLock<(PathBuf, serde_json::Value)> = LazyLock::new(|| common::testdata("reader"));

fn dates(found: &Found) -> Vec<(String, String)> {
    found.dates.iter().map(|(s, d)| (s.name().to_string(), d.to_string())).collect()
}

#[test]
fn all_files() {
    let (folder, expected) = &*DATA;
    let files = expected["files"].as_object().unwrap();
    assert!(files.len() > 500);
    let mut wrong = Vec::new();
    for (path, f) in files {
        let found = reader::read(&folder.join(path)).unwrap();
        let text = |v: &serde_json::Value| v.as_str().unwrap().to_string();
        let wanted: Vec<_> = f["dates"].as_array().unwrap().iter().map(|d| (text(&d[0]), text(&d[1]))).collect();
        if found.model.as_deref() != f["model"].as_str() || dates(&found) != wanted {
            wrong.push(format!("{path}: {found:?}, wanted {f}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn damaged_files_never_crash() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("damaged");
    std::fs::create_dir_all(&folder).unwrap();
    for entry in std::fs::read_dir(DATA.0.join("reader")).unwrap() {
        let path = entry.unwrap().path();
        let bad = folder.join("bad").with_extension(path.extension().unwrap());
        let content = std::fs::read(&path).unwrap();
        for i in (0..content.len().min(400)).step_by(3) {
            for patch in [None, Some([0xFF; 3]), Some([0; 3])] {
                let mut b = content[..i].to_vec();
                if let Some(patch) = patch {
                    b.extend(patch);
                    b.extend(content.get(i + 3..).unwrap_or_default());
                }
                std::fs::write(&bad, b).unwrap();
                reader::read(&bad).unwrap();
            }
        }
    }
}

#[test]
fn preview_inside_preview_ends() {
    // Every level is a Panasonic block whose preview holds the next one. Without a limit this fills the stack.
    let mut b = Vec::new();
    for _ in 0..1000 {
        let mut jpeg = b"\xff\xd8\xff\xe1".to_vec();
        jpeg.extend((b.len() as u16 + 8).to_be_bytes());
        jpeg.extend(b"Exif\0\0");
        jpeg.extend(&b);
        b = b"IIU\0\x08\0\0\0\x01\0\x2e\0\x07\0".to_vec();
        b.extend((jpeg.len() as u32).to_le_bytes());
        b.extend(22u32.to_le_bytes());
        b.extend(jpeg);
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("IMG_20220619_144208.rw2");
    std::fs::write(&path, b).unwrap();
    let found = reader::read(&path).unwrap();
    assert_eq!(dates(&found), [("name".to_string(), "2022-06-19T14:42:08".to_string())]);
}

#[test]
fn a_missing_file_is_an_error() {
    assert!(reader::read(&DATA.0.join("not there.jpg")).is_err());
}
