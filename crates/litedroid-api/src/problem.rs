//! Failures as HTTP answers.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use litedroid_core::{CoreError, ProxyError};
use litedroid_engine::EngineError;
use serde_json::json;

pub struct Problem(pub StatusCode, pub String);

impl Problem {
    pub fn bad(text: impl ToString) -> Self {
        Self(StatusCode::BAD_REQUEST, text.to_string())
    }

    pub fn broken() -> Self {
        Self::inside("litedroid failed while doing this")
    }

    pub fn inside(text: impl ToString) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, text.to_string())
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<CoreError> for Problem {
    fn from(error: CoreError) -> Self {
        let code = match &error {
            CoreError::Unknown(_) | CoreError::UnknownProfile(_) | CoreError::UnknownDevice(_) => {
                StatusCode::NOT_FOUND
            }
            CoreError::BadName(_)
            | CoreError::NotForThisPhone { .. }
            | CoreError::BadRam(_)
            | CoreError::BadCores(_)
            | CoreError::BadRoute(_)
            | CoreError::BadProfileId(_)
            | CoreError::Profile(_)
            | CoreError::Proxy(ProxyError::Address(_))
            | CoreError::Engine(EngineError::Refused(_)) => StatusCode::BAD_REQUEST,
            CoreError::Exists(_)
            | CoreError::AlreadyRunning { .. }
            | CoreError::NotRunning(_)
            | CoreError::Busy(_)
            | CoreError::Unready(_)
            | CoreError::BuiltinProfile(_)
            | CoreError::Unauthorized(_)
            | CoreError::Offline(_)
            | CoreError::Image(_)
            | CoreError::LowDisk { .. }
            | CoreError::LowRam { .. }
            | CoreError::NoAdapters
            | CoreError::NoFreeAdapter(_)
            | CoreError::NoPlace
            | CoreError::NoProxy
            | CoreError::Follows
            | CoreError::NoPort => StatusCode::CONFLICT,
            CoreError::Proxy(_) => StatusCode::BAD_GATEWAY,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(code, error.to_string())
    }
}
