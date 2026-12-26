//! Moving, copying and undoing artificial files, also with drives that fail at the worst moment.
//!
//! With SHUTTERYEAR_SOURCE_DRIVE and SHUTTERYEAR_TARGET_DRIVE the same tests run between two real drives.

mod common;

use common::{Case, Fake, Tree, content, goals, jpg, modified, set_modified};
use serde_json::{Value, json};
use shutteryear_core::disk::{Disk, PART, Real, Why};
use shutteryear_core::job::{Fail, Problem};
use shutteryear_core::paths::{join, key, long};
use shutteryear_core::plan::{Goal, Layout, REPORTS, Settings, make_plan};
use shutteryear_core::run::{Failed, Outcome, Stopped, run};
use shutteryear_core::scan::scan;
use shutteryear_core::summary::{Bucket, listing, summary};
use shutteryear_core::undo::{Undone, history};
use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn fill(c: &Case) -> Tree {
    for i in 1..13u8 {
        c.put(&format!("a/IMG_{i:04}.jpg"), &jpg(&format!("2021:{i:02}:05 10:00:00"), &[i]));
    }
    c.put("a/IMG_0001.mov", b"live");
    c.put(&format!("b/{}x.jpg", "deep folder with a long name/".repeat(9)), &jpg("", b""));
    c.put("b/copy.jpg", &jpg("2021:01:05 10:00:00", &[1]));
    c.put("b/note.txt", b"note");
    c.tree()
}

fn failures(list: &[Failed]) -> Vec<(&str, Why)> {
    list.iter().map(|f| (f.path.as_str(), f.why)).collect()
}

/// Everything done, nothing wrong.
fn assert_done(r: &Outcome, done: usize) {
    assert_eq!((r.done, failures(&r.failed), &r.wrong, r.open, r.stopped), (done, vec![], &vec![], 0, None));
}

fn assert_undone(u: &Undone, undone: usize) {
    assert_eq!((u.undone, failures(&u.failed), u.stopped), (undone, vec![], None));
}

/// The real drive and one that pretends to be another one.
fn both(c: &Case) -> [Fake<'static>; 2] {
    [Fake::default(), c.other_drive()]
}

fn full() -> io::Error {
    ErrorKind::StorageFull.into()
}

fn locked() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

#[test]
fn move_and_undo() {
    let mut c = Case::new();
    let before = fill(&c);
    let (plan, r) = c.sort(&Real);
    assert_done(&r, 15);
    let after = c.target_tree();
    assert_eq!(content([&before]), content([&after, &c.tree()]));
    let mut wanted: Vec<_> = plan.moves.iter().map(|m| &m.to).collect();
    wanted.sort();
    assert_eq!(after.keys().collect::<Vec<_>>(), wanted);
    assert_eq!(c.tree().into_keys().collect::<Vec<_>>(), ["b/note.txt"]);
    let h = history(&c.s.target);
    assert_eq!((h.len(), h[0].count, h[0].undo, h[0].finished.as_deref()), (1, 15, true, Some("finished")));
    assert_undone(&c.undo(&h[0].run, &Real), 15);
    assert_eq!(c.tree(), before);
    let left: Vec<_> = fs::read_dir(&c.s.target).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, [REPORTS]);
    assert!(!history(&c.s.target)[0].undo);
    assert_undone(&c.undo(&h[0].run, &Real), 0);
}

#[test]
fn a_copy_leaves_the_originals() {
    let mut c = Case::new();
    c.s.copy = true;
    let before = fill(&c);
    let (_, r) = c.sort(&Real);
    assert_done(&r, 14); // the duplicate is not copied
    assert_eq!(c.tree(), before);
    for (path, (copy, _)) in &c.target_tree() {
        assert!(before.values().any(|b| b.0 == *copy), "{path}");
    }
    assert!(matches!(c.try_undo(&r.run, &Real), Err(Fail::Problem(Problem::UndoCopy))));
    let report = fs::read_to_string(r.report.join(&r.run).join("report.csv")).unwrap();
    assert_eq!((report.matches(";done\r\n").count(), report.matches(";duplicate, not copied\r\n").count()), (14, 1));
    assert_done(&c.sort(&Real).1, 0); // a second run has nothing to do
}

