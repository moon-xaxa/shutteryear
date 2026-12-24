//! Creates the artificial files from testdata. Needs Python with Pillow.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Folder with the files, and what expected.json says about them. Every test program needs its own name.
pub fn testdata(name: &str) -> (PathBuf, serde_json::Value) {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if target.exists() {
        std::fs::remove_dir_all(&target).unwrap(); // from the last run
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/make_testdata.py");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let made = Command::new(python).args(["-B", "-X", "utf8"]).arg(script).arg(&target).output().expect("Python is missing");
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let expected = std::fs::read_to_string(target.join("expected.json")).unwrap();
    (target, serde_json::from_str(&expected).unwrap())
}
