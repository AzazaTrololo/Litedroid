//! The emulator's gRPC interface: battery, position, motion, screen and input.
//!
//! Only the messages in use are declared, following `emulator_controller.proto`
//! that ships with the emulator (Apache-2.0). Field numbers must match it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};

use prost::Message;
use tonic::Status;
use tonic::client::Grpc;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::{Channel, Endpoint};
use tonic_prost::ProstCodec;

use crate::EngineError;
use crate::change::{Battery, Place, Posture};
use crate::screen::{Frame, Touch};

const SERVICE: &str = "/android.emulation.control.EmulatorController/";
const CONNECT: Duration = Duration::from_secs(5);
const ANSWER: Duration = Duration::from_secs(10);
/// How often a watcher of a quiet screen may say that it has left.
const QUIET: Duration = Duration::from_millis(500);
/// The proto promises metres per second, but the phone receives knots.
const KNOTS_PER_MPS: f64 = 1.943_844;
/// `PhysicalModelValue.PhysicalType`
const ROTATION: i32 = 1;
const LIGHT: i32 = 5;
const AMBIENT_MOTION: i32 = 9;

#[derive(Clone, Copy, PartialEq, Message)]
pub struct Empty {}

#[derive(Clone, PartialEq, Message)]
pub struct BatteryState {
    #[prost(bool, tag = "1")]
    pub has_battery: bool,
    #[prost(bool, tag = "2")]
    pub is_present: bool,
    /// 0 none, 1 mains, 2 USB, 3 wireless.
    #[prost(int32, tag = "3")]
    pub charger: i32,
    #[prost(int32, tag = "4")]
    pub charge_level: i32,
    #[prost(int32, tag = "5")]
    pub health: i32,
    /// 1 charging, 2 discharging, 3 not charging, 4 full.
    #[prost(int32, tag = "6")]
    pub status: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct GpsState {
    #[prost(bool, tag = "1")]
    pub passive_update: bool,
    #[prost(double, tag = "2")]
    pub latitude: f64,
    #[prost(double, tag = "3")]
    pub longitude: f64,
    /// Metres per second.
    #[prost(double, tag = "4")]
    pub speed: f64,
    #[prost(double, tag = "5")]
    pub bearing: f64,
    #[prost(double, tag = "6")]
    pub altitude: f64,
    #[prost(int32, tag = "7")]
    pub satellites: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct Values {
    #[prost(float, repeated, tag = "1")]
    pub data: Vec<f32>,
}

/// Used for both `SensorValue` and `PhysicalModelValue`, which share these fields.
#[derive(Clone, PartialEq, Message)]
pub struct Target {
    #[prost(int32, tag = "1")]
    pub target: i32,
    #[prost(int32, tag = "2")]
    pub status: i32,
    #[prost(message, optional, tag = "3")]
    pub value: Option<Values>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Rotation {
    #[prost(int32, tag = "1")]
    pub rotation: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ImageFormat {
    /// 0 PNG, 1 RGBA, 2 RGB.
    #[prost(int32, tag = "1")]
    pub format: i32,
    #[prost(message, optional, tag = "2")]
    pub rotation: Option<Rotation>,
    /// 0 means the full size of the screen.
    #[prost(uint32, tag = "3")]
    pub width: u32,
    #[prost(uint32, tag = "4")]
    pub height: u32,
}

impl ImageFormat {
    /// Raw pixels that fit into a square of this side.
    pub fn rgb(side: u32) -> Self {
        Self { format: 2, rotation: None, width: side, height: side }
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct Image {
    #[prost(message, optional, tag = "1")]
    pub format: Option<ImageFormat>,
    #[prost(bytes = "vec", tag = "4")]
    pub image: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Finger {
    #[prost(int32, tag = "1")]
    pub x: i32,
    #[prost(int32, tag = "2")]
    pub y: i32,
    #[prost(int32, tag = "3")]
    pub identifier: i32,
    #[prost(int32, tag = "4")]
    pub pressure: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct TouchEvent {
    #[prost(message, repeated, tag = "1")]
    pub touches: Vec<Finger>,
}

#[derive(Clone, PartialEq, Message)]
pub struct KeyboardEvent {
    /// 0 down, 1 up, 2 both.
    #[prost(int32, tag = "2")]
    pub event_type: i32,
    #[prost(string, tag = "4")]
    pub key: String,
    #[prost(string, tag = "5")]
    pub text: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ClipData {
    #[prost(string, tag = "1")]
    pub text: String,
}

impl From<Touch> for TouchEvent {
    fn from(Touch { x, y, id, down }: Touch) -> Self {
        let pressure = if down { 512 } else { 0 };
        Self { touches: vec![Finger { x, y, identifier: id, pressure }] }
    }
}

impl KeyboardEvent {
    pub fn press(key: &str) -> Self {
        Self { event_type: 2, key: key.to_string(), text: String::new() }
    }

    pub fn typed(text: &str) -> Self {
        Self { event_type: 2, key: String::new(), text: text.to_string() }
    }
}

impl Image {
    /// `None` while the screen has nothing to show.
    pub fn into_frame(self) -> Option<Frame> {
        let format = self.format?;
        let (width, height) = (format.width, format.height);
        let size = (width as usize).checked_mul(height as usize)?.checked_mul(3)?;
        if size == 0 || self.image.len() != size {
            return None;
        }
        let rotation = format.rotation.map_or(0, |r| r.rotation.rem_euclid(4) as u8);
        Some(Frame { width, height, rotation, pixels: self.image })
    }
}

#[derive(Clone)]
pub struct Control {
    grpc: Grpc<Channel>,
    token: MetadataValue<Ascii>,
}

impl Control {
    pub async fn connect(port: u16, token: &str) -> Result<Self, Status> {
        let bad = |error: String| Status::unavailable(error);
        let channel = Endpoint::from_shared(format!("http://127.0.0.1:{port}"))
            .map_err(|e| bad(e.to_string()))?
            .connect_timeout(CONNECT)
            .connect()
            .await
            .map_err(|e| bad(e.to_string()))?;
        // A full-size raw frame is far above the 4 MB default.
        let grpc = Grpc::new(channel).max_decoding_message_size(64 << 20);
        let mut token: MetadataValue<Ascii> = format!("Bearer {token}")
            .parse()
            .map_err(|_| Status::unauthenticated("the emulator's token is unreadable"))?;
        token.set_sensitive(true);
        Ok(Self { grpc, token })
    }

    pub async fn call<Q, A>(&mut self, method: &'static str, message: Q) -> Result<A, Status>
    where
        Q: Message + 'static,
        A: Message + Default + 'static,
    {
        let request = self.request(message);
        self.ready().await?;
        let codec = ProstCodec::<Q, A>::default();
        Ok(self.grpc.unary(request, path(method), codec).await?.into_inner())
    }

    pub async fn stream<Q, A>(
        &mut self,
        method: &'static str,
        message: Q,
    ) -> Result<tonic::Streaming<A>, Status>
    where
        Q: Message + 'static,
        A: Message + Default + 'static,
    {
        let request = self.request(message);
        self.ready().await?;
        let codec = ProstCodec::<Q, A>::default();
        Ok(self.grpc.server_streaming(request, path(method), codec).await?.into_inner())
    }

    fn request<Q>(&self, message: Q) -> tonic::Request<Q> {
        let mut request = tonic::Request::new(message);
        request.metadata_mut().insert("authorization", self.token.clone());
        request
    }

    async fn ready(&mut self) -> Result<(), Status> {
        self.grpc.ready().await.map_err(|e| Status::unavailable(e.to_string()))
    }
}

fn path(method: &'static str) -> PathAndQuery {
    // Both parts are constants of this crate made of valid path characters.
    PathAndQuery::try_from(format!("{SERVICE}{method}"))
        .unwrap_or_else(|_| PathAndQuery::from_static("/"))
}

#[derive(Clone, PartialEq, Message)]
pub struct Environment {
    #[prost(map = "string, string", tag = "1")]
    pub environment: HashMap<String, String>,
}

impl Environment {
    pub fn scene(mode: String) -> Self {
        let pairs = [("version".to_string(), "1".to_string()), ("scene.mode".to_string(), mode)];
        Self { environment: pairs.into() }
    }
}

impl From<Battery> for BatteryState {
    fn from(Battery { level, charging }: Battery) -> Self {
        let status = match (charging, level) {
            (true, 100) => 4,
            (true, _) => 1,
            (false, _) => 2,
        };
        Self {
            has_battery: true,
            is_present: true,
            charger: if charging { 2 } else { 0 },
            charge_level: i32::from(level),
            health: 0,
            status,
        }
    }
}

impl From<Place> for GpsState {
    fn from(place: Place) -> Self {
        Self {
            // The engine then repeats the point every second by itself.
            passive_update: true,
            latitude: place.latitude,
            longitude: place.longitude,
            speed: place.speed * KNOTS_PER_MPS,
            bearing: place.bearing,
            altitude: place.altitude,
            satellites: 11,
        }
    }
}

fn model(target: i32, data: Vec<f32>) -> Target {
    Target { target, status: 0, value: Some(Values { data }) }
}

pub fn light(lux: f32) -> Target {
    model(LIGHT, vec![lux])
}

pub fn physical_models(posture: &Posture) -> [Target; 2] {
    let Posture { pitch, yaw, roll, tremor } = *posture;
    [model(ROTATION, vec![pitch, yaw, roll]), model(AMBIENT_MOTION, vec![tremor])]
}

/// A control connection together with the runtime that drives it.
pub struct Link {
    /// Always there until the drop.
    runtime: Option<tokio::runtime::Runtime>,
    control: Control,
}

impl Link {
    pub fn open(port: u16) -> Result<Self, EngineError> {
        let failed = |problem: String| EngineError::Control(problem);
        let folder = discovery_folder().ok_or_else(|| failed("LOCALAPPDATA is not set".into()))?;
        let (grpc, token) = discovered(&folder, port).ok_or_else(|| {
            failed(format!("emulator-{port} offers no control port; start it again with litedroid"))
        })?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| failed(e.to_string()))?;
        let control = runtime
            .block_on(Control::connect(grpc, &token))
            .map_err(|status| failed(status.message().to_string()))?;
        Ok(Self { runtime: Some(runtime), control })
    }

    pub fn send<Q>(&mut self, method: &'static str, message: Q) -> Result<(), EngineError>
    where
        Q: Message + 'static,
    {
        self.ask::<Q, Empty>(method, message).map(|_| ())
    }

    pub fn ask<Q, A>(&mut self, method: &'static str, message: Q) -> Result<A, EngineError>
    where
        Q: Message + 'static,
        A: Message + Default + 'static,
    {
        let failed = |problem: String| EngineError::Control(format!("{method}: {problem}"));
        let call = self.control.call::<Q, A>(method, message);
        let runtime = self.runtime.as_ref().expect("the runtime lives as long as the link");
        match runtime.block_on(async { tokio::time::timeout(ANSWER, call).await }) {
            Err(_) => Err(no_answer()),
            Ok(Err(status)) => Err(failed(status.message().to_string())),
            Ok(Ok(answer)) => Ok(answer),
        }
    }

    /// Hand over every new picture until `each` returns false. It is also
    /// called with `None` from time to time while the screen does not change.
    pub fn watch(
        &mut self,
        side: u32,
        each: &mut dyn FnMut(Option<Frame>) -> bool,
    ) -> Result<(), EngineError> {
        let failed = |status: Status| EngineError::Control(status.message().to_string());
        let format = ImageFormat::rgb(side);
        let runtime = self.runtime.as_ref().expect("the runtime lives as long as the link");
        runtime.block_on(async {
            let stream = self.control.stream::<_, Image>("streamScreenshot", format);
            let mut pictures = tokio::time::timeout(ANSWER, stream)
                .await
                .map_err(|_| no_answer())?
                .map_err(failed)?;
            loop {
                let next = tokio::time::timeout(QUIET, pictures.message()).await;
                let frame = match next {
                    Err(_) => None,
                    Ok(Ok(Some(image))) => image.into_frame(),
                    Ok(Ok(None)) => return Ok(()),
                    Ok(Err(status)) => return Err(failed(status)),
                };
                if !each(frame) {
                    return Ok(());
                }
            }
        })
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // An ordinary drop waits, which is a panic inside another runtime.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn no_answer() -> EngineError {
    EngineError::TimedOut { program: "the phone".to_string(), seconds: ANSWER.as_secs() }
}

/// Where running emulators describe how to reach them.
fn discovery_folder() -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("Temp").join("avd").join("running"))
}

/// gRPC port and token of the emulator with this console port.
pub fn discovered(folder: &Path, port: u16) -> Option<(u16, String)> {
    let mut files: Vec<_> = fs::read_dir(folder).ok()?.flatten().collect();
    // Files of crashed emulators stay behind, so the newest one counts.
    files.sort_by_key(|file| std::cmp::Reverse(file.metadata().and_then(|m| m.modified()).ok()));
    files.into_iter().find_map(|file| {
        let text = fs::read_to_string(file.path()).ok()?;
        let value = |key: &str| {
            text.lines().find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
        };
        if value("port.serial")? != port.to_string() {
            return None;
        }
        Some((value("grpc.port")?.parse().ok()?, value("grpc.token")?.to_string()))
    })
}
