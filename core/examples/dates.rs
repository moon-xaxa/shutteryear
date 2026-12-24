//! Prints all dates of the given files or folders: cargo run --example dates -- PATH...

use shutteryear_core::reader;
use std::path::{Path, PathBuf};

fn show(path: &Path) {
    if path.is_dir() {
        let mut inside: Vec<PathBuf> = std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect();
        inside.sort();
        inside.iter().for_each(|p| show(p));
        return;
    }
    match reader::read(path) {
        Ok(found) => {
            let dates: Vec<String> = found.dates.iter().map(|(s, d)| format!("{}={d}", s.name())).collect();
            println!(
                "{}\t{}\t{}",
                path.display(),
                found.model.unwrap_or_default().replace(char::is_control, "?"),
                dates.join(" ")
            );
        }
        Err(e) => println!("{}\terror\t{e}", path.display()),
    }
}

fn main() {
    std::env::args_os().skip(1).for_each(|p| show(Path::new(&p)));
}