#[test]
fn another_drive() {
    let mut c = Case::new();
    let before = fill(&c);
    let protected = join(&c.s.source, "a/IMG_0003.jpg");
    let mut p = fs::metadata(&protected).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(&protected, p).unwrap();
    let copies = AtomicUsize::new(0);
    let count = || {
        copies.fetch_add(1, Ordering::Relaxed);
        Ok(())
    };
    let disk = Fake { copy_details: Some(&count), ..c.other_drive() };
    let (_, r) = c.sort(&disk);
    assert_done(&r, 15);
    assert_eq!(copies.load(Ordering::Relaxed), 15);
    assert_eq!(c.tree().into_keys().collect::<Vec<_>>(), ["b/note.txt"]);
    assert_eq!(content([&before]), content([&c.target_tree(), &c.tree()]));
    assert_undone(&c.undo(&r.run, &disk), 15);
    assert_eq!(c.tree(), before);
}

/// Change date, creation date and write protection survive the other drive, even if that drive rounds them.
#[test]
fn another_drive_keeps_the_details() {
    let mut c = Case::new();
    let exact = 1_600_000_001_234_567_800;
    let path = c.put("a.jpg", &jpg("2021:03:05 10:00:00", b""));
    set_modified(&path, exact);
    let created = |p: &Path| fs::metadata(p).unwrap().created().ok().filter(|_| !cfg!(target_os = "linux"));
    let protect = |p: &Path, yes: bool| {
        let mut permissions = fs::metadata(p).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(yes);
        fs::set_permissions(p, permissions).unwrap();
    };
    protect(&path, true);
    let (birth, stored) = (created(&path), modified(&path));
    std::thread::sleep(Duration::from_millis(2100));
    let disk = c.other_drive();
    let (plan, r) = c.sort(&disk);
    assert_done(&r, 1);
    let moved = join(&c.s.target, &plan.moves[0].to);
    let close = |a: &Path| {
        assert!(modified(a).abs_diff(stored) <= 2_000_000_000);
        if let (Some(a), Some(b)) = (created(a), birth) {
            assert!(a.max(b).duration_since(a.min(b)).unwrap() <= Duration::from_secs(2));
        }
    };
    close(&moved);
    assert_undone(&c.undo(&r.run, &disk), 1);
    close(&path);
    assert_eq!(modified(&path), stored);
    protect(&path, false);
}

#[test]
fn undo_restores_the_exact_change_date() {
    let mut c = Case::new();
    let before = fill(&c);
    let (_, r) = c.sort(&Real);
    let round = |_: &Path, b: &Path| set_modified(b, modified(b) + 1_000_000_000); // what a drive that rounds does
    assert_undone(&c.undo(&r.run, &Fake { renamed: Some(&round), ..Fake::default() }), 15);
    assert_eq!(c.tree(), before);
}

#[test]
fn a_damaged_copy_keeps_the_original() {
    let mut c = Case::new();
    let before = fill(&c);
    let (_, r) = c.sort(&Fake { damaged_copies: true, ..c.other_drive() });
    assert_eq!((r.done, r.failed.len(), r.wrong.len()), (0, 15, 0));
    assert!(r.failed.iter().all(|f| f.why == Why::Error));
    assert_eq!((c.tree(), c.target_tree()), (before, Tree::new()));
}

#[test]
fn an_original_that_cannot_be_removed() {
    let mut c = Case::new();
    let before = fill(&c);
    let source = long(&c.s.source);
    let remove = |p: &Path| if p.starts_with(&source) { Err(locked()) } else { Ok(()) };
    let (_, r) = c.sort(&Fake { remove: Some(&remove), ..c.other_drive() });
    assert_eq!((r.done, r.failed.len(), r.wrong.len()), (0, 15, 0));
    assert!(r.failed.iter().all(|f| f.why == Why::Locked));
    assert_eq!((c.tree(), c.target_tree()), (before, Tree::new()));
}

