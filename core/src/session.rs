//! What one window works on. Every request of the interface has a name and answers with JSON, like in the Python version.

use crate::Context;
use crate::date::Time;
use crate::disk::Real;
use crate::job::{Fail, Job, Problem};
use crate::paths::{check_folders, to_name};
use crate::plan::{Cache, Plan, Settings, make_plan};
use crate::run::run;
use crate::scan::{Scan, scan};
use crate::summary::{Bucket, listing, summary};
use crate::undo::{history, undo};
use serde_json::{Value, json};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Files of one month that are shown at once.
const SHOWN: usize = 300;

struct Scanned {
    scan: Scan,
    source: PathBuf,
    target: PathBuf,
}

#[derive(Default)]
struct State {
    job: Arc<Job>,
    busy: bool,
    kind: &'static str,
    result: Value,
    scanned: Option<Arc<Scanned>>,
    cache: Cache,
    plan: Option<Arc<(Plan, Settings)>>,
    /// Last target folder that this program wrote to.
    target: Option<PathBuf>,
}

#[derive(Clone, Default)]
pub struct Session(Arc<Mutex<State>>);

fn unexpected(detail: impl ToString) -> Value {
    json!({ "problem": "unexpected", "values": { "detail": detail.to_string() } })
}

fn failed(fail: Fail) -> Value {
    match fail {
        Fail::Cancelled => json!({ "cancelled": true }),
        Fail::Io(e) => unexpected(e),
        Fail::Problem(p) => json!(p),
    }
}

fn folder(body: &Value, name: &str) -> PathBuf {
    to_name(body[name].as_str().unwrap_or_default()).into()
}

impl Session {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_busy(&self) -> bool {
        self.lock().busy
    }

    /// Where the sorted files are, for opening the folder.
    pub fn target(&self) -> Option<PathBuf> {
        self.lock().target.clone()
    }

    pub fn call(&self, name: &str, body: &Value) -> Value {
        match name {
            "check" => self.check(body),
            "scan" => self.scan(body),
            "plan" => self.plan(body),
            "files" => self.files(body),
            "run" => self.start("run", |session, cx| {
                // One plan is carried out once.
                let plan = session.lock().plan.take().ok_or(Problem::NoScan)?;
                let result = run(&plan.0, &plan.1, cx);
                let mut state = session.lock();
                state.scanned = None;
                state.target = Some(plan.1.target.clone());
                Ok(json!(result?))
            }),
            "undo" => {
                let (target, run) = (folder(body, "target"), body["run"].as_str().unwrap_or_default().to_string());
                self.start("undo", move |session, cx| {
                    let result = undo(&target, &run, cx)?;
                    session.lock().target = Some(target);
                    Ok(json!(result))
                })
            }
            "cancel" => {
                self.lock().job.cancel();
                json!({})
            }
            "status" => self.status(),
            _ => unexpected(format!("{name}?")),
        }
    }

    /// Work that takes longer. The interface asks for its status until it has ended.
    fn start(&self, kind: &'static str, work: impl FnOnce(&Session, &Context) -> Result<Value, Fail> + Send + 'static) -> Value {
        let mut state = self.lock();
        if state.busy {
            return json!(Problem::Busy);
        }
        let job = Arc::new(Job::default());
        (state.job, state.busy, state.kind, state.result) = (job.clone(), true, kind, Value::Null);
        let session = self.clone();
        std::thread::spawn(move || {
            let home = jiff::tz::TimeZone::system();
            let cx = Context { job: &job, disk: &Real, now: Time::now(&home), home: &home };
            let result = match catch_unwind(AssertUnwindSafe(|| work(&session, &cx))) {
                Ok(Ok(result)) => json!({ "ok": result }),
                Ok(Err(fail)) => failed(fail),
                Err(panic) => {
                    let text = panic.downcast_ref::<String>().map(String::as_str).or(panic.downcast_ref::<&str>().copied());
                    unexpected(text.unwrap_or("internal error"))
                }
            };
            let mut state = session.lock();
            (state.busy, state.result) = (false, result);
        });
        json!({})
    }

