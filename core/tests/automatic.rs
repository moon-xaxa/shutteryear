//! Checks the automatic mode against the traps from testdata, with the dates the reader finds in the files.

mod common;

use jiff::tz::TimeZone;
use shutteryear_core::automatic::{Choice, FileInfo, Level, Warnings, decide};
use shutteryear_core::date::{Date, Time};
use shutteryear_core::reader::{self, Source};
use std::collections::BTreeMap;
use std::sync::LazyLock;

struct Decided {
    expected: serde_json::Value,
    files: Vec<FileInfo>,
    choices: BTreeMap<String, Option<Choice>>,
    warnings: BTreeMap<String, Warnings>,
}

fn now() -> Time {
    date("2026-12-23T00:00:00").time(&TimeZone::UTC)
}

fn home() -> TimeZone {
    TimeZone::get("Europe/Berlin").unwrap()
}

fn date(text: &str) -> Date {
    text.parse().unwrap()
}

static DECIDED: LazyLock<Decided> = LazyLock::new(|| {
    let (folder, expected) = common::testdata("automatic");
    let info = |(path, f): (&String, &serde_json::Value)| {
        let found = reader::read(&folder.join(path)).unwrap();
        let modified = date(f["modified"].as_str().unwrap());
        FileInfo { path: path.clone(), modified, model: found.model, dates: found.dates }
    };
    let files: Vec<_> = expected["files"].as_object().unwrap().iter().map(info).collect();
    let (choices, warnings) = decide(&files, now(), &home());
    let choices = files.iter().map(|f| f.path.clone()).zip(choices).collect();
    Decided { expected, files, choices, warnings }
});

#[test]
fn answers() {
    let answers = DECIDED.expected["answers"].as_object().unwrap();
    assert!(answers.len() > 50);
    for (path, wanted) in answers {
        let choice = DECIDED.choices[path];
        let month = choice.map(|c| c.time.date().unwrap().to_string()[..7].to_string());
        let found = (choice.map(|c| c.origin.name()), month.as_deref());
        assert_eq!(found, (wanted[0].as_str(), wanted[1].as_str()), "{path}");
    }
}

#[test]
fn warnings() {
    let wanted: BTreeMap<_, _> =
        DECIDED.expected["warnings"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), vec![v.as_str().unwrap()])).collect();
    let names = |w: &Warnings| {
        let all = [
            (w.converted_videos > 0, "converted_videos"),
            (w.camera_clock > 0, "camera_clock"),
            (w.folder_year.is_some(), "folder_year"),
        ];
        all.into_iter().filter(|x| x.0).map(|x| x.1).collect::<Vec<_>>()
    };
    let found: BTreeMap<_, _> = DECIDED.warnings.iter().map(|(k, w)| (k.clone(), names(w))).collect();
    assert_eq!(found, wanted);
}

#[test]
fn capture_date_always_wins() {
    use Source::*;
    for f in &DECIDED.files {
        let capture = |s: &Source| matches!(s, ExifOriginal | ExifDigitized | VideoApple | AviHeader | Avchd);
        if let Some((_, first)) = f.dates.iter().find(|(s, _)| capture(s)) {
            let choice = DECIDED.choices[&f.path].unwrap();
            assert_eq!((choice.time, choice.level), (first.time(&home()), Level::Certain), "{}", f.path);
        }
    }
}

#[test]
fn levels() {
    let level = |name: &str| DECIDED.choices[&format!("reader/{name}")].map(|c| c.level);
    assert_eq!(level("IMG-20220819-WA0000.jpg"), Some(Level::Estimated));
    assert_eq!(level("20220619_144208.jpg"), Some(Level::Certain));
    assert_eq!(level("only plain datetime.jpg"), None);
    assert_eq!(level("IMG_0684.JPG"), None);
}

#[test]
fn impossible_dates() {
    let choose = |modified: &str, dates: &[(Source, &str)]| {
        let dates = dates.iter().map(|(s, d)| (*s, date(d))).collect();
        let file = FileInfo { path: "a/x.jpg".into(), modified: date(modified), model: None, dates };
        decide(&[file], now(), &home()).0[0]
    };
    let copied = "2023-05-12T20:00:00Z";
    assert_eq!(choose(copied, &[(Source::ExifOriginal, "2093-01-01T10:00:00")]), None);
    for d in
        ["1601-01-01T00:00:00Z", "1969-12-31T10:00:00Z", "5000-01-01T00:00:00Z", "9999-12-31T23:59:59Z", "0001-01-01T00:00:00Z"]
    {
        assert_eq!(choose(d, &[(Source::VideoHeader, d)]), None, "{d}");
    }
    let reset = [(Source::ExifOriginal, "2000-01-01T00:00:00"), (Source::Name, "2021-05-03T00:00:00")];
    assert_eq!(choose(copied, &reset).unwrap().origin.name(), "name");
}
