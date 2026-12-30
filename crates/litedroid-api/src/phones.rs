//! One function for each request.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use litedroid_core::{
    Battery, Change, CoreError, Input, Manager, Motion, Network, NewPhone, Place, Proxied, Proxy,
    ProxyError, Route, Start, Started, Turn,
};
use litedroid_engine::Engine;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::task::JoinHandle;

use crate::App;
use crate::adapters;
use crate::problem::Problem;
use crate::work::{Patience, Task, Work, carry};

pub(crate) type Shared<E> = State<Arc<App<E>>>;
/// What follows the `?`.
pub(crate) type Asked<T> = Result<Query<T>, QueryRejection>;
pub(crate) type Answer = Result<Json<Value>, Problem>;

const LOG_BYTES: u64 = 20_000;

/// Phones are handled by ordinary waiting code, so it gets its own thread. It
/// runs to its end even if the caller hangs up.
pub(crate) async fn run<E, T>(
    app: &Arc<App<E>>,
    work: impl FnOnce(&Arc<App<E>>, &Manager<E>) -> Result<T, Problem> + Send + 'static,
) -> Result<T, Problem>
where
    E: Engine + Send + Sync + 'static,
    T: Send + 'static,
{
    launch(app, work).await.map_err(|_| Problem::broken())?
}

/// The same without waiting for the end.
pub(crate) fn launch<E, T>(
    app: &Arc<App<E>>,
    work: impl FnOnce(&Arc<App<E>>, &Manager<E>) -> T + Send + 'static,
) -> JoinHandle<T>
where
    E: Engine + Send + Sync + 'static,
    T: Send + 'static,
{
    let app = app.clone();
    tokio::task::spawn_blocking(move || work(&app, &app.setup.manager))
}

/// An empty body means "all defaults".
pub(crate) fn parse<T: DeserializeOwned>(body: &Bytes) -> Result<T, Problem> {
    let text: &[u8] = if body.is_empty() { b"{}" } else { body };
    serde_json::from_slice(text).map_err(Problem::bad)
}

pub(crate) async fn images<E: Engine>(State(app): Shared<E>) -> Json<Value> {
    let show =
        |(android, installed): (u32, bool)| json!({ "android": android, "installed": installed });
    Json(litedroid_images::installed(&app.setup.sdk).into_iter().map(show).collect())
}

pub(crate) async fn list<E: Engine + Send + Sync + 'static>(State(app): Shared<E>) -> Answer {
    run(&app, |app, manager| Ok(Json(json!(described(app, manager)?)))).await
}

fn described<E: Engine>(app: &App<E>, manager: &Manager<E>) -> Result<Vec<Value>, Problem> {
    // Work may end while the phones are looked at. Asked only afterwards, a
    // phone would seem free in a state that it had during the work.
    let before = app.board.everybody();
    let show = |phone: litedroid_core::Phone| {
        let mut shown = json!(phone);
        let now = app.board.busy_with(&phone.name);
        if let Some(what) = now.as_ref().or_else(|| before.get(&phone.name)) {
            shown["busy"] = json!(what);
        }
        shown
    };
    Ok(manager.list()?.into_iter().map(show).collect())
}

fn one<E: Engine>(app: &App<E>, manager: &Manager<E>, name: &str) -> Result<Value, Problem> {
    let phone = described(app, manager)?.into_iter().find(|phone| phone["name"] == name);
    phone.ok_or_else(|| CoreError::Unknown(name.to_string()).into())
}

pub(crate) async fn phone<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
) -> Answer {
    run(&app, move |app, manager| Ok(Json(one(app, manager, &name)?))).await
}

pub(crate) async fn host<E: Engine + Send + Sync + 'static>(State(app): Shared<E>) -> Answer {
    run(&app, |app, manager| {
        let mut shown = json!(manager.host()?);
        adapters::describe(app, &manager.engine().adapters(), &mut shown);
        Ok(Json(shown))
    })
    .await
}

/// A phone that has just been prepared, with what it refused.
fn prepared<E: Engine>(
    app: &App<E>,
    manager: &Manager<E>,
    name: &str,
    warnings: Vec<String>,
) -> Result<Value, Problem> {
    let mut phone = one(app, manager, name)?;
    phone["warnings"] = json!(warnings);
    // It is until this answer is told.
    phone.as_object_mut().and_then(|phone| phone.remove("busy"));
    Ok(phone)
}