    /// Is this pair of folders possible? Also lists earlier runs in the target.
    fn check(&self, body: &Value) -> Value {
        let (source, target) = (folder(body, "source"), folder(body, "target"));
        let history = if target.is_absolute() { history(&target) } else { Vec::new() };
        let problem = check_folders(&source, &target).err().map(|p| json!(p)["problem"].take());
        if !history.is_empty() {
            self.lock().target = Some(target);
        }
        json!({ "problem": problem, "history": history })
    }

    fn scan(&self, body: &Value) -> Value {
        let (source, target) = (folder(body, "source"), folder(body, "target"));
        self.start("scan", move |session, cx| {
            check_folders(&source, &target)?;
            {
                let mut state = session.lock();
                (state.scanned, state.plan, state.cache) = (None, None, Cache::default());
            }
            let scan = scan(&source, &target, cx)?;
            let files = scan.files.len();
            session.lock().scanned = Some(Arc::new(Scanned { scan, source, target }));
            Ok(json!({ "files": files }))
        })
    }

    fn plan(&self, body: &Value) -> Value {
        let settings: Settings = match serde_json::from_value(body.clone()) {
            Ok(settings) => settings,
            Err(e) => return unexpected(e),
        };
        self.start("plan", move |session, cx| {
            let (scanned, mut cache) = {
                let mut state = session.lock();
                state.plan = None;
                (state.scanned.clone().ok_or(Problem::NoScan)?, std::mem::take(&mut state.cache))
            };
            let settings = Settings { source: scanned.source.clone(), target: scanned.target.clone(), ..settings };
            let plan = make_plan(&scanned.scan, &settings, &mut cache, cx);
            session.lock().cache = cache;
            let plan = plan?;
            let result = summary(&plan, &scanned.scan);
            session.lock().plan = Some(Arc::new((plan, settings)));
            Ok(json!(result))
        })
    }

    fn files(&self, body: &Value) -> Value {
        let bucket = match body["bucket"].as_str().unwrap_or_default() {
            "undated" => Bucket::Undated,
            "duplicate" => Bucket::Duplicate,
            month => Bucket::Month(month),
        };
        let plan = self.lock().plan.clone();
        plan.map_or_else(|| json!({ "total": 0, "files": [] }), |plan| json!(listing(&plan.0, bucket, SHOWN)))
    }

    fn status(&self) -> Value {
        let state = self.lock();
        let mut status = json!(state.job.progress());
        status["busy"] = json!(state.busy);
        status["kind"] = json!(state.kind);
        status["result"] = if state.busy { Value::Null } else { state.result.clone() };
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(session: &Session) -> Value {
        while session.is_busy() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        session.call("status", &json!({}))["result"].take()
    }

    #[test]
    fn errors_are_reported() {
        let s = Session::default();
        s.start("x", |_, _| panic!("{} broke", "it"));
        assert_eq!(wait(&s), json!({"problem": "unexpected", "values": {"detail": "it broke"}}));
        s.start("x", |_, _| Err(Fail::Io(std::io::Error::other("no drive"))));
        assert_eq!(wait(&s)["values"]["detail"], "no drive");
        assert_eq!(s.call("nothing", &json!({}))["problem"], "unexpected");
        assert_eq!(s.call("plan", &json!({"layout": "../x"}))["problem"], "unexpected");
    }

    #[test]
    fn one_work_at_a_time() {
        let s = Session::default();
        s.start("x", |_, cx| {
            while cx.job.check().is_ok() {
                std::thread::yield_now();
            }
            Err(Fail::Cancelled)
        });
        assert_eq!(s.call("run", &json!({})), json!({"problem": "busy"}));
        let status = s.call("status", &json!({}));
        assert_eq!((&status["busy"], &status["kind"], &status["result"]), (&json!(true), &json!("x"), &Value::Null));
        s.call("cancel", &json!({}));
        assert_eq!(wait(&s), json!({"cancelled": true}));
    }
}
