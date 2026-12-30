//! Everything the command line does, over HTTP on this computer only.
//!
//! The requests are listed in `docs/api.md`.

mod adapters;
mod live;
mod phones;
mod problem;
mod profiles;
pub mod token;
mod work;

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

pub use adapters::{FIRST as FIRST_ADAPTERS, MOST as MOST_ADAPTERS, remember as remember_adapters};
use axum::Router;
use axum::body::to_bytes;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use litedroid_core::Manager;
use litedroid_engine::Engine;
use problem::Problem;
use tokio::net::TcpListener;

/// First of the two subprotocols a browser offers; the second is the token.
const PROTOCOL: &str = "litedroid";
/// A recorded day with a point every second takes about 15 MB.
const ROUTE_BYTES: usize = 64 << 20;
/// A report of Chek VM takes about 80 KB.
const PROFILE_BYTES: usize = 1 << 20;

pub struct Setup<E> {
    pub manager: Manager<E>,
    pub sdk: PathBuf,
    pub data: PathBuf,
    pub token: String,
    /// Shown at `/`; it holds no secrets.
    pub page: Option<&'static str>,
    /// Keeps a phone moving, see `litedroid_core::spawn_player`.
    pub player: fn(&str) -> io::Result<()>,
    /// Adds network adapters to Windows until there are this many.
    pub installer: Box<dyn Fn(u8) -> io::Result<()> + Send + Sync>,
    /// Whether the page should offer the first ones, once on a computer.
    pub offer_adapters: bool,
}

pub(crate) struct App<E> {
    setup: Setup<E>,
    board: work::Board,
    adapters: adapters::Desk,
    /// Work on phones holds it for reading: Windows disturbs all adapters while it
    /// adds one.
    gate: RwLock<()>,
}

/// Answer requests until the program ends. The listener must belong to
/// 127.0.0.1: whoever has the token can run anything inside the phones.
pub async fn serve<E>(setup: Setup<E>, listener: TcpListener) -> io::Result<()>
where
    E: Engine + Send + Sync + 'static,
{
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(io::Error::other("the API may only listen on 127.0.0.1"));
    }
    axum::serve(listener, router(setup)).await
}

pub fn router<E>(setup: Setup<E>) -> Router
where
    E: Engine + Send + Sync + 'static,
{
    let page = setup.page;
    phones::clear_uploads(&setup.data);
    let (board, adapters) = (work::Board::default(), adapters::Desk::default());
    let app = Arc::new(App { setup, board, adapters, gate: RwLock::new(()) });
    let one = Router::new()
        .route("/copy", post(phones::copy))
        .route("/start", post(phones::start))
        .route("/stop", post(phones::stop))
        .route("/restart", post(phones::restart))
        .route("/reset", post(phones::reset))
        .route("/renew", post(phones::renew))
        .route("/settings", patch(phones::settings))
        .route("/route", put(phones::route).layer(DefaultBodyLimit::max(ROUTE_BYTES)))
        .route("/camera", put(phones::camera).delete(phones::camera_off))
        .route("/install", post(phones::install))
        .route("/shell", post(phones::shell))
        .route("/input", post(phones::input))
        .route("/screen.png", get(phones::screen))
        .route("/log", get(phones::log))
        .route("/live", get(live::live));
    let api = Router::new()
        .route(
            "/v1/profiles",
            get(profiles::list).post(profiles::add).layer(DefaultBodyLimit::max(PROFILE_BYTES)),
        )
        .route("/v1/profiles/{id}", get(profiles::text).delete(profiles::delete))
        .route("/v1/devices", get(profiles::devices))
        .route("/v1/devices/{serial}/collect", post(profiles::collect))
        .route("/v1/images", get(phones::images))
        .route("/v1/host", get(phones::host))
        .route("/v1/adapters", post(adapters::add))
        .route("/v1/proxy/check", post(phones::check_proxy))
        .route("/v1/events", get(work::events))
        .route("/v1/phones", get(phones::list).post(phones::create))
        .route("/v1/phones/{name}", get(phones::phone).delete(phones::delete))
        .nest("/v1/phones/{name}", one)
        .fallback(async || Problem(StatusCode::NOT_FOUND, "no such request".into()))
        .method_not_allowed_fallback(async || {
            Problem(StatusCode::METHOD_NOT_ALLOWED, "this request needs another method".into())
        })
        .layer(middleware::map_response(problems_as_json))
        .layer(middleware::from_fn_with_state(app.clone(), only_with_token))
        .with_state(app);
    match page {
        Some(html) => Router::new().route("/", get(async move || show(html))).merge(api),
        None => api,
    }
}

/// Requests that never reach our own code, too large ones for example, are
/// refused in plain text.
async fn problems_as_json(answer: Response) -> Response {
    let status = answer.status();
    let kind = answer.headers().get(header::CONTENT_TYPE);
    let plain = kind.is_some_and(|kind| kind.as_bytes().starts_with(b"text/plain"));
    if !plain || !(status.is_client_error() || status.is_server_error()) {
        return answer;
    }
    let text = to_bytes(answer.into_body(), 4096).await.unwrap_or_default();
    Problem(status, String::from_utf8_lossy(&text).into_owned()).into_response()
}

async fn only_with_token<E: Engine>(
    State(app): State<Arc<App<E>>>,
    request: Request,
    next: Next,
) -> Response {
    if given(request.headers()).any(|given| token::same(given, &app.setup.token)) {
        return next.run(request).await;
    }
    let text = "send the token from the file api-token as Authorization: Bearer <token>";
    Problem(StatusCode::UNAUTHORIZED, text.to_string()).into_response()
}

/// Browsers cannot send headers of their own with a WebSocket, so there the
/// token comes as a subprotocol.
fn given(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or("");
    let bearer = text(header::AUTHORIZATION).strip_prefix("Bearer ");
    bearer.into_iter().chain(text(header::SEC_WEBSOCKET_PROTOCOL).split(',')).map(str::trim)
}

fn show(html: &'static str) -> Response {
    // The page is one file and talks to nobody but this server.
    let rules = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
                 img-src 'self' blob: data:; connect-src 'self' ws://127.0.0.1:*; \
                 frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CONTENT_SECURITY_POLICY, rules),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (headers, html).into_response()
}