/// A proxy as people write it; an empty one is none.
fn address(text: Option<&str>) -> Result<Option<Proxy>, Problem> {
    let text = text.map(str::trim).filter(|text| !text.is_empty());
    text.map(|text| text.parse().map_err(|error: ProxyError| CoreError::from(error).into()))
        .transpose()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checked {
    proxy: String,
}

/// Where a proxy ends, and what a phone that follows it would be like.
pub(crate) async fn check_proxy<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    body: Bytes,
) -> Answer {
    let Checked { proxy } = parse(&body)?;
    let proxy = address(Some(&proxy))?.ok_or_else(|| Problem::bad("no proxy is given"))?;
    run(&app, move |_, manager| {
        let exit = manager.look(&proxy)?;
        let language = exit.place.as_ref().map(|place| litedroid_core::language(&place.country));
        let mut shown = json!(exit);
        shown["language"] = json!(language);
        Ok(Json(shown))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    name: String,
    profile: String,
    #[serde(default = "newest")]
    android: u32,
    #[serde(default = "light")]
    ram_mb: u32,
    #[serde(default = "two")]
    cores: u32,
    number: Option<String>,
    proxy: Option<String>,
    #[serde(default = "yes")]
    save_traffic: bool,
}

fn newest() -> u32 {
    17
}

fn light() -> u32 {
    2048
}

fn two() -> u32 {
    2
}

pub(crate) async fn create<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    patience: Asked<Patience>,
    body: Bytes,
) -> Result<Response, Problem> {
    let Wanted { name, profile, android, ram_mb, cores, number, proxy, save_traffic } =
        parse(&body)?;
    let proxy = address(proxy.as_deref())?;
    let proxied = |address| Proxied { address, follow: true, saving: save_traffic, exit: None };
    let proxy = proxy.map(proxied);
    // It is a part of the request here, not what the request is about.
    let profile = run(&app, move |_, manager| manager.shelf().find(&profile).map_err(Problem::bad));
    let mut profile = profile.await?;
    if let Some(number) = number {
        profile = profile.with_number(&number).map_err(CoreError::from)?;
    }
    let task = task(&name, "create", "creating", patience)?;
    let new = NewPhone { profile, android, ram_mb, cores, proxy };
    let (wanted, asked) = (name.clone(), new.clone());
    let check = move |manager: &Manager<E>| Ok(manager.check_new(&wanted, &asked)?);
    carry(&app, task, check, move |app, manager, work| {
        let warnings = manager.create(&name, &new, &|step| work.say(step))?;
        prepared(app, manager, &name, warnings)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Copy {
    name: String,
    /// Keep the identifiers of the original.
    #[serde(default)]
    same: bool,
}

pub(crate) async fn copy<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(from): Path<String>,
    patience: Asked<Patience>,
    body: Bytes,
) -> Result<Response, Problem> {
    let Copy { name, same } = parse(&body)?;
    let task = Task { source: Some(from.clone()), ..task(&name, "copy", "copying", patience)? };
    let (source, target) = (from.clone(), name.clone());
    let check = move |manager: &Manager<E>| Ok(manager.check_copy(&source, &target)?);
    carry(&app, task, check, move |app, manager, work| {
        let progress = |step: &str| {
            work.let_source_go();
            work.say(step);
        };
        let warnings = manager.copy(&from, &name, same, &progress)?;
        prepared(app, manager, &name, warnings)
    })
    .await
}

pub(crate) async fn renew<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    patience: Asked<Patience>,
) -> Result<Response, Problem> {
    let task = task(&name, "renew", "giving it identifiers of its own", patience)?;
    let wanted = name.clone();
    let check = move |manager: &Manager<E>| Ok(manager.check_renew(&wanted)?);
    carry(&app, task, check, move |app, manager, work| {
        let warnings = manager.renew(&name, &|step| work.say(step))?;
        prepared(app, manager, &name, warnings)
    })
    .await
}

fn task(
    phone: &str,
    action: &'static str,
    busy: &'static str,
    patience: Asked<Patience>,
) -> Result<Task, Problem> {
    let Query(Patience { wait }) = patience.map_err(Problem::bad)?;
    Ok(Task { phone: phone.to_string(), source: None, action, busy, wait })
}

/// Work on a phone that has to be there.
async fn on_phone<E: Engine + Send + Sync + 'static>(
    app: &Arc<App<E>>,
    task: Task,
    job: impl FnOnce(&App<E>, &Manager<E>, &Work<E>, &str) -> Result<Value, Problem> + Send + 'static,
) -> Result<Response, Problem> {
    let (wanted, name) = (task.phone.clone(), task.phone.clone());
    let check = move |manager: &Manager<E>| Ok(manager.folder(&wanted).map(|_| ())?);
    carry(app, task, check, move |app, manager, work| job(app, manager, work, &name)).await
}

pub(crate) async fn delete<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    patience: Asked<Patience>,
) -> Result<Response, Problem> {
    let task = task(&name, "delete", "deleting", patience)?;
    on_phone(&app, task, |_, manager, _, name| {
        manager.delete(name)?;
        Ok(json!({ "name": name }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct How {
    #[serde(default = "yes")]
    headless: bool,
    #[serde(default)]
    cold: bool,
    root: Option<bool>,
    direct: Option<bool>,
}

fn yes() -> bool {
    true
}

pub(crate) async fn start<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    patience: Asked<Patience>,
    body: Bytes,
) -> Result<Response, Problem> {
    let start = how(&body)?;
    let task = task(&name, "start", "starting", patience)?;
    on_phone(&app, task, move |app, manager, work, name| {
        begun(app, name, manager.start(name, start, &|step| work.say(step))?)
    })
    .await
}

pub(crate) async fn restart<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    patience: Asked<Patience>,
    body: Bytes,
) -> Result<Response, Problem> {
    let start = how(&body)?;
    let task = task(&name, "restart", "restarting", patience)?;
    on_phone(&app, task, move |app, manager, work, name| {
        begun(app, name, manager.restart(name, start, &|step| work.say(step))?)
    })
    .await
}

fn how(body: &Bytes) -> Result<Start, Problem> {
    let How { headless, cold, root, direct } = parse(body)?;
    Ok(Start { headless, cold, root, direct })
}

fn begun<E: Engine>(app: &App<E>, name: &str, started: Started) -> Result<Value, Problem> {
    keep_going(app, name)?;
    Ok(json!({
        "port": started.port, "recovered": started.recovered, "warnings": started.warnings,
        "exit": started.exit,
    }))
}

pub(crate) async fn stop<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    patience: Asked<Patience>,
) -> Result<Response, Problem> {
    let task = task(&name, "stop", "saving the state", patience)?;
    on_phone(&app, task, |_, manager, work, name| {
        let stopped = manager.stop(name, &|step| work.say(step))?;
        Ok(json!({ "stopped": stopped }))
    })
    .await
}

pub(crate) async fn reset<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    patience: Asked<Patience>,
) -> Result<Response, Problem> {
    let task = task(&name, "reset", "erasing", patience)?;
    on_phone(&app, task, |app, manager, work, name| {
        let warnings = manager.reset(name, &|step| work.say(step))?;
        prepared(app, manager, name, warnings)
    })
    .await
}

#[derive(Clone, Copy, Deserialize)]
#[serde(untagged)]
enum Charge {
    Set(Battery),
    Word(Lives),
}

#[derive(Clone, Copy, Deserialize)]
enum Lives {
    /// It runs down and is charged again by itself.
    #[serde(rename = "auto")]
    Auto,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edits {
    battery: Option<Charge>,
    place: Option<Place>,
    network: Option<Network>,
    motion: Option<Motion>,
    turn: Option<Turn>,
    language: Option<String>,
    timezone: Option<String>,
    root: Option<bool>,
    direct: Option<bool>,
    /// An empty one ends it.
    proxy: Option<String>,
    /// Whether the phone lives where its proxy ends.
    follow_proxy: Option<bool>,
    /// Whether Google's apps do without downloads in the background.
    save_traffic: Option<bool>,
    /// Go without the proxy but remember it, or with the one it had.
    use_proxy: Option<bool>,
}

pub(crate) async fn settings<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    body: Bytes,
) -> Answer {
    let edits: Edits = parse(&body)?;
    let proxy = address(edits.proxy.as_deref())?;
    let battery = match edits.battery {
        Some(Charge::Set(battery)) => Some(Change::Battery(battery)),
        _ => None,
    };
    let changes = [
        ("battery", battery),
        ("place", edits.place.map(Change::Place)),
        ("network", edits.network.map(Change::Network)),
        ("language", edits.language.map(Change::Language)),
        ("timezone", edits.timezone.map(Change::Timezone)),
        ("root", edits.root.map(Change::Root)),
    ];
    // A mistake in one of them must not leave the others half applied.
    for change in changes.iter().filter_map(|(_, change)| change.as_ref()) {
        change.check().map_err(Problem::bad)?;
    }
    run(&app, move |app, manager| {
        let mut done = Vec::new();
        let mut running = None;
        let mut apply = |what, result: Result<bool, CoreError>| {
            let applied = result.map_err(|error| {
                let Problem(code, text) = Problem::from(error);
                let so_far = match done.as_slice() {
                    [] => String::new(),
                    done => format!(" (already changed: {})", done.join(", ")),
                };
                Problem(code, format!("{what}: {text}{so_far}"))
            })?;
            done.push(what);
            running = Some(applied);
            Ok::<(), Problem>(())
        };
        if edits.proxy.is_some() || edits.follow_proxy.is_some() {
            let known = manager.settings(&name)?.proxy;
            let saving = known.as_ref().is_none_or(|known| known.saving);
            let follow = edits.follow_proxy.or(known.as_ref().map(|known| known.follow));
            let kept = known.map(|known| known.address).filter(|_| edits.proxy.is_none());
            if edits.proxy.is_none() && kept.is_none() {
                return Err(Problem::bad("this phone has no proxy to follow"));
            }
            let proxied =
                |address| Proxied { address, follow: follow != Some(false), saving, exit: None };
            // First, as it decides whether the others may be changed.
            apply("proxy", manager.set_proxy(&name, proxy.or(kept).map(proxied)))?;
        }
        if let Some(on) = edits.use_proxy {
            apply("proxy", manager.use_proxy(&name, on))?;
        }
        if let Some(on) = edits.save_traffic {
            apply("proxy", manager.save_traffic(&name, on))?;
        }
        if let Some(direct) = edits.direct {
            apply("direct", manager.set_direct(&name, direct))?;
        }
        if let Some(Charge::Word(Lives::Auto)) = edits.battery {
            apply("battery", manager.free_battery(&name))?;
        }
        for (what, change) in changes {
            if let Some(change) = change {
                apply(what, manager.change(&name, change))?;
            }
        }
        if let Some(turn) = edits.turn {
            apply("turn", manager.set_turn(&name, turn))?;
        }
        if let Some(motion) = edits.motion {
            apply("motion", manager.set_motion(&name, motion))?;
        }
        keep_going(app, &name)?;
        let settings = manager.settings(&name)?;
        let applied = running.ok_or_else(|| Problem::bad("nothing to change"))?;
        // The way to the network waits for the next start even if the phone runs.
        let waits = edits.direct.or(edits.follow_proxy).or(edits.use_proxy).is_some()
            || edits.save_traffic.is_some()
            || edits.proxy.is_some();
        let applied = applied && !waits;
        Ok(Json(json!({ "applied": applied, "settings": settings })))
    })
    .await
}

fn keep_going<E: Engine>(app: &App<E>, name: &str) -> Result<(), Problem> {
    (app.setup.player)(name).map_err(Problem::inside)
}

#[derive(Deserialize)]
pub(crate) struct Pace {
    speed: Option<f64>,
    #[serde(default)]
    repeat: bool,
}

pub(crate) async fn route<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    pace: Asked<Pace>,
    body: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Answer {
    let body = body.map_err(Problem::bad)?;
    let Query(Pace { speed, repeat }) = pace.map_err(Problem::bad)?;
    run(&app, move |app, manager| {
        let text = std::str::from_utf8(&body).map_err(Problem::bad)?;
        let route = Route::from_gpx(text, speed, repeat)?;
        let applied = manager.set_route(&name, &route)?;
        keep_going(app, &name)?;
        Ok(Json(json!({ "applied": applied, "seconds": route.seconds() })))
    })
    .await
}

/// A file on its way into a phone; it is removed when no longer needed.
struct Upload(PathBuf);

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Files may be bigger than the memory we want to spend on them.
async fn receive<E>(app: &App<E>, extension: &str, body: Body) -> Result<Upload, Problem> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let folder = app.setup.data.join("uploads");
    tokio::fs::create_dir_all(&folder).await.map_err(Problem::inside)?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let upload = Upload(folder.join(format!("{}-{id}.{extension}", std::process::id())));
    let mut file = tokio::fs::File::create(&upload.0).await.map_err(Problem::inside)?;
    let mut parts = body.into_data_stream();
    while let Some(part) = parts.next().await {
        file.write_all(&part.map_err(Problem::bad)?).await.map_err(Problem::inside)?;
    }
    file.flush().await.map_err(Problem::inside)?;
    Ok(upload)
}

