//! Long work on phones: one thing at a time for each, and what came of it.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use litedroid_core::Manager;
use litedroid_engine::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::App;
use crate::phones::{Asked, Shared, launch, run};
use crate::problem::Problem;

const REMEMBERED: usize = 200;

#[derive(Default)]
pub(crate) struct Board {
    busy: Mutex<Busy>,
    events: Mutex<Events>,
}

#[derive(Default)]
struct Busy {
    /// What is being done to a phone right now.
    work: HashMap<String, String>,
    /// How many copies of a phone are being made. They do not disturb each other.
    copies: HashMap<String, usize>,
}

impl Busy {
    fn with(&self, name: &str) -> Option<String> {
        let copied = || self.copies.contains_key(name).then(|| "being copied".to_string());
        self.work.get(name).cloned().or_else(copied)
    }
}

#[derive(Default)]
struct Events {
    last: u64,
    kept: VecDeque<Event>,
}

/// Something that was done to a phone.
#[derive(Clone, Serialize)]
struct Event {
    id: u64,
    /// Seconds since 1970.
    time: u64,
    phone: String,
    action: &'static str,
    ok: bool,
    seconds: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Board {
    fn busy(&self) -> MutexGuard<'_, Busy> {
        self.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn events(&self) -> MutexGuard<'_, Events> {
        self.events.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn busy_with(&self, name: &str) -> Option<String> {
        self.busy().with(name)
    }

    /// What is being done to every phone that is busy.
    pub fn everybody(&self) -> HashMap<String, String> {
        let busy = self.busy();
        let names = busy.work.keys().chain(busy.copies.keys());
        names.filter_map(|name| Some((name.clone(), busy.with(name)?))).collect()
    }

    fn tell(&self, task: &Task, begun: Instant, result: &Result<Value, Problem>) {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
        let mut events = self.events();
        events.last += 1;
        let event = Event {
            id: events.last,
            time,
            phone: task.phone.clone(),
            action: task.action,
            ok: result.is_ok(),
            seconds: (begun.elapsed().as_secs_f64() * 10.0).round() / 10.0,
            answer: result.as_ref().ok().cloned(),
            error: result.as_ref().err().map(|problem| problem.1.clone()),
        };
        events.kept.push_back(event);
        if events.kept.len() > REMEMBERED {
            events.kept.pop_front();
        }
    }
}

/// Marks a phone, and the one it is copied from, as busy for as long as it exists.
pub(crate) struct Work<E: Engine> {
    app: Arc<App<E>>,
    name: String,
    source: Cell<Option<String>>,
}

impl<E: Engine> Work<E> {
    fn begin(app: &Arc<App<E>>, task: &Task) -> Result<Self, Problem> {
        let Task { phone, source, .. } = task;
        let refuse = |name: &str, other: String| {
            Problem(StatusCode::CONFLICT, format!("phone {name:?} is busy: {other}"))
        };
        let mut busy = app.board.busy();
        if let Some(other) = busy.with(phone) {
            return Err(refuse(phone, other));
        }
        if let Some(source) = source {
            if let Some(other) = busy.work.get(source) {
                return Err(refuse(source, other.clone()));
            }
            *busy.copies.entry(source.clone()).or_default() += 1;
        }
        busy.work.insert(phone.clone(), task.busy.to_string());
        Ok(Self { app: app.clone(), name: phone.clone(), source: Cell::new(source.clone()) })
    }

    pub fn say(&self, what: &str) {
        self.app.board.busy().work.insert(self.name.clone(), what.to_string());
    }

    /// The phone that is copied may be used again.
    pub fn let_source_go(&self) {
        let Some(source) = self.source.take() else { return };
        let mut busy = self.app.board.busy();
        if let Some(count) = busy.copies.get_mut(&source) {
            *count -= 1;
            if *count == 0 {
                busy.copies.remove(&source);
            }
        }
    }
}

impl<E: Engine> Drop for Work<E> {
    fn drop(&mut self) {
        self.let_source_go();
        self.app.board.busy().work.remove(&self.name);
    }
}

pub(crate) struct Task {
    pub phone: String,
    /// The phone that is copied.
    pub source: Option<String>,
    /// As events call it.
    pub action: &'static str,
    /// As the list of phones calls it.
    pub busy: &'static str,
    /// Whether the caller waits until it is done.
    pub wait: bool,
}

#[derive(Deserialize)]
pub(crate) struct Patience {
    #[serde(default = "yes")]
    pub wait: bool,
}

fn yes() -> bool {
    true
}

/// Do something that takes a while. A `check` that fails is an answer to the
/// caller only; whatever comes of the `job` is an event for everybody.
pub(crate) async fn carry<E: Engine + Send + Sync + 'static>(
    app: &Arc<App<E>>,
    task: Task,
    check: impl FnOnce(&Manager<E>) -> Result<(), Problem> + Send + 'static,
    job: impl FnOnce(&App<E>, &Manager<E>, &Work<E>) -> Result<Value, Problem> + Send + 'static,
) -> Result<Response, Problem> {
    let wait = task.wait;
    let (task, work) = run(app, move |app, manager| {
        let work = Work::begin(app, &task)?;
        check(manager)?;
        Ok((task, work))
    })
    .await?;
    let done = launch(app, move |app, manager| {
        let begun = Instant::now();
        // These two need no adapter, and adding some may wait for them.
        let _gate =
            (!matches!(task.action, "stop" | "delete")).then(|| match app.gate.try_read() {
                Ok(gate) => gate,
                Err(TryLockError::Poisoned(gate)) => gate.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    work.say("waiting for the network adapters");
                    let gate = app.gate.read().unwrap_or_else(PoisonError::into_inner);
                    work.say(task.busy);
                    gate
                }
            });
        // Nobody may be waiting, so a mistake in the program must be told too.
        let result = catch_unwind(AssertUnwindSafe(|| job(app, manager, &work)));
        let result = result.unwrap_or_else(|_| Err(Problem::broken()));
        // In this order: who sees the phone free finds the event as well.
        app.board.tell(&task, begun, &result);
        drop(work);
        result
    });
    if wait {
        let answer = done.await.map_err(|_| Problem::broken())??;
        return Ok(Json(answer).into_response());
    }
    Ok((StatusCode::ACCEPTED, Json(json!({ "accepted": true }))).into_response())
}

#[derive(Deserialize)]
pub(crate) struct Since {
    #[serde(default)]
    after: u64,
}

pub(crate) async fn events<E: Engine>(
    State(app): Shared<E>,
    since: Asked<Since>,
) -> Result<Json<Value>, Problem> {
    let Query(Since { after }) = since.map_err(Problem::bad)?;
    let events = app.board.events();
    let news: Vec<&Event> = events.kept.iter().filter(|event| event.id > after).collect();
    Ok(Json(json!({ "last": events.last, "events": news })))
}
