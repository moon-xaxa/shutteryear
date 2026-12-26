//! Where the plan sends artificial files. Nothing is moved here.

mod common;

use common::{Case, goals, jpg, jpg_of, time};
use serde_json::json;
use shutteryear_core::automatic::{FileInfo, Level};
use shutteryear_core::disk::Real;
use shutteryear_core::job::{Fail, Problem};
use shutteryear_core::paths::{below, check_folders, key, same};
use shutteryear_core::plan::{Cache, Goal, Group, Language, Layout, Mode, Override, Settings, make_plan};
use shutteryear_core::scan::{Scan, ScannedFile};
use shutteryear_core::summary::{Bucket, listing, summary};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

const MARCH: &str = "2021:03:05 10:00:00";

fn check(c: &mut Case, wanted: &[(&str, &str)]) {
    let plan = c.plan();
    assert_eq!(goals(&plan), wanted.iter().copied().collect::<BTreeMap<_, _>>());
}

fn goal_of(c: &mut Case, from: &str) -> String {
    goals(&c.plan())[from].to_string()
}

#[test]
fn layouts_and_languages() {
    let mut c = Case::new();
    c.put("a.jpg", &jpg(MARCH, b""));
    c.put("x/b.jpg", &jpg("", b""));
    for (layout, language, a, b) in [
        (Layout::YearMonthName, Language::En, "2021/03 March/a.jpg", "Undated/x/b.jpg"),
        (Layout::YearMonthName, Language::De, "2021/03 März/a.jpg", "Ohne Datum/x/b.jpg"),
        (Layout::YearMonth, Language::En, "2021/03/a.jpg", "Undated/x/b.jpg"),
        (Layout::YearYearMonth, Language::En, "2021/2021-03/a.jpg", "Undated/x/b.jpg"),
        (Layout::Year, Language::En, "2021/a.jpg", "Undated/x/b.jpg"),
    ] {
        (c.s.layout, c.s.language) = (layout, language);
        check(&mut c, &[("a.jpg", a), ("x/b.jpg", b)]);
    }
    assert!(!c.s.target.exists(), "a preview must not create anything");
}

#[test]
fn modes_and_overrides() {
    let mut c = Case::new();
    c.s.layout = Layout::Year;
    const SENT: &str = "d/IMG-20200102-WA0001.jpg";
    c.put("d/a.jpg", &jpg(MARCH, b""));
    c.put(SENT, &jpg("", b""));
    check(&mut c, &[("d/a.jpg", "2021/a.jpg"), (SENT, "2020/IMG-20200102-WA0001.jpg")]);
    c.s.mode = Mode::Certain;
    assert_eq!(goal_of(&mut c, SENT), "Undated/d/IMG-20200102-WA0001.jpg");
    c.s.mode = Mode::Custom;
    c.s.order = vec![Group::Modified, Group::Capture];
    check(&mut c, &[("d/a.jpg", "2020/a.jpg"), (SENT, "2020/IMG-20200102-WA0001.jpg")]);
    c.s.order = vec![Group::Capture];
    assert_eq!(goal_of(&mut c, SENT), "Undated/d/IMG-20200102-WA0001.jpg");
    c.s.mode = Mode::Auto;
    for (chosen, goal) in [(Override::Use(Group::Modified), "2020/a.jpg"), (Override::Undated, "Undated/d/a.jpg")] {
        c.s.overrides = HashMap::from([("d".into(), chosen)]);
        assert_eq!(goal_of(&mut c, "d/a.jpg"), goal);
    }
    c.s.overrides = HashMap::from([("d".into(), Override::Leave)]);
    check(&mut c, &[]);
}