#[derive(Deserialize)]
pub(crate) struct Named {
    name: String,
}

pub(crate) async fn camera<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    file: Asked<Named>,
    body: Body,
) -> Answer {
    let Query(file) = file.map_err(Problem::bad)?;
    // Only the kind of the file matters, never the path it claims to have.
    let extension = file.name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if extension.is_empty() || !extension.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Problem::bad("the name must end like picture.png"));
    }
    let upload = receive(&app, &extension, body).await?;
    run(&app, move |_, manager| {
        let applied = manager.change(&name, Change::Picture(Some(upload.0.clone())))?;
        Ok(Json(json!({ "applied": applied })))
    })
    .await
}

pub(crate) async fn camera_off<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
) -> Answer {
    run(&app, move |_, manager| {
        let applied = manager.change(&name, Change::Picture(None))?;
        Ok(Json(json!({ "applied": applied })))
    })
    .await
}

pub(crate) async fn install<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    body: Body,
) -> Result<Response, Problem> {
    let upload = receive(&app, "apk", body).await?;
    let task = Task {
        phone: name,
        source: None,
        action: "install",
        busy: "installing an app",
        wait: true,
    };
    on_phone(&app, task, move |_, manager, _, name| {
        manager.install(name, &upload.0)?;
        Ok(json!({ "installed": true }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Script {
    command: String,
}

pub(crate) async fn shell<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    body: Bytes,
) -> Answer {
    let Script { command } = parse(&body)?;
    run(&app, move |_, manager| {
        let output = manager.shell(&name, &command)?;
        Ok(Json(json!({ "code": output.code, "output": output.text })))
    })
    .await
}

pub(crate) async fn input<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    body: Bytes,
) -> Answer {
    let input: Input = parse(&body)?;
    run(&app, move |_, manager| {
        manager.input(&name, &input)?;
        Ok(Json(json!({})))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct Size {
    size: Option<u32>,
}

pub(crate) async fn screen<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    size: Asked<Size>,
) -> Result<Response, Problem> {
    let Query(Size { size }) = size.map_err(Problem::bad)?;
    let side = size.map_or(0, |size| size.clamp(64, 4096));
    let png = run(&app, move |_, manager| Ok(manager.screenshot(&name, side)?)).await?;
    Ok(([(header::CONTENT_TYPE, "image/png")], png).into_response())
}

pub(crate) async fn log<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
) -> Answer {
    run(&app, move |_, manager| {
        let path = manager.log_path(&name)?;
        match tail(&path) {
            Ok(text) => Ok(Json(json!({ "log": text }))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Json(json!({ "log": "" }))),
            Err(error) => Err(Problem::inside(error)),
        }
    })
    .await
}

/// A program that was stopped in the middle leaves its files behind. Another
/// one may be sending right now, so only old ones go.
pub(crate) fn clear_uploads(data: &std::path::Path) {
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    for file in fs::read_dir(data.join("uploads")).into_iter().flatten().flatten() {
        let age = file.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if age.is_some_and(|age| age > day) {
            let _ = fs::remove_file(file.path());
        }
    }
}

fn tail(path: &std::path::Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(LOG_BYTES)))?;
    let mut end = Vec::new();
    file.read_to_end(&mut end)?;
    Ok(String::from_utf8_lossy(&end).into_owned())
}
