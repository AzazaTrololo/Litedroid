//! The screen of a phone and the fingers on it, over one WebSocket.

use std::collections::HashMap;
use std::sync::{Arc, mpsc};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use litedroid_core::{Frame, Input, Touch};
use litedroid_engine::Engine;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;

use crate::phones::{Asked, Shared};
use crate::problem::Problem;
use crate::{App, PROTOCOL};

#[derive(Deserialize)]
pub(crate) struct Size {
    #[serde(default = "small")]
    size: u32,
}

fn small() -> u32 {
    960
}

pub(crate) async fn live<E: Engine + Send + Sync + 'static>(
    State(app): Shared<E>,
    Path(name): Path<String>,
    size: Asked<Size>,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Result<Response, Problem> {
    let Query(Size { size }) = size.map_err(Problem::bad)?;
    let upgrade = upgrade.map_err(Problem::bad)?;
    let size = size.clamp(160, 4096);
    Ok(upgrade.protocols([PROTOCOL]).on_upgrade(move |socket| show(app, name, size, socket)))
}

async fn show<E: Engine + Send + Sync + 'static>(
    app: Arc<App<E>>,
    name: String,
    size: u32,
    socket: WebSocket,
) {
    // Keeps only the newest picture, so a slow viewer skips the ones between.
    let (pictures, mut newest) = watch::channel(None);
    let (problems, mut trouble) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (inputs, waiting) = mpsc::channel::<Input>();

    let (eye, phone, tell) = (app.clone(), name.clone(), problems.clone());
    let complain = problems.clone();
    tokio::task::spawn_blocking(move || {
        let mut each = |frame: Option<Frame>| {
            if let Some(frame) = frame {
                pictures.send_replace(Some(message(&frame)));
            }
            !pictures.is_closed()
        };
        if let Err(error) = eye.setup.manager.watch(&phone, size, &mut each) {
            let _ = tell.send(error.to_string());
        }
    });
    // One thread for all input: a finger must not go up before it went down.
    tokio::task::spawn_blocking(move || {
        let mut fingers = HashMap::new();
        let pass_on = |input: &Input| {
            if let Err(error) = app.setup.manager.input(&name, input) {
                let _ = problems.send(error.to_string());
            }
        };
        let mut next = None;
        while let Some(mut input) = next.take().or_else(|| waiting.recv().ok()) {
            // Letters outside ASCII are slow to enter one by one.
            while let Input::Text(text) = &mut input {
                match waiting.try_recv() {
                    Ok(Input::Text(more)) => text.push_str(&more),
                    other => {
                        next = other.ok();
                        break;
                    }
                }
            }
            if let Input::Touch(touch) = input {
                fingers.insert(touch.id, touch);
            }
            pass_on(&input);
        }
        // The viewer has gone, so its fingers have too.
        for touch in fingers.into_values().filter(|touch| touch.down) {
            pass_on(&Input::Touch(Touch { down: false, ..touch }));
        }
    });

    // Each direction on its own: a viewer that is slow to take pictures must
    // still be able to touch the phone.
    let (mut sender, mut receiver) = socket.split();
    let receive = async move {
        while let Some(Ok(message)) = receiver.next().await {
            match message {
                Message::Text(text) => match serde_json::from_str(&text) {
                    Ok(input) => drop(inputs.send(input)),
                    Err(error) => drop(complain.send(error.to_string())),
                },
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    let send = async move {
        loop {
            let message = tokio::select! {
                changed = newest.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    newest.borrow_and_update().clone().map(Message::Binary)
                }
                Some(text) = trouble.recv() => Some(problem(&text)),
            };
            if let Some(message) = message
                && sender.send(message).await.is_err()
            {
                return;
            }
        }
        // The phone has closed. Say why, if it is known.
        while let Ok(text) = trouble.try_recv() {
            let _ = sender.send(problem(&text)).await;
        }
        let _ = sender.send(Message::Close(None)).await;
    };
    tokio::select! {
        () = receive => {}
        () = send => {}
    }
}

fn problem(text: &str) -> Message {
    Message::Text(json!({ "error": text }).to_string().into())
}

/// Width and height as u16, quarter turns, three zeros, then the pixels.
fn message(frame: &Frame) -> axum::body::Bytes {
    let mut bytes = Vec::with_capacity(8 + frame.pixels.len());
    bytes.extend((frame.width as u16).to_le_bytes());
    bytes.extend((frame.height as u16).to_le_bytes());
    bytes.extend([frame.rotation, 0, 0, 0]);
    bytes.extend(&frame.pixels);
    bytes.into()
}