/// Somebody saves the photo while it is copied: the copy is old, so the original must stay.
#[test]
fn an_original_that_changes_while_it_is_copied() {
    let mut c = Case::new();
    let path = c.put("a.jpg", &jpg("2021:03:05 10:00:00", b""));
    let change = || fs::write(&path, b"edited");
    let (_, r) = c.sort(&Fake { copy_details: Some(&change), ..c.other_drive() });
    assert_eq!(failures(&r.failed), [("a.jpg", Why::Error)]);
    assert_eq!((fs::read(&path).unwrap(), c.target_tree()), (b"edited".to_vec(), Tree::new()));
}

#[test]
fn a_full_drive() {
    let mut c = Case::new();
    let before = fill(&c);
    fs::create_dir(&c.s.target).unwrap();
    let small = Fake { free: Some(1000), ..c.other_drive() };
    let plan = c.try_plan(&small).unwrap();
    assert!(matches!(c.try_run(&plan, &small), Err(Fail::Problem(Problem::DiskFull { free: 1000, .. }))));
    let (_, r) = c.sort(&Fake { copy_details: Some(&|| Err(full())), ..c.other_drive() });
    assert_eq!((r.stopped, r.done), (Some(Stopped::DiskFull), 0));
    assert_eq!((c.tree(), c.target_tree()), (before, Tree::new()));
}

#[test]
fn nothing_is_overwritten() {
    let mut c = Case::new();
    fill(&c);
    let plan = c.plan();
    let goal = goals(&plan)["a/IMG_0004.jpg"].to_string();
    c.put_in(&c.s.target, &goal, b"new since the preview");
    for disk in both(&c) {
        let r = c.run(&plan, &disk);
        assert_eq!(fs::read(join(&c.s.target, &goal)).unwrap(), b"new since the preview");
        assert_eq!((r.done, failures(&r.failed), r.wrong.len()), (14, vec![("a/IMG_0004.jpg", Why::NameTaken)], 0));
        assert_undone(&c.undo(&r.run, &disk), 14);
    }
    // The rename itself refuses as well, without any check before.
    let (a, b) = (c.put_in(&c.s.target, "other.jpg", b"other"), join(&c.s.target, &goal));
    assert_eq!(Real.rename(&a, &b).unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert!(a.is_file());
}

#[test]
fn changed_missing_locked() {
    let mut c = Case::new();
    fill(&c);
    let plan = c.plan();
    c.put("a/IMG_0001.jpg", b"other");
    fs::remove_file(join(&c.s.source, "a/IMG_0002.jpg")).unwrap();
    let tries = Mutex::new(Vec::new());
    let rename = |a: &Path, _: &Path| {
        let (name, mut tries) = (a.file_name().unwrap().to_owned(), tries.lock().unwrap());
        // IMG_0003 is always locked, IMG_0004 only once.
        if name == "IMG_0003.jpg" || name == "IMG_0004.jpg" && !tries.contains(&name) {
            tries.push(name);
            return Err(locked());
        }
        Ok(())
    };
    // Between two drives the copy gets its name by renaming the part, so only the same drive is tested.
    let disk = Fake { rename: Some(&rename), ..Fake::default() };
    if disk.device(&c.s.source).unwrap() != disk.device(c.s.target.parent().unwrap()).unwrap() {
        return;
    }
    let r = c.run(&plan, &disk);
    let wanted = vec![("a/IMG_0001.jpg", Why::Changed), ("a/IMG_0002.jpg", Why::Missing), ("a/IMG_0003.jpg", Why::Locked)];
    assert_eq!((r.done, failures(&r.failed), r.wrong.len()), (12, wanted, 0));
    assert_eq!(tries.into_inner().unwrap().len(), 4);
}

#[test]
#[cfg(windows)]
fn a_file_that_is_really_locked() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut c = Case::new();
    fill(&c);
    let plan = c.plan();
    let open = fs::File::options().read(true).share_mode(1).open(join(&c.s.source, "a/IMG_0005.jpg")).unwrap();
    for disk in both(&c) {
        let r = c.run(&plan, &disk);
        assert_eq!((r.done, failures(&r.failed)), (14, vec![("a/IMG_0005.jpg", Why::Locked)]));
        assert_undone(&c.undo(&r.run, &disk), 14);
    }
    drop(open);
}