#[test]
fn settings_from_the_interface() {
    let s: Settings = serde_json::from_value(json!({
        "source": "a", "target": "b", "mode": "custom", "order": ["capture", "video_header"], "layout": "year/month name", "language": "de",
        "overrides": {"x": "leave", "y": "undated", "z": "messenger"}, "shifts": {"x": {"Cam": -60}}, "keep": ["x"], "copy": true
    }))
    .unwrap();
    assert_eq!((s.mode, s.order, s.language), (Mode::Custom, vec![Group::Capture, Group::VideoHeader], Language::De));
    assert_eq!(
        [s.overrides["x"], s.overrides["y"], s.overrides["z"]],
        [Override::Leave, Override::Undated, Override::Use(Group::Messenger)]
    );
    assert!(s.copy && s.duplicates);
    for bad in [
        json!({"layout": "../x"}),
        json!({"shifts": {"": 5}}),
        json!({"shifts": {"": {"Cam": "x"}}}),
        json!({"overrides": {"x": "y"}}),
    ] {
        assert!(serde_json::from_value::<Settings>(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn files_that_belong_together() {
    let mut c = Case::new();
    c.s.layout = Layout::Year;
    c.put("IMG_1.JPG", &jpg(MARCH, b""));
    for n in ["IMG_1.MOV", "IMG_1.AAE", "IMG_O1.AAE", "IMG_1.JPG.xmp", "IMG_9.AAE"] {
        c.put(n, format!("x{n}").as_bytes());
    }
    c.put_in(&c.s.target, "2021/IMG_1.JPG", &jpg("2020:01:01 10:00:00", b""));
    c.put("Img_2.jpg", &jpg(MARCH, b"2"));
    c.put("Img_2.dng", &[b"II*\0", &jpg("2019:03:05 10:00:00", b"")[16..]].concat());
    check(
        &mut c,
        &[
            ("IMG_1.JPG", "2021/IMG_1 (2).JPG"),
            ("IMG_1.MOV", "2021/IMG_1 (2).MOV"),
            ("IMG_1.AAE", "2021/IMG_1 (2).AAE"),
            ("IMG_O1.AAE", "2021/IMG_O1 (2).AAE"),
            ("IMG_1.JPG.xmp", "2021/IMG_1 (2).JPG.xmp"),
            ("Img_2.jpg", "2021/Img_2.jpg"),
            ("Img_2.dng", "2019/Img_2.dng"),
        ],
    );
    assert_eq!(c.plan().sidecars, 1);
}

#[test]
fn names_differ_only_in_case_or_umlaut_form() {
    let mut c = Case::new();
    c.s.layout = Layout::Year;
    c.put("a/Bär.jpg", &jpg(MARCH, b"1"));
    c.put("b/BA\u{308}R.JPG", &jpg(MARCH, b"2"));
    let plan = c.plan();
    // Some drives of a Mac change the form of the umlaut themselves.
    assert_eq!(goals(&plan).into_values().map(key).collect::<Vec<_>>(), ["2021/bär.jpg", "2021/bär (2).jpg"]);
}

#[test]
fn duplicates() {
    let mut c = Case::new();
    let one = jpg(MARCH, b"");
    for n in ["a/x (1).jpg", "b/long name/x.jpg", "c/IMG_5.jpg"] {
        c.put(n, &one);
    }
    c.put("c/IMG_5.mov", b"video");
    c.put("d/empty1.jpg", b"");
    c.put("d/empty2.jpg", b"");
    let plan = c.plan();
    let twins: BTreeMap<_, _> = plan.moves.iter().filter_map(|m| Some((m.from.as_str(), m.twin.as_deref()?))).collect();
    assert_eq!(twins, BTreeMap::from([("a/x (1).jpg", "c/IMG_5.jpg"), ("b/long name/x.jpg", "c/IMG_5.jpg")]));
    assert_eq!(goals(&plan)["a/x (1).jpg"], "Duplicates/a/x (1).jpg");
    c.s.duplicates = false;
    assert!(c.plan().moves.iter().all(|m| m.goal != Goal::Duplicate));
}

#[test]
fn same_size_is_not_enough() {
    let mut c = Case::new();
    let mut long = jpg(MARCH, &[7; 300_000]);
    c.put("a.jpg", &long);
    long[150_000] = 8; // neither at the start nor at the end
    c.put("b.jpg", &long);
    c.put("c.jpg", &long);
    let plan = c.plan();
    let twins: Vec<_> = plan.moves.iter().map(|m| (m.from.as_str(), m.twin.as_deref())).collect();
    assert_eq!(twins, [("a.jpg", None), ("b.jpg", None), ("c.jpg", Some("b.jpg"))]);
}

#[test]
fn a_second_preview_uses_known_checksums() {
    let mut c = Case::new();
    c.put("a.jpg", &jpg(MARCH, b""));
    c.put("b.jpg", &jpg(MARCH, b""));
    c.plan();
    let (mut cache, home) = (Cache::default(), common::home());
    let twins = |cache: &mut Cache| {
        let plan = make_plan(&c.scanned, &c.s, cache, &c.context(&Real, &home)).unwrap();
        plan.moves.iter().filter(|m| m.twin.is_some()).count()
    };
    assert_eq!(twins(&mut cache), 1);
    fs::remove_file(c.s.source.join("b.jpg")).unwrap();
    assert_eq!((twins(&mut cache), twins(&mut Cache::default())), (1, 0));
}

#[test]
fn the_recycle_bin_is_not_a_second_copy() {
    let mut c = Case::new();
    c.s.layout = Layout::Year;
    let one = jpg(MARCH, b"");
    let _original = c.put("a.jpg", &one);
    for n in [".Trash-1000/files/a.jpg", ".Trashes/501/a.jpg", ".hidden.jpg"] {
        c.put_in(&c.s.target, n, &one);
    }
    #[cfg(windows)]
    {
        c.put_in(&c.s.target, "$RECYCLE.BIN/x/a.jpg", &one);
        hide(&c.s.target.join("$RECYCLE.BIN"));
    }
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(_original, c.s.target.join("link.jpg")); // USB sticks know no links
    check(&mut c, &[("a.jpg", "2021/a.jpg")]);
    c.put_in(&c.s.target, "2020/a.jpg", &one);
    check(&mut c, &[("a.jpg", "Duplicates/a.jpg")]);
}

#[cfg(windows)]
fn hide(path: &Path) {
    assert!(std::process::Command::new("attrib").args(["+h", "+s"]).arg(path).status().unwrap().success());
}

#[test]
fn strange_change_dates() {
    let mut c = Case::new();
    c.s.layout = Layout::Year;
    c.put("a.jpg", &jpg(MARCH, b""));
    for (n, seconds) in [("b.jpg", -1_000_000_000), ("c.jpg", 9_000_000_000)] {
        let _ = common::try_set_modified(&c.put(n, &jpg("", n.as_bytes())), seconds * 1_000_000_000); // USB sticks start in 1980
    }
    check(&mut c, &[("a.jpg", "2021/a.jpg"), ("b.jpg", "Undated/b.jpg"), ("c.jpg", "Undated/c.jpg")]);
    (c.s.mode, c.s.order) = (Mode::Custom, vec![Group::Capture, Group::Modified]);
    assert_eq!(goal_of(&mut c, "a.jpg"), "2021/a.jpg");
    summary(&c.plan(), &c.scanned);
}

/// Two folders on Linux become one on an USB stick. The files must get different names.
#[test]
fn folders_that_differ_only_in_case() {
    let c = Case::new();
    let file = |(path, size): (&str, u64)| {
        let info = FileInfo { path: path.into(), modified: "2023-05-12T20:00:00Z".parse().unwrap(), model: None, dates: vec![] };
        ScannedFile { info, size, mtime: 0, created: None }
    };
    let files = [("Trip/a.jpg", 5), ("trip/A.jpg", 6), ("x/B.jpg", 8), ("x/b.jpg", 7)].map(file);
    let scan = Scan { files: files.into(), ..Scan::default() };
    let plan = make_plan(&scan, &c.s, &mut Cache::default(), &c.context(&Real, &common::home())).unwrap();
    let wanted = [
        ("Trip/a.jpg", "Undated/Trip/a.jpg"),
        ("trip/A.jpg", "Undated/trip/A (2).jpg"),
        ("x/B.jpg", "Undated/x/B.jpg"),
        ("x/b.jpg", "Undated/x/b (2).jpg"),
    ];
    assert_eq!(goals(&plan), wanted.into());
}

#[test]
fn same_folder_with_another_name() {
    let c = Case::new();
    let source = &c.s.source;
    fs::create_dir(source.join("Sub")).unwrap();
    for name in ["IN", "In"] {
        let other = c.top().join(name);
        assert_eq!(same(source, &other), other.is_dir());
        if other.is_dir() {
            // Windows and most Macs
            assert_eq!(below(&other.join("SUB").join("new"), source).unwrap().to_lowercase(), "sub/new");
            assert_eq!(check_folders(source, &other), Err(Problem::SameFolder));
        }
    }
    assert_eq!(below(source, source).as_deref(), Some(""));
    assert_eq!(below(c.top(), source), None);
    assert_eq!(below(&c.top().join("inx"), source), None);
}

#[test]
fn camera_clock() {
    const DAY: i64 = 1440;
    let mut c = Case::new();
    c.put("d/a.jpg", &jpg("2011:01:01 10:00:00", b""));
    c.put("d/b.jpg", &jpg_of("Bob", "2011:01:09 10:00:00", b""));
    c.put("d/IMG-20120105-WA0001.jpg", &jpg("", b""));
    c.put("e/a2.jpg", &jpg("2011:01:01 10:00:00", b"2"));
    c.s.shifts = HashMap::from([("d".into(), HashMap::from([("Cam".into(), 351 * DAY)]))]);
    let before = c.tree();
    let (plan, result) = c.sort(&Real);
    let found: Vec<_> = plan.moves.iter().map(|m| (m.from.as_str(), m.date, m.was, m.month.as_deref().unwrap())).collect();
    let old = Some(time("2011-01-01T10:00:00"));
    assert_eq!(
        found,
        [
            ("d/IMG-20120105-WA0001.jpg", Some(time("2012-01-05T00:00:00")), None, "2012-01"),
            ("d/a.jpg", Some(time("2011-12-18T10:00:00")), old, "2011-12"),
            ("d/b.jpg", Some(time("2011-01-09T10:00:00")), None, "2011-01"),
            ("e/a2.jpg", old, None, "2011-01"),
        ]
    );
    let shown = serde_json::to_value(summary(&plan, &c.scanned)).unwrap();
    let camera =
        |model: &str, date: &str, shift: i64| json!({"model": model, "count": 1, "first": date, "last": date, "shift": shift});
    let wanted = json!([camera("Bob", "2011-01-09 10:00", 0), camera("Cam", "2011-01-01 10:00", 351 * DAY)]);
    assert_eq!(shown["folders"][0]["cameras"], wanted);
    assert_eq!(common::content([&before]), common::content([&c.target_tree()]), "the files themselves must not change");
    let report = fs::read_to_string(result.report.join(result.run).join("report.csv")).unwrap();
    assert!(report.starts_with("\u{FEFF}from;to;"));
    assert!(report.contains(";2011-12-18 10:00;exif_original;certain;2011-01-01 10:00;;done\r\n"), "{report}");
}

#[test]
fn camera_clock_special_cases() {
    let mut c = Case::new();
    c.s.layout = Layout::YearMonth;
    c.put("reset.jpg", &jpg("2000:01:01 00:00:00", b"")); // never a real date, but correct after the clock is set right
    c.put("future.jpg", &jpg_of("Bob", "2093:01:01 10:00:00", b""));
    c.put("IMG_1.jpg", &jpg("2011:01:01 10:00:00", b"1"));
    // The smallest film: only a header with the date in seconds since 1904.
    let date = (time("2011-01-01T09:00:00").0 + 2_082_844_800) as u32;
    let mvhd = [&[0, 0, 0, 108][..], b"mvhd", &[0; 4], &date.to_be_bytes(), &date.to_be_bytes(), &[0; 88]].concat();
    c.put("IMG_1.mov", &[&[0, 0, 0, 16][..], b"ftypqt  \0\0\0\0", &[0, 0, 0, 116], b"moov", &mvhd].concat());
    let mut with = |cam: i64, bob: i64| {
        c.s.shifts = HashMap::from([(String::new(), HashMap::from([("Cam".into(), cam), ("Bob".into(), bob)]))]);
        let plan = c.plan();
        goals(&plan).into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<BTreeMap<_, _>>()
    };
    let unchanged = with(0, 0);
    assert_eq!((unchanged["reset.jpg"].as_str(), unchanged["IMG_1.mov"].as_str()), ("Undated/reset.jpg", "2011/01/IMG_1.mov"));
    let g = with(1440 * 4000, -1440 * 365 * 70);
    assert_eq!((g["reset.jpg"].as_str(), g["future.jpg"].as_str()), ("2010/12/reset.jpg", "2023/01/future.jpg"));
    assert_eq!(
        (g["IMG_1.jpg"].as_str(), g["IMG_1.mov"].as_str()),
        ("2021/12/IMG_1.jpg", "2021/12/IMG_1.mov"),
        "photo and video stay together"
    );
    assert_eq!(with(1440 * 36000, 0)["reset.jpg"], "Undated/reset.jpg", "a date in the future is not used");
    assert_eq!(with(1_000_000_000_000_000, 0), unchanged);
    assert_eq!(with(i64::MAX, i64::MIN), unchanged);
}

#[test]
fn a_folder_stays_together() {
    let mut c = Case::new();
    (c.s.layout, c.s.keep) = (Layout::YearMonth, vec!["pics/Birthday".into()]);
    c.put("pics/Birthday/a.jpg", &jpg("2021:04:30 23:00:00", b"1"));
    c.put("pics/Birthday/b.jpg", &jpg("2021:05:01 01:00:00", b"2"));
    c.put("pics/Birthday/more/c.jpg", &jpg("2021:05:01 02:00:00", b"3"));
    c.put("pics/Birthday/no date.jpg", &jpg("", b""));
    c.put("pics/Birthday/alone.aae", b"x");
    c.put("pics/x.jpg", &jpg("2021:04:30 23:00:00", b"1")); // the same photo outside
    check(
        &mut c,
        &[
            ("pics/Birthday/a.jpg", "2021/05/Birthday/a.jpg"),
            ("pics/Birthday/b.jpg", "2021/05/Birthday/b.jpg"),
            ("pics/Birthday/more/c.jpg", "2021/05/Birthday/more/c.jpg"),
            ("pics/Birthday/no date.jpg", "2021/05/Birthday/no date.jpg"),
            ("pics/Birthday/alone.aae", "2021/05/Birthday/alone.aae"),
            ("pics/x.jpg", "Duplicates/pics/x.jpg"),
        ],
    );
    let plan = c.plan();
    let of = |name: &str| plan.moves.iter().find(|m| m.from == name).unwrap();
    for (name, source, level) in [("a.jpg", "exif_original", Level::Certain), ("no date.jpg", "folder", Level::Estimated)] {
        let m = of(&format!("pics/Birthday/{name}"));
        assert_eq!((m.month.as_deref(), m.source, m.level), (Some("2021-05"), Some(source), Some(level)));
    }
    assert_eq!(of("pics/x.jpg").twin.as_deref(), Some("pics/Birthday/a.jpg"));
    let s = serde_json::to_value(summary(&plan, &c.scanned)).unwrap();
    assert_eq!(s["months"], json!({"2021-05": {"certain": 3, "estimated": 1}}));
    assert_eq!(s["counts"], json!({"dated": 4, "undated": 0, "duplicate": 1}));
    let folders: Vec<_> =
        s["folders"].as_array().unwrap().iter().map(|f| (f["name"].as_str().unwrap(), f["keep"].as_str())).collect();
    assert_eq!(
        folders,
        [("pics", None), ("pics/Birthday", Some("pics/Birthday")), ("pics/Birthday/more", Some("pics/Birthday"))]
    );
    assert_eq!((&s["folders"][1]["home"]["to"], &s["folders"][1]["home"]["months"]), (&json!("2021/05/Birthday"), &json!(2)));
    assert_eq!(listing(&plan, Bucket::Month("2021-05"), 300).total, 5);
    assert_eq!((listing(&plan, Bucket::Duplicate, 300).total, listing(&plan, Bucket::Undated, 300).total), (1, 0));
    let before = c.tree();
    let r = c.run(&plan, &Real);
    assert_eq!((r.done, r.wrong.len(), c.tree().len()), (6, 0, 0));
    assert_eq!((c.undo(&r.run, &Real).undone, c.tree()), (6, before));
}

#[test]
fn folders_that_stay_together_do_not_mix() {
    let mut c = Case::new();
    c.s.layout = Layout::YearMonth;
    for (i, f) in ["a/Party", "b/party", "c/Party/x", "d/Party"].iter().enumerate() {
        c.put(&format!("{f}/1.jpg"), &if i < 3 { jpg("2021:05:01 02:00:00", &[i as u8]) } else { jpg("", b"") });
    }
    c.put_in(&c.s.target, "2021/05/Party (2)/old.jpg", b"earlier");
    c.s.keep = ["a/Party", "b/party", "c", "c/Party/x", "d/Party", ""].map(String::from).to_vec();
    let (third, fourth) = (("c/Party/x/1.jpg", "2021/05/c/Party/x/1.jpg"), ("d/Party/1.jpg", "Undated/d/Party/1.jpg"));
    check(&mut c, &[("a/Party/1.jpg", "2021/05/Party/1.jpg"), ("b/party/1.jpg", "2021/05/party (3)/1.jpg"), third, fourth]);
    c.s.overrides = HashMap::from([("a/Party".into(), Override::Leave), ("b/party".into(), Override::Undated)]);
    check(&mut c, &[("b/party/1.jpg", "Undated/b/party/1.jpg"), third, fourth]);
}

#[test]
fn a_folder_stays_together_when_copied_twice_or_in_place() {
    let mut c = Case::new();
    for n in ["1", "2"] {
        c.put(&format!("Party/{n}.jpg"), &jpg("2021:05:01 02:00:00", n.as_bytes()));
    }
    (c.s.layout, c.s.keep, c.s.copy) = (Layout::YearMonth, vec!["Party".into()], true);
    assert_eq!(c.sort(&Real).1.done, 2);
    assert_eq!(c.sort(&Real).1.done, 0, "a second run has nothing to do");
    c.put("Party/3.jpg", &jpg("2021:05:01 02:00:00", b"3"));
    c.put("Party/alone.aae", b"x");
    assert_eq!(c.sort(&Real).1.done, 2);
    assert_eq!(c.sort(&Real).1.done, 0, "also not for a sidecar without a photo");
    let names: Vec<_> = c.target_tree().into_keys().collect();
    assert_eq!(names, ["1.jpg", "2.jpg", "3.jpg", "alone.aae"].map(|n| format!("2021/05/Party/{n}")));
    (c.s.source, c.s.keep, c.s.copy) = (c.s.target.join("2021"), vec!["05/Party".into()], false);
    let plan = c.plan();
    assert_eq!((plan.moves.len(), plan.in_place), (0, 4));
}

#[test]
fn what_is_skipped() {
    let mut c = Case::new();
    c.put("a.jpg", &jpg("", b""));
    for n in [".hidden/a.jpg", ".b.jpg", "My.photoslibrary/a.jpg", "text.txt", "out/2020/a.jpg"] {
        c.put(n, &jpg("", b""));
    }
    #[cfg(windows)]
    hide(&c.put("h.jpg", &jpg("", b"")));
    c.s.target = c.s.source.join("out");
    check(&mut c, &[("a.jpg", "Duplicates/a.jpg")]); // of the one in "out", which is not sorted again
    assert_eq!((c.scanned.others, c.scanned.packages), (1, 1));
}

#[test]
fn source_inside_target() {
    let mut c = Case::new();
    c.put("a.jpg", &jpg(MARCH, b""));
    c.put("2021/b.jpg", &jpg(MARCH, b"b"));
    (c.s.target, c.s.source) = (c.s.source.clone(), c.s.source.join("2021"));
    c.s.layout = Layout::YearMonth;
    check(&mut c, &[("b.jpg", "2021/03/b.jpg")]);
    c.s.layout = Layout::Year;
    check(&mut c, &[]); // already there
}

/// Undo may still need an unfinished copy after a crash, so its name is not used again.
#[test]
fn an_unfinished_copy_keeps_its_name() {
    let mut c = Case::new();
    c.s.layout = Layout::Year;
    c.put("a.jpg", &jpg(MARCH, b""));
    c.put_in(&c.s.target, "2021/a.jpg.shutteryear-part", b"half");
    check(&mut c, &[("a.jpg", "2021/a (2).jpg")]);
}

#[test]
fn bad_folders() {
    let c = Case::new();
    let (source, target) = (c.s.source.clone(), c.s.target.clone());
    let file = c.put("a.jpg", b"");
    let none = PathBuf::new();
    for (a, b, problem) in [
        (&source, &source, Problem::SameFolder),
        (&source, &source.join("..").join("in"), Problem::SameFolder),
        (&none, &target, Problem::SourceMissing),
        (&file, &target, Problem::SourceMissing),
        (&source, &PathBuf::from("x"), Problem::TargetMissing),
        (&source, &none, Problem::TargetMissing),
        (&source, &file, Problem::TargetMissing),
    ] {
        assert_eq!(check_folders(a, b), Err(problem), "{a:?} {b:?}");
    }
    let system = if cfg!(windows) { std::env::var_os("SystemRoot").unwrap().into() } else { PathBuf::from("/usr") };
    for (a, b) in [(system.parent().unwrap(), target.as_path()), (&system, &target), (&source, &system.join("x"))] {
        assert_eq!(check_folders(a, b), Err(Problem::SystemFolder), "{a:?} {b:?}");
    }
    let mut c = c;
    c.s.source = Path::new("").into();
    assert!(matches!(c.try_plan(&Real), Err(Fail::Problem(Problem::SourceMissing))));
}
