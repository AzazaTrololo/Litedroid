//! What can be changed on a running phone, in words that do not depend on the engine.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{EngineError, gpu};

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Battery(Battery),
    Place(Place),
    Posture(Posture),
    /// What the cameras see; `None` is the engine's own scene.
    Picture(Option<PathBuf>),
    Network(Network),
    /// BCP 47 tag like `uk-UA`.
    Language(String),
    /// Name from the time zone database like `Europe/Kyiv`.
    Timezone(String),
    Look(Look),
    /// Mobile data settings for the operator with this MCC and MNC, unless
    /// Android already knows them.
    AccessPoint(String),
    /// Switch off Google's helpers that only cost memory, disk and traffic.
    Quiet,
    /// Switch NFC on, as it is on a new phone. Android remembers it.
    Nfc,
    /// Keep Google's apps from downloading in the background, for a network
    /// that costs money. Every app sees that the network does. `false` takes
    /// back only this.
    Sparing(bool),
    /// Forget the identifiers Android and Google's services gave to this phone,
    /// so that they give new ones. The value is the new `android_id` of Android
    /// itself, 16 hexadecimal digits; apps get theirs derived from other keys.
    Renew(String),
    /// Whether apps can become root with `su`. Works at once, both ways.
    Root(bool),
    /// What apps and sites get to know about the graphics card. Apps that run
    /// already keep what they have seen.
    Gpu(Gpu),
    /// Make up for what the engine itself does badly.
    Mend,
    /// Use the whole disk, see `Engine::furnish`, but leave apps at most so many
    /// megabytes of it. A file nobody sees takes the rest.
    Storage(u64),
    /// What the light sensor sees, in lux.
    Light(f32),
}

/// The texts a driver of OpenGL ES tells apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub vendor: String,
    pub renderer: String,
    /// The number in it is replaced with what the engine can really do.
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Battery {
    pub level: u8,
    pub charging: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub altitude: f64,
    /// Metres per second.
    #[serde(default)]
    pub speed: f64,
    /// Degrees clockwise from north.
    #[serde(default)]
    pub bearing: f64,
}

/// How the phone is held. Angles in degrees; zero is upright.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Posture {
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
    /// Size of the hand tremor in metres.
    pub tremor: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Network {
    #[serde(rename = "wifi")]
    Wifi,
    #[serde(rename = "5g")]
    FiveG,
    #[serde(rename = "lte")]
    Lte,
    #[serde(rename = "3g")]
    ThreeG,
    #[serde(rename = "none")]
    Offline,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    pub emulation: Option<String>,
    pub cutout: Option<String>,
}

impl Change {
    /// Refuse values Android could not have or that would break a command.
    pub fn check(&self) -> Result<(), EngineError> {
        let require = |good: bool, problem: &str| {
            if good { Ok(()) } else { Err(EngineError::Refused(problem.to_string())) }
        };
        let only = |text: &str, extra: &str| {
            !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
        };
        match self {
            Self::Battery(battery) => {
                require(battery.level <= 100, "battery level must be between 0 and 100")
            }
            Self::Place(place) => {
                let Place { latitude, longitude, altitude, speed, bearing } = *place;
                require((-90.0..=90.0).contains(&latitude), "latitude must be between -90 and 90")?;
                let good = (-180.0..=180.0).contains(&longitude);
                require(good, "longitude must be between -180 and 180")?;
                let good = (-500.0..=20_000.0).contains(&altitude);
                require(good, "altitude must be between -500 and 20000 m")?;
                require((0.0..=350.0).contains(&speed), "speed must be between 0 and 350 m/s")?;
                require((0.0..=360.0).contains(&bearing), "bearing must be between 0 and 360")
            }
            Self::Posture(Posture { pitch, yaw, roll, tremor }) => {
                let finite = [pitch, yaw, roll, tremor].iter().all(|v| v.is_finite());
                require(finite, "posture must be made of ordinary numbers")
            }
            Self::Picture(picture) => {
                let good = picture.as_ref().is_none_or(|p| scene_mode(p).is_some());
                require(good, "the camera takes jpg, png, mp4, webm, mkv or mov files")
            }
            Self::Network(_)
            | Self::Quiet
            | Self::Nfc
            | Self::Sparing(_)
            | Self::Root(_)
            | Self::Mend
            | Self::Storage(_) => Ok(()),
            Self::Light(lux) => {
                let good = (0.0..=100_000.0).contains(lux);
                require(good, "light must be between 0 and 100000 lux")
            }
            Self::Gpu(gpu) => gpu.check(),
            Self::Language(tag) => require(only(tag, "-"), "a language looks like uk-UA or en-US"),
            Self::Timezone(zone) => {
                require(only(zone, "/_-+"), "a time zone looks like Europe/Kyiv")
            }
            Self::AccessPoint(numeric) => {
                let digits = numeric.chars().all(|c| c.is_ascii_digit());
                require(digits && matches!(numeric.len(), 5 | 6), "MCC and MNC are 5 or 6 digits")
            }
            Self::Renew(id) => {
                let hex = id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
                require(hex && id.len() == 16, "an android_id is 16 hexadecimal digits")
            }
            Self::Look(look) => {
                let good = look.emulation.as_ref().is_none_or(|v| only(v, "_"))
                    && look.cutout.as_ref().is_none_or(|v| only(v, " ,.-@_"));
                require(good, "the screen look contains characters that are not allowed")
            }
        }
    }
}

impl Gpu {
    fn check(&self) -> Result<(), EngineError> {
        let texts = [Some(&self.vendor), Some(&self.renderer), self.version.as_ref()];
        let good = texts.into_iter().flatten().all(|text| {
            (1..gpu::LONGEST).contains(&text.len())
                && text.chars().all(|c| c == ' ' || c.is_ascii_graphic())
        });
        if !good {
            let problem = "names of a graphics card are up to 127 plain Latin characters";
            return Err(EngineError::Refused(problem.into()));
        }
        let number = |text: &String| {
            let number = text.strip_prefix(gpu::ES).unwrap_or_default().as_bytes();
            matches!(number, [b'0'..=b'9', b'.', b'0'..=b'9', ..])
        };
        if self.version.as_ref().is_none_or(number) {
            return Ok(());
        }
        Err(EngineError::Refused("a graphics version begins like OpenGL ES 3.2".into()))
    }
}

/// The engine's name for a camera source made from this file.
pub(crate) fn scene_mode(picture: &std::path::Path) -> Option<String> {
    let extension = picture.extension()?.to_str()?.to_ascii_lowercase();
    let kind = match extension.as_str() {
        "jpg" | "jpeg" | "png" => "imagefile",
        "mp4" | "webm" | "mkv" | "mov" => "videofile",
        _ => return None,
    };
    Some(format!("{kind}:{}", picture.display().to_string().replace('\\', "/")))
}