/// "Locked" in the information window of the Finder.
#[test]
#[cfg(target_os = "macos")]
fn locked_on_a_mac() {
    let mut c = Case::new();
    c.s.layout = Layout::Year;
    let path = c.put("a.jpg", &jpg("2021:03:05 10:00:00", b""));
    c.put("b.jpg", &jpg("2021:03:05 10:00:00", b"b"));
    let lock = |how: &str| assert!(Command::new("chflags").arg(how).arg(&path).status().unwrap().success());
    lock("uchg");
    for disk in both(&c) {
        let (_, r) = c.sort(&disk);
        assert_eq!((r.done, failures(&r.failed)), (1, vec![("a.jpg", Why::Locked)]));
        assert_eq!(c.target_tree().into_keys().collect::<Vec<_>>(), ["2021/b.jpg"]);
        c.undo(&r.run, &disk);
    }
    c.s.copy = true;
    assert_done(&c.sort(&Real).1, 2);
    lock("nouchg");
}

/// Old drives can hold names in other encodings.
#[test]
#[cfg(target_os = "linux")]
fn a_name_that_is_not_text() {
    use std::os::unix::ffi::OsStrExt;
    let mut c = Case::new();
    let name = std::ffi::OsStr::from_bytes(b"b\xe4r;.jpg");
    fs::write(c.s.source.join(name), jpg("2021:03:05 10:00:00", b"")).unwrap();
    let before = c.tree();
    for disk in both(&c) {
        let (_, r) = c.sort(&disk);
        assert_done(&r, 1);
        assert!(c.s.target.join("2021/03 March").join(name).is_file());
        assert_undone(&c.undo(&r.run, &disk), 1);
        assert_eq!(c.tree(), before);
    }
}

/// Tags and ratings of the file manager.
#[test]
#[cfg(target_os = "linux")]
fn attributes_survive_another_drive() {
    use rustix::fs::{XattrFlags, getxattr, setxattr};
    let mut c = Case::new();
    let path = c.put("a.jpg", &jpg("2021:03:05 10:00:00", b""));
    if setxattr(&path, "user.xdg.tags", b"family", XattrFlags::empty()).is_err() {
        return; // not every drive can store them
    }
    let (plan, _) = c.sort(&c.other_drive());
    let mut value = [0; 20];
    match getxattr(join(&c.s.target, &plan.moves[0].to), "user.xdg.tags", &mut value[..]) {
        Ok(n) => assert_eq!(&value[..n], b"family"),
        Err(e) => assert_eq!(e, rustix::io::Errno::NOTSUP),
    }
}

#[test]
fn cancel_and_undo() {
    let mut c = Case::new();
    let before = fill(&c);
    for pretend in [false, true] {
        let plan = c.plan();
        let started = AtomicUsize::new(0);
        let stop = |line: &str, written: bool| {
            if written && line.starts_with("{\"done\"") && started.fetch_add(1, Ordering::Relaxed) == 5 {
                c.job.cancel();
            }
            Ok(())
        };
        let disk = Fake { log: Some(&stop), ..both(&c).into_iter().nth(usize::from(pretend)).unwrap() };
        let r = c.run(&plan, &disk);
        assert_eq!((r.stopped, r.done, r.open, r.wrong.len()), (Some(Stopped::Cancelled), 6, 9, 0));
        assert_undone(&c.undo(&r.run, &disk), 6);
        assert_eq!(c.tree(), before);
    }
}

/// A sudden end: nothing cleans up. Without the usual message, it would look like a failed test.
fn crash() -> ! {
    std::panic::resume_unwind(Box::new("crash"))
}

