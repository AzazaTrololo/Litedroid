//! Models to choose from, and real phones to read them from.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use litedroid_engine::Engine;
use litedroid_profiles::Profile;
use serde_json::{Value, json};

use crate::phones::{Answer, Shared, run};
use crate::problem::Problem;

fn shown(profile: &Profile, own: bool) -> Value {
    let Profile { device, screen, .. } = profile;
    json!({
        "id": device.id, "manufacturer": device.manufacturer, "model": device.model,
        "android": device.android, "width": screen.width, "height": screen.height, "own": own,
    })
}

pub(crate) async fn list<E: Engine + Send + Sync + 'static>(State(app): Shared<E>) -> Answer {
    run(&app, |_, manager| {
        let known = manager.shelf().list()?;
        Ok(Json(known.iter().map(|known| shown(&known.profile, known.own)).collect()))
    })
    .await
}

pub(crate) async fn text<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    let text = run(&app, move |_, manager| Ok(manager.shelf().text(&id)?)).await?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response())
}

pub(crate) async fn add<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    text: String,
) -> Answer {
    run(&app, move |_, manager| Ok(Json(shown(&manager.add_profile(&text)?, true)))).await
}

pub(crate) async fn delete<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(id): Path<String>,
) -> Answer {
    run(&app, move |_, manager| {
        manager.shelf().remove(&id)?;
        Ok(Json(json!({ "id": id })))
    })
    .await
}

pub(crate) async fn devices<E: Engine + Send + Sync + 'static>(State(app): Shared<E>) -> Answer {
    run(&app, |_, manager| Ok(Json(json!(manager.devices()?)))).await
}

pub(crate) async fn collect<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(serial): Path<String>,
) -> Answer {
    run(&app, move |_, manager| Ok(Json(shown(&manager.collect(&serial)?, true)))).await
}
