//! The whole way of a user, with the same requests as the interface.

mod common;

use common::{Case, jpg};
use serde_json::{Value, json};
use shutteryear_core::session::Session;
use std::time::Duration;

fn work(s: &Session, name: &str, body: Value) -> Value {
    let answer = s.call(name, &body);
    assert_eq!(answer, json!({}), "{name}");
    loop {
        let mut status = s.call("status", &json!({}));
        if status["busy"] == false {
            return status["result"].take();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn the_whole_way() {
    let c = Case::new();
    c.put("x/a.jpg", &jpg("2021:03:05 10:00:00", b""));
    c.put("x/b.jpg", &jpg("", b""));
    let before = c.tree();
    let (source, target) = (c.s.source.to_str().unwrap(), c.s.target.to_str().unwrap());
    let folders = json!({"source": source, "target": target});
    let s = Session::default();
    assert_eq!(s.call("check", &json!({"source": source, "target": source})), json!({"problem": "same_folder", "history": []}));
    assert_eq!(s.call("check", &json!({"source": "", "target": ""}))["problem"], "source_missing");
    assert_eq!(s.call("check", &folders), json!({"problem": null, "history": []}));
    assert_eq!(s.target(), None);
    assert_eq!(work(&s, "plan", json!({}))["problem"], "no_scan");
    assert_eq!(s.call("files", &json!({"bucket": "undated"})), json!({"total": 0, "files": []}));
    assert_eq!(work(&s, "scan", folders.clone()), json!({"ok": {"files": 2}}));
    // Exactly what the interface sends.
    let settings = json!({"mode": "auto", "order": ["capture", "video_header", "name", "messenger", "neighbours", "modified"], "overrides": {},
        "shifts": {}, "keep": [], "layout": "year", "copy": false, "duplicates": true, "language": "de"});
    let preview = &work(&s, "plan", settings)["ok"];
    assert_eq!((&preview["total"], &preview["space"]), (&json!(2), &Value::Null));
    assert_eq!(s.call("files", &json!({"bucket": "2021-03"}))["files"][0]["to"], "2021/a.jpg");
    assert_eq!(s.call("files", &json!({"bucket": "undated"}))["files"][0]["to"], "Ohne Datum/x/b.jpg");
    assert_eq!(c.tree(), before);
    let result = &work(&s, "run", json!({}))["ok"];
    assert_eq!((&result["done"], &result["failed"], &result["stopped"]), (&json!(2), &json!([]), &Value::Null));
    assert_eq!(s.target(), Some(c.s.target.clone()));
    assert_eq!(work(&s, "run", json!({}))["problem"], "no_scan", "a plan runs only once");
    assert_eq!(s.call("check", &folders)["history"][0]["undo"], true);
    let undone = &work(&s, "undo", json!({"target": target, "run": result["run"]}))["ok"];
    assert_eq!(*undone, json!({"undone": 2, "failed": [], "stopped": null}));
    assert_eq!(c.tree(), before);
}