/// Stops at every journal line, before and after it is written, and undoes everything.
#[test]
fn a_crash_at_every_point() {
    let mut c = Case::new();
    let before = fill(&c);
    for pretend in [false, true] {
        for after in [false, true] {
            for n in 1.. {
                let count = AtomicUsize::new(0);
                let log = |_: &str, written: bool| {
                    if written == after && count.fetch_add(1, Ordering::Relaxed) == n {
                        crash();
                    }
                    Ok(())
                };
                let real = || both(&c).into_iter().nth(usize::from(pretend)).unwrap();
                let (disk, calm) = (Fake { log: Some(&log), ..real() }, real());
                let plan = c.plan();
                let crashed = catch_unwind(AssertUnwindSafe(|| c.run(&plan, &disk))).is_err();
                let last = &history(&c.s.target)[0];
                assert_eq!(last.finished.is_none(), crashed && last.finished.is_none());
                let u = c.undo(&last.run, &calm);
                assert_eq!((failures(&u.failed), c.tree()), (vec![], before.clone()), "{pretend} {after} {n}");
                assert_eq!(c.target_tree(), Tree::new());
                fs::remove_dir_all(long(&c.s.target)).unwrap();
                if !crashed {
                    assert!(n > 40, "only {n} lines");
                    break;
                }
            }
        }
    }
}

/// Every single step of a copy to another drive and back can be the last one.
#[test]
fn a_crash_inside_of_a_copy() {
    let mut c = Case::new();
    for i in 1..4u8 {
        c.put(&format!("a/{i}.jpg"), &jpg("2021:03:05 10:00:00", &[i]));
    }
    let before = c.tree();
    for on_the_way_back in [false, true] {
        for n in 0.. {
            let count = AtomicUsize::new(0);
            let maybe = || {
                if count.fetch_add(1, Ordering::Relaxed) == n {
                    crash();
                }
            };
            let (rename, renamed) = (
                |_: &Path, _: &Path| {
                    maybe();
                    Ok(())
                },
                |_: &Path, _: &Path| maybe(),
            );
            let (remove, details) = (
                |_: &Path| {
                    maybe();
                    Ok(())
                },
                || {
                    maybe();
                    Ok(())
                },
            );
            let bad = Fake {
                rename: Some(&rename),
                renamed: Some(&renamed),
                remove: Some(&remove),
                copy_details: Some(&details),
                ..c.other_drive()
            };
            let good = c.other_drive();
            let crashed = if on_the_way_back {
                let (_, r) = c.sort(&good);
                catch_unwind(AssertUnwindSafe(|| c.undo(&r.run, &bad))).is_err()
            } else {
                let plan = c.plan();
                catch_unwind(AssertUnwindSafe(|| c.run(&plan, &bad))).is_err()
            };
            let run = history(&c.s.target)[0].run.clone();
            let u = c.undo(&run, &good);
            // Between copy and removal both exist. Nothing is removed then, the user decides.
            assert!(u.failed.len() <= 1, "{:?}", u.failed);
            for f in &u.failed {
                let why = if on_the_way_back { Why::NameTaken } else { Why::Both };
                assert_eq!(f.why, why, "{on_the_way_back} {n}");
                assert!(join(&c.s.target, &f.path).is_file());
            }
            let mut now = c.tree();
            now.retain(|p, _| !p.ends_with(PART));
            assert_eq!(now, before, "{on_the_way_back} {n}");
            fs::remove_dir_all(long(&c.s.target)).unwrap();
            if !crashed {
                assert!(n > 10);
                break;
            }
        }
    }
}

/// The original is gone and the checked copy still has its temporary name: undo must find it.
#[test]
fn a_power_cut_before_the_copy_got_its_name() {
    let mut c = Case::new();
    let before = fill(&c);
    let (plan, r) = c.sort(&Real);
    let journal = c.s.target.join(REPORTS).join(&r.run).join("journal.jsonl");
    let text = fs::read_to_string(&journal).unwrap();
    let at = text.rfind("{\"do\"").unwrap();
    let line = text[at..].lines().next().unwrap();
    let last = serde_json::from_str::<Value>(line).unwrap()["do"].as_u64().unwrap() as usize;
    // Ends in the middle of a letter.
    fs::write(&journal, [&text.as_bytes()[..at + line.len()], b"\n{\"folder\": \"2021/03 M\xc3"].concat()).unwrap();
    let b = join(&c.s.target, &plan.moves[last].to);
    let mut part = b.clone().into_os_string();
    part.push(PART);
    fs::rename(&b, part).unwrap();
    assert_undone(&c.undo(&r.run, &Real), 15);
    assert_eq!(c.tree(), before);
    assert_undone(&c.undo(&r.run, &Real), 0); // every line of the first undo must be readable
}

