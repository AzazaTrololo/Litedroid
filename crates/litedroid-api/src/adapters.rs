//! Adding network adapters to Windows. The page offers the first ones once, more
//! of them come when somebody asks.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;
use std::{fs, io};

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use litedroid_core::Manager;
use litedroid_engine::{Engine, Way};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::App;
use crate::phones::{Shared, parse, run};
use crate::problem::Problem;

/// What a computer gets at first.
pub const FIRST: u8 = 8;
/// There are ports for as many phones.
pub const MOST: u8 = 15;
/// Every addition stops the phones that use adapters, so not one by one.
const STEP: u8 = 4;
/// Tells that the offer was answered, or that somebody has removed them.
const ASKED: &str = "adapters-asked";
/// How often to look whether they can be added now.
const LOOK: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(crate) struct Desk(Mutex<Now>);

#[derive(Default)]
struct Now {
    /// `waiting` until no phone uses an adapter, then `adding`.
    work: Option<&'static str>,
    /// Why it failed the last time.
    error: Option<String>,
}

impl Desk {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether nobody else is adding any.
    fn begin(&self) -> bool {
        let mut now = self.now();
        let free = now.work.is_none();
        if free {
            *now = Now { work: Some("waiting"), error: None };
        }
        free
    }

    fn end(&self, result: Result<(), String>) {
        *self.now() = Now { work: None, error: result.err() };
    }
}

pub(crate) fn describe<E: Engine>(app: &App<E>, there: &[u8], host: &mut Value) {
    let now = app.adapters.now();
    let answered = || app.setup.data.join(ASKED).exists();
    let offer = app.setup.offer_adapters && now.work.is_none() && lacks_first(there) && !answered();
    host["adapters_offer"] = json!(offer);
    host["adapters_next"] = json!(next(there));
    host["adapters_work"] = json!(now.work);
    host["adapters_error"] = json!(now.error);
}

/// How many there would be after adding some; `None` if there are enough for
/// every phone.
fn next(there: &[u8]) -> Option<u8> {
    if lacks_first(there) {
        return Some(FIRST);
    }
    let last = there.iter().max().copied().unwrap_or(FIRST);
    (last < MOST).then(|| (last + STEP).min(MOST))
}

fn lacks_first(there: &[u8]) -> bool {
    (1..=FIRST).any(|number| !there.contains(&number))
}

/// From now on no window offers the first adapters.
pub fn remember(data: &Path) -> io::Result<()> {
    fs::create_dir_all(data)?;
    fs::write(data.join(ASKED), "")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wish {
    /// False is the answer to the offer: not now, and do not offer it again.
    #[serde(default = "yes")]
    add: bool,
}

fn yes() -> bool {
    true
}

pub(crate) async fn add<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), Problem> {
    let Wish { add } = parse(&body)?;
    if !add {
        run(&app, |app, _| remember(&app.setup.data).map_err(Problem::inside)).await?;
        return Ok((StatusCode::OK, Json(json!({ "accepted": false }))));
    }
    let refuse = |text: &str| Problem(StatusCode::CONFLICT, text.to_string());
    if run(&app, |_, manager| Ok(next(&manager.engine().adapters()))).await?.is_none() {
        return Err(refuse("there are as many network adapters as phones can run"));
    }
    if !app.adapters.begin() {
        return Err(refuse("network adapters are being added already"));
    }
    tokio::spawn(carry_out(app));
    Ok((StatusCode::ACCEPTED, Json(json!({ "accepted": true }))))
}

/// Between two looks nothing is held, so a window can be closed meanwhile.
async fn carry_out<E: Engine + Send + Sync + 'static>(app: Arc<App<E>>) {
    let result = loop {
        match run(&app, |app, manager| attempt(app, manager)).await {
            Ok(false) => tokio::time::sleep(LOOK).await,
            Ok(true) => break Ok(()),
            Err(Problem(_, text)) => break Err(text),
        }
    };
    app.adapters.end(result);
}

/// Whether it is done; if not, a phone is in the way.
fn attempt<E: Engine>(app: &App<E>, manager: &Manager<E>) -> Result<bool, Problem> {
    let _gate = match app.gate.try_write() {
        Ok(gate) => gate,
        Err(TryLockError::Poisoned(gate)) => gate.into_inner(),
        Err(TryLockError::WouldBlock) => return Ok(false),
    };
    let direct = |phone: &litedroid_core::Phone| {
        phone.online.is_some_and(|online| matches!(online.way, Way::Adapter(_)))
    };
    if manager.list()?.iter().any(direct) {
        return Ok(false);
    }
    let Some(count) = next(&manager.engine().adapters()) else { return Ok(true) };
    remember(&app.setup.data).map_err(Problem::inside)?;
    app.adapters.now().work = Some("adding");
    (app.setup.installer)(count).map_err(Problem::inside)?;
    Ok(true)
}