/// The same while the files are on their way back.
#[test]
fn a_power_cut_during_undo() {
    let mut c = Case::new();
    let before = fill(&c);
    let (plan, r) = c.sort(&Real);
    let m = &plan.moves[3];
    let mut part = join(&c.s.source, &m.from).into_os_string();
    part.push(PART);
    let b = join(&c.s.target, &m.to);
    fs::copy(&b, &part).unwrap();
    set_modified(part.as_ref(), m.mtime);
    fs::remove_file(b).unwrap();
    assert_undone(&c.undo(&r.run, &Real), 15);
    assert_eq!(c.tree(), before);
}

#[test]
fn a_journal_of_the_python_version() {
    let c = Case::new();
    let source = c.s.source.to_str().unwrap();
    c.put_in(&c.s.target, "2021/03 März/a.jpg", b"photo");
    let lines = [
        json!({"start": "2026-12-23 10-00-00", "version": "0.1", "source": source, "copy": false}),
        json!({"plan": 0, "from": "Bär/a.jpg", "to": "2021/03 März/a.jpg", "size": 5, "mtime": 1_600_000_000_000_000_000_i64}),
        json!({"folder": "2021"}),
        json!({"folder": "2021/03 März"}),
        json!({"do": 0}),
        json!({"done": 0, "mtime": 1_600_000_000_000_000_000_i64}),
        json!({"end": "finished"}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n").replace('ä', "\\u00e4").replace("\":", "\": ")).collect();
    c.put_in(&c.s.target, &format!("{REPORTS}/old/journal.jsonl"), text.as_bytes());
    let h = history(&c.s.target);
    assert_eq!((h[0].run.as_str(), h[0].count, h[0].undo), ("old", 1, true));
    assert_undone(&c.undo("old", &Real), 1);
    let names: Vec<_> = c.tree().into_keys().map(|n| key(&n)).collect(); // some drives of a Mac change the form of the umlaut
    assert_eq!(names, ["bär/a.jpg"]);
    assert!(!c.s.target.join("2021").exists());
}

#[test]
fn a_damaged_journal() {
    let mut c = Case::new();
    fill(&c);
    let (_, r) = c.sort(&Real);
    let journal = c.s.target.join(REPORTS).join(&r.run).join("journal.jsonl");
    let text = fs::read_to_string(&journal).unwrap();
    fs::write(&journal, text.replace("{\"from\":\"a/IMG_0001.jpg\"", "{\"from\":")).unwrap();
    let u = c.undo(&r.run, &Real);
    assert_eq!((u.undone, u.failed.len()), (14, 1), "the other files must still come back");
}

#[test]
fn two_drives_that_look_like_one() {
    let mut c = Case::new();
    let before = fill(&c);
    let rename = |a: &Path, _: &Path| {
        if a.extension().is_some_and(|e| e == "shutteryear-part") { Ok(()) } else { Err(ErrorKind::CrossesDevices.into()) }
    };
    let disk = Fake { rename: Some(&rename), ..Fake::default() };
    let (_, r) = c.sort(&disk);
    assert_done(&r, 15);
    assert_undone(&c.undo(&r.run, &disk), 15);
    assert_eq!(c.tree(), before);
}

/// The drive is full after a file was moved: stop, and undo still knows everything.
#[test]
fn the_journal_cannot_be_written() {
    let mut c = Case::new();
    let before = fill(&c);
    for (line, done) in [("{\"do\":3}\n", 3), ("{\"done\":3,", 4)] {
        let log = |l: &str, written: bool| if !written && l.starts_with(line) { Err(full()) } else { Ok(()) };
        let (_, r) = c.sort(&Fake { log: Some(&log), ..Fake::default() });
        assert_eq!((r.stopped, r.done, r.wrong.len()), (Some(Stopped::DiskFull), done, 0));
        assert_undone(&c.undo(&r.run, &Real), done);
        assert_eq!(c.tree(), before);
    }
}

/// The first error counts, not the one while removing the unfinished copy.
#[test]
fn cleaning_up_fails_too() {
    let mut c = Case::new();
    fill(&c);
    let (_, r) = c.sort(&Fake { copy_details: Some(&|| Err(full())), remove: Some(&|_| Err(locked())), ..c.other_drive() });
    assert_eq!((r.stopped, r.done), (Some(Stopped::DiskFull), 0));
}

#[test]
fn undo_respects_later_changes() {
    let mut c = Case::new();
    fill(&c);
    let (plan, r) = c.sort(&Real);
    let goals = goals(&plan);
    c.put_in(&c.s.target, goals["a/IMG_0005.jpg"], b"edited");
    fs::remove_file(join(&c.s.target, goals["a/IMG_0006.jpg"])).unwrap();
    c.put("a/IMG_0007.jpg", b"new file at the old place");
    let u = c.undo(&r.run, &Real);
    let mut found = failures(&u.failed);
    found.sort_unstable_by_key(|f| f.0);
    let wanted = [("05", Why::Changed), ("06", Why::Missing), ("07", Why::NameTaken)];
    assert_eq!(found.iter().map(|(p, why)| (&p[p.len() - 6..p.len() - 4], *why)).collect::<Vec<_>>(), wanted);
    assert_eq!(u.undone, 12);
    assert_eq!(fs::read(join(&c.s.source, "a/IMG_0007.jpg")).unwrap(), b"new file at the old place");
}

#[test]
fn the_source_drive_disappears() {
    let mut c = Case::new();
    fill(&c);
    let plan = c.plan();
    let gone = c.top().join("gone");
    let unplug = |line: &str, written: bool| {
        if written && line.starts_with("{\"done\"") { fs::rename(&c.s.source, &gone) } else { Ok(()) }
    };
    let r = c.run(&plan, &Fake { log: Some(&unplug), ..Fake::default() });
    assert_eq!((r.stopped, r.done), (Some(Stopped::DriveGone), 1));
    fs::rename(&gone, &c.s.source).unwrap();
}

#[test]
fn the_final_check_finds_damage() {
    let mut c = Case::new();
    fill(&c);
    let cut = |_: &Path, b: &Path| {
        if b.file_name().is_some_and(|n| n == "IMG_0008.jpg") {
            fs::File::options().write(true).open(b).unwrap().set_len(3).unwrap();
        }
    };
    let (_, r) = c.sort(&Fake { renamed: Some(&cut), ..Fake::default() });
    assert_eq!(r.wrong, ["a/IMG_0008.jpg"]);
}

#[test]
fn undo_with_bad_names() {
    let mut c = Case::new();
    fill(&c);
    let run = c.sort(&Real).1.run;
    for n in ["", ".", "..", "../x", "nothing", &format!("../{REPORTS}/{run}"), &format!("{run}/")] {
        assert!(matches!(c.try_undo(n, &Real), Err(Fail::Problem(Problem::RunMissing))), "{n}");
    }
}

#[test]
fn numbers_for_the_interface() {
    let mut c = Case::new();
    fill(&c);
    let plan = c.plan();
    let s = serde_json::to_value(summary(&plan, &c.scanned)).unwrap();
    assert_eq!((&s["total"], &s["others"]), (&json!(15), &json!(1)));
    assert_eq!(s["counts"], json!({"dated": 13, "undated": 1, "duplicate": 1}));
    let months = s["months"].as_object().unwrap().values();
    assert_eq!(months.map(|m| m["certain"].as_u64().unwrap() + m["estimated"].as_u64().unwrap()).sum::<u64>(), 13);
    let january = listing(&plan, Bucket::Month("2021-01"), 1);
    assert_eq!((january.total, january.files.len()), (2, 1));
    assert_eq!(plan.moves.iter().filter(|m| m.goal == Goal::Duplicate).count(), 1);
}

/// The whole chain on the artificial collection: scan, plan, move, undo.
#[test]
fn same_answers_as_expected() {
    let (folder, expected) = common::testdata(&format!("engine {}", std::process::id())); // several runs at the same time
    let mut c = Case::new();
    (c.s.source, c.s.layout, c.s.duplicates) = (folder.clone(), Layout::YearYearMonth, false);
    let plan = c.plan();
    for (path, wanted) in expected["answers"].as_object().unwrap() {
        let m = plan.moves.iter().find(|m| m.from == *path).unwrap();
        if m.source != Some("pair") {
            let month = m.date.map(|d| d.date().unwrap().to_string()[..7].to_string());
            assert_eq!((m.source, month.as_deref()), (wanted[0].as_str(), wanted[1].as_str()), "{path}");
        }
    }
    let r = c.run(&plan, &Real);
    assert_done(&r, plan.moves.len());
    assert_undone(&c.undo(&r.run, &Real), plan.moves.len());
    fs::remove_dir_all(folder).unwrap();
}

fn large(c: &Case) -> Tree {
    for i in 1..5u8 {
        let noise: Vec<u8> = (0..60_000_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8 ^ i).collect();
        c.put(&format!("big/IMG_{i:04}.jpg"), &jpg(&format!("2021:0{i}:05 10:00:00"), &noise));
    }
    c.tree()
}

#[test]
fn cancel_inside_of_a_large_file() {
    let mut c = Case::new();
    let before = large(&c);
    let mut stopped = 0;
    for copy in [false, true] {
        c.s.copy = copy;
        for wait in [5, 20, 60, 150] {
            let disk = c.other_drive();
            let plan = c.plan();
            let r = std::thread::scope(|s| {
                s.spawn(|| {
                    let begin = Instant::now();
                    while c.job.progress().done < 1 && begin.elapsed() < Duration::from_secs(60) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    std::thread::sleep(Duration::from_millis(wait));
                    c.job.cancel();
                });
                c.run(&plan, &disk)
            });
            stopped += usize::from(r.stopped == Some(Stopped::Cancelled));
            assert_eq!((r.wrong.len(), r.done + r.open), (0, 4));
            assert!(c.target_tree().keys().all(|p| !p.ends_with(PART)));
            c.job = Default::default(); // the cancel can also come after the end
            if !copy {
                assert_eq!(content([&before]), content([&c.tree(), &c.target_tree()]));
                assert!(c.undo(&r.run, &disk).failed.is_empty());
            }
            assert_eq!(c.tree(), before);
            fs::remove_dir_all(long(&c.s.target)).unwrap();
        }
    }
    assert!(stopped > 0, "the work was never cancelled");
}

/// Runs in its own process, which the next test kills.
#[test]
#[ignore = "started by a_killed_process"]
fn child() {
    let folder = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
    let s = Settings { source: folder("CHILD_SOURCE"), target: folder("CHILD_TARGET"), duplicates: false, ..Settings::default() };
    let c = Case::of(s);
    let home = common::home();
    let disk = c.other_drive();
    let cx = c.context(&disk, &home);
    let scanned = scan(&c.s.source, &c.s.target, &cx).unwrap();
    let plan = make_plan(&scanned, &c.s, &mut Default::default(), &cx).unwrap();
    println!("\ngo");
    run(&plan, &c.s, &cx).unwrap();
}

#[test]
fn a_killed_process() {
    let c = Case::new();
    let before = large(&c);
    let mut states = std::collections::HashSet::new();
    for (files, wait) in [(0, 0), (1, 0), (1, 10), (1, 30), (2, 0), (2, 50), (3, 20), (4, 0)] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["child", "--exact", "--ignored", "--nocapture"])
            .env("CHILD_SOURCE", &c.s.source)
            .env("CHILD_TARGET", &c.s.target)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|l| l.unwrap() == "go"));
        let begin = Instant::now();
        while history(&c.s.target).first().map_or(0, |h| h.count) < files && begin.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(wait));
        let _ = child.kill();
        child.wait().unwrap();
        if let Some(last) = history(&c.s.target).into_iter().find(|h| h.undo) {
            states.insert(c.tree().len());
            let u = c.undo(&last.run, &c.other_drive());
            for f in &u.failed {
                // killed between copy and removal: both exist, the original counts
                assert_eq!(f.why, Why::Both);
                fs::remove_file(join(&c.s.target, &f.path)).unwrap();
            }
        }
        assert_eq!((c.tree(), c.target_tree()), (before.clone(), Tree::new()), "{files} {wait}");
    }
    assert!(states.len() > 1, "the kill never hit the middle of the work");
}
