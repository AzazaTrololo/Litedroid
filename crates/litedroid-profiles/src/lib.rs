//! Device profiles: what an app should see as its phone.

pub mod collect;
pub mod report;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("profile is not valid TOML: {0}")]
    Syntax(#[from] toml::de::Error),
    #[error("profile cannot be written down: {0}")]
    Writing(#[from] toml::ser::Error),
    #[error("this is not a report of Chek VM: {0}")]
    Report(#[from] serde_json::Error),
    #[error("this report comes from an emulator, not from a real phone")]
    Emulator,
    #[error("the phone did not tell its {0}")]
    Missing(&'static str),
    #[error("profile field `{field}` {problem}")]
    Field { field: &'static str, problem: &'static str },
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub device: Device,
    pub screen: Screen,
    // What follows is optional: the phone then keeps Android's defaults.
    #[serde(default)]
    pub hardware: Option<Hardware>,
    #[serde(default)]
    pub gpu: Option<Gpu>,
    #[serde(default)]
    pub battery: Option<Battery>,
    #[serde(default)]
    pub sim: Option<Sim>,
    #[serde(default)]
    pub network: Option<Network>,
    #[serde(default)]
    pub locale: Option<Locale>,
    /// Those the real phone has; see `TYPICAL_SENSORS` for a profile without.
    #[serde(default)]
    pub sensors: Vec<Sensor>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id: String,
    pub manufacturer: String,
    pub brand: String,
    /// Marketing name shown to apps as `Build.MODEL`.
    pub model: String,
    /// `Build.PRODUCT`.
    pub name: String,
    /// `Build.DEVICE`.
    pub device: String,
    #[serde(default)]
    pub board: Option<String>,
    #[serde(default)]
    pub soc_manufacturer: Option<String>,
    #[serde(default)]
    pub soc_model: Option<String>,
    /// `ro.board.platform`.
    #[serde(default)]
    pub platform: Option<String>,
    /// `Build.BOOTLOADER`.
    #[serde(default)]
    pub bootloader: Option<String>,
    /// `Build.getRadioVersion()`.
    #[serde(default)]
    pub radio: Option<String>,
    /// Android versions this phone really received.
    pub android: Vec<u32>,
    /// Where the values come from.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub density: u32,
    /// Dots per inch of the glass itself, `DisplayMetrics.xdpi`. `density` only
    /// says how large Android draws.
    #[serde(default)]
    pub dpi: Option<u32>,
    #[serde(default)]
    pub refresh_hz: Option<u32>,
    /// Name of the look Google ships in the image for its own phones, like `pixel_8`.
    #[serde(default)]
    pub emulation: Option<String>,
    /// Camera cutout as an SVG path in pixels, for phones without a ready look.
    #[serde(default)]
    pub cutout: Option<String>,
    /// Round corners in pixels, for the same phones.
    #[serde(default)]
    pub corner_radius: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hardware {
    /// Memory of the real phone; the virtual one usually gets less.
    pub ram_mb: u32,
    /// The size its storage is sold with. Apps see it, though the virtual phone
    /// may really use only a part.
    #[serde(default)]
    pub storage_gb: Option<u32>,
    /// The fastest its processor runs.
    #[serde(default)]
    pub cpu_mhz: Option<u32>,
}

/// Sizes phones are sold with.
pub const STORAGE_GB: [u32; 6] = [32, 64, 128, 256, 512, 1024];
/// For a profile that does not tell.
const USUAL_STORAGE_GB: u32 = 256;
const USUAL_BATTERY_MAH: u32 = 5000;
/// Phones with 8 GB, which lose some of it to the hardware, give one app this.
const LARGE_FROM_MB: u32 = 6000;
const LARGE_HEAP_MB: u32 = 512;

/// Kinds of sensors a phone may have.
pub const SENSORS: [&str; 10] = [
    "accelerometer",
    "accelerometer-uncalibrated",
    "gyroscope",
    "gyroscope-uncalibrated",
    "magnetometer",
    "magnetometer-uncalibrated",
    "orientation",
    "proximity",
    "light",
    "barometer",
];

/// For a profile that names none: parts found in many phones.
const TYPICAL_SENSORS: [(&str, &str, &str); 9] = [
    ("accelerometer", "LSM6DSO Accelerometer", "STMicro"),
    ("accelerometer-uncalibrated", "LSM6DSO Accelerometer-Uncalibrated", "STMicro"),
    ("gyroscope", "LSM6DSO Gyroscope", "STMicro"),
    ("gyroscope-uncalibrated", "LSM6DSO Gyroscope-Uncalibrated", "STMicro"),
    ("magnetometer", "AK09918 Magnetometer", "AKM"),
    ("magnetometer-uncalibrated", "AK09918 Magnetometer-Uncalibrated", "AKM"),
    ("orientation", "Orientation Sensor", "AOSP"),
    ("proximity", "STK3A5X Proximity Sensor", "Sensortek"),
    ("light", "STK3A5X Ambient Light Sensor", "Sensortek"),
];

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Sensor {
    /// One of `SENSORS`.
    #[serde(rename = "type")]
    pub kind: String,
    /// `Sensor.getName()`.
    pub name: String,
    /// `Sensor.getVendor()`.
    pub vendor: String,
    /// `Sensor.getMaximumRange()`.
    #[serde(default)]
    pub range: Option<f32>,
    /// `Sensor.getResolution()`.
    #[serde(default)]
    pub resolution: Option<f32>,
    /// `Sensor.getMinDelay()`, in millionths of a second.
    #[serde(default)]
    pub min_delay_us: Option<u32>,
}

impl Sensor {
    fn validate(&self) -> Result<(), ProfileError> {
        let known = SENSORS.contains(&self.kind.as_str());
        require(known, "type", "is not a kind of sensor litedroid knows")?;
        let fits = |text: &String| {
            (1..64).contains(&text.len()) && text.chars().all(|c| c == ' ' || c.is_ascii_graphic())
        };
        let problem = "of a sensor must be 1 to 63 plain Latin characters";
        require(fits(&self.name), "name", problem)?;
        require(fits(&self.vendor), "vendor", problem)?;
        let good = |value: Option<f32>| value.is_none_or(|value| value.is_finite() && value > 0.0);
        require(good(self.range), "range", "must be above 0")?;
        require(good(self.resolution), "resolution", "must be above 0")?;
        // Faster than this the engine tells nothing new.
        let delay = self.min_delay_us.unwrap_or(10_000);
        require((5000..=1_000_000).contains(&delay), "min_delay_us", "must be 5000 to 1000000")
    }
}

/// What the driver of the graphics card tells apps and sites (OpenGL ES).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gpu {
    pub vendor: String,
    pub renderer: String,
    /// Like `OpenGL ES 3.2 v1.r32p1`; leave it out if it is not known.
    #[serde(default)]
    pub version: Option<String>,
}

impl Gpu {
    fn validate(&self) -> Result<(), ProfileError> {
        // They are written into a library with room for this much.
        let fits = |text: &String| {
            (1..128).contains(&text.len()) && text.chars().all(|c| c == ' ' || c.is_ascii_graphic())
        };
        let problem = "must be 1 to 127 plain Latin characters";
        require(fits(&self.vendor), "vendor", problem)?;
        require(fits(&self.renderer), "renderer", problem)?;
        let number = |text: &String| {
            let rest = text.strip_prefix("OpenGL ES 3.")?;
            rest.starts_with(|c: char| c.is_ascii_digit()).then_some(())
        };
        let good = self.version.as_ref().is_none_or(|text| fits(text) && number(text).is_some());
        require(good, "version", "must begin like OpenGL ES 3.2")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Battery {
    /// The level it always has. Without one it runs down slowly by itself.
    #[serde(default)]
    pub level: Option<u8>,
    #[serde(default)]
    pub charging: bool,
    #[serde(default)]
    pub capacity_mah: Option<u32>,
}

impl Battery {
    fn validate(&self) -> Result<(), ProfileError> {
        let level = self.level.unwrap_or(0);
        require(level <= 100, "level", "must be between 0 and 100")?;
        let capacity = self.capacity_mah.unwrap_or(USUAL_BATTERY_MAH);
        let good = (500..=20_000).contains(&capacity);
        require(good, "capacity_mah", "must be between 500 and 20000")
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Sim {
    pub operator: String,
    /// Country and network code (MCC and MNC) together, like `25503`.
    pub numeric: String,
    #[serde(default)]
    pub number: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    #[serde(rename = "type")]
    pub kind: NetworkType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum NetworkType {
    #[serde(rename = "wifi")]
    Wifi,
    #[serde(rename = "5g")]
    FiveG,
    #[serde(rename = "lte")]
    Lte,
    #[serde(rename = "3g")]
    ThreeG,
    #[serde(rename = "none")]
    None,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Locale {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
}

impl Profile {
    pub fn parse(text: &str) -> Result<Self, ProfileError> {
        let profile: Self = toml::from_str(text)?;
        profile.validate()?;
        Ok(profile)
    }

    pub fn to_toml(&self) -> Result<String, ProfileError> {
        Ok(toml::to_string(self)?)
    }

    /// A newer version than the phone ever had is useful for a test, an older
    /// one never existed for it.
    pub fn supports(&self, android: u32) -> bool {
        self.device.android.iter().min().is_some_and(|first| android >= *first)
    }

    /// The same phone with this number on its SIM card. Without a card of its
    /// own it keeps the operator of Google's image.
    pub fn with_number(mut self, number: &str) -> Result<Self, ProfileError> {
        // People write numbers like +38 (067) 123-45-67.
        let number = number.replace([' ', '-', '(', ')'], "");
        let stock = || Sim { operator: "T-Mobile".into(), numeric: "310260".into(), number: None };
        self.sim.get_or_insert_with(stock).number = Some(number);
        self.validate()?;
        Ok(self)
    }

    pub fn storage_gb(&self) -> u32 {
        self.hardware.as_ref().and_then(|h| h.storage_gb).unwrap_or(USUAL_STORAGE_GB)
    }

    pub fn battery_mah(&self) -> u32 {
        self.battery.as_ref().and_then(|b| b.capacity_mah).unwrap_or(USUAL_BATTERY_MAH)
    }

    /// With what a newer description of the same model knows about its hardware
    /// and this one does not.
    #[must_use]
    pub fn completed_by(mut self, newer: &Self) -> Self {
        if self.sensors.is_empty() {
            self.sensors.clone_from(&newer.sensors);
        }
        for sensor in &mut self.sensors {
            let same = |other: &&Sensor| other.kind == sensor.kind && other.name == sensor.name;
            if let Some(newer) = newer.sensors.iter().find(same) {
                sensor.range = sensor.range.or(newer.range);
                sensor.resolution = sensor.resolution.or(newer.resolution);
                sensor.min_delay_us = sensor.min_delay_us.or(newer.min_delay_us);
            }
        }
        let known = |own: &mut Option<String>, newer: &Option<String>| {
            *own = own.take().or_else(|| newer.clone());
        };
        known(&mut self.device.platform, &newer.device.platform);
        known(&mut self.device.bootloader, &newer.device.bootloader);
        known(&mut self.device.radio, &newer.device.radio);
        self.screen.corner_radius = self.screen.corner_radius.or(newer.screen.corner_radius);
        self.screen.dpi = self.screen.dpi.or(newer.screen.dpi);
        self.screen.refresh_hz = self.screen.refresh_hz.or(newer.screen.refresh_hz);
        match (&mut self.hardware, &newer.hardware) {
            (Some(own), Some(newer)) => {
                own.storage_gb = own.storage_gb.or(newer.storage_gb);
                own.cpu_mhz = own.cpu_mhz.or(newer.cpu_mhz);
            }
            (own, newer) => *own = own.take().or_else(|| newer.clone()),
        }
        self.gpu = self.gpu.take().or_else(|| newer.gpu.clone());
        if let Some(capacity) = newer.battery.as_ref().and_then(|battery| battery.capacity_mah) {
            self.battery.get_or_insert_default().capacity_mah.get_or_insert(capacity);
        }
        self
    }

    /// How much memory one app may use at most if it asks for a lot. Not known
    /// for small phones.
    pub fn large_heap_mb(&self) -> Option<u32> {
        let large = self.hardware.as_ref().is_some_and(|h| h.ram_mb >= LARGE_FROM_MB);
        large.then_some(LARGE_HEAP_MB)
    }

    pub fn sensors(&self) -> Vec<Sensor> {
        if !self.sensors.is_empty() {
            return self.sensors.clone();
        }
        let own = |(kind, name, vendor): (&str, &str, &str)| Sensor {
            kind: kind.to_string(),
            name: name.to_string(),
            vendor: vendor.to_string(),
            ..Sensor::default()
        };
        TYPICAL_SENSORS.map(own).to_vec()
    }

    /// Whether the real phone had this version.
    pub fn had(&self, android: u32) -> bool {
        self.device.android.contains(&android)
    }

    fn validate(&self) -> Result<(), ProfileError> {
        let Device { id, manufacturer, brand, model, name, device, android, source, .. } =
            &self.device;
        let slug = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        require(!id.is_empty() && id.chars().all(slug), "id", "may only contain a-z, 0-9 and -")?;
        for (field, value) in [
            ("manufacturer", manufacturer),
            ("brand", brand),
            ("model", model),
            ("name", name),
            ("device", device),
            ("source", source),
        ] {
            single_line(field, value)?;
        }
        for (field, value) in [
            ("board", &self.device.board),
            ("soc_manufacturer", &self.device.soc_manufacturer),
            ("soc_model", &self.device.soc_model),
        ] {
            value.iter().try_for_each(|value| single_line(field, value))?;
        }
        for (field, value) in [
            ("platform", &self.device.platform),
            ("bootloader", &self.device.bootloader),
            ("radio", &self.device.radio),
        ] {
            only(value, field, |c| c.is_ascii_alphanumeric() || "._,-".contains(c))?;
            let length = value.as_ref().map_or(0, String::len);
            require(length < 92, field, "must be at most 91 characters")?;
        }
        // These three become brand/name/device:... in the build fingerprint.
        for (field, value) in [("brand", brand), ("name", name), ("device", device)] {
            let separator = |c: char| matches!(c, '/' | ':') || c.is_whitespace();
            require(!value.contains(separator), field, "must not contain spaces, / or :")?;
        }
        require(!android.is_empty(), "android", "must list at least one version")?;
        let screen = &self.screen;
        let size = 320..=8000;
        require(size.contains(&screen.width), "width", "must be between 320 and 8000")?;
        require(size.contains(&screen.height), "height", "must be between 320 and 8000")?;
        require((72..=1000).contains(&screen.density), "density", "must be between 72 and 1000")?;
        let dpi = screen.dpi.unwrap_or(screen.density);
        require((72..=1000).contains(&dpi), "dpi", "must be between 72 and 1000")?;
        let hz = screen.refresh_hz.unwrap_or(60);
        require((30..=240).contains(&hz), "refresh_hz", "must be between 30 and 240")?;
        only(&screen.emulation, "emulation", |c| c.is_ascii_alphanumeric() || c == '_')?;
        only(&screen.cutout, "cutout", drawable)?;
        let radius = screen.corner_radius.unwrap_or(0);
        require(radius <= 400, "corner_radius", "must be at most 400")?;
        let storage = self.hardware.as_ref().and_then(|hardware| hardware.storage_gb);
        let sold = storage.is_none_or(|size| STORAGE_GB.contains(&size));
        require(sold, "storage_gb", "must be 32, 64, 128, 256, 512 or 1024")?;
        let speed = self.hardware.as_ref().and_then(|hardware| hardware.cpu_mhz);
        let good = speed.is_none_or(|speed| (300..=10_000).contains(&speed));
        require(good, "cpu_mhz", "must be between 300 and 10000")?;
        self.sensors.iter().try_for_each(Sensor::validate)?;
        self.validate_state()
    }

    fn validate_state(&self) -> Result<(), ProfileError> {
        if let Some(gpu) = &self.gpu {
            gpu.validate()?;
        }
        if let Some(battery) = &self.battery {
            battery.validate()?;
        }
        if let Some(sim) = &self.sim {
            single_line("operator", &sim.operator)?;
            // The name ends up inside an XML file.
            let markup = |c: char| "<>&=\"'".contains(c);
            require(
                !sim.operator.contains(markup),
                "operator",
                "must not contain < > & = or quotes",
            )?;
            let digits = sim.numeric.chars().all(|c| c.is_ascii_digit());
            let length = matches!(sim.numeric.len(), 5 | 6);
            require(digits && length, "numeric", "must be the 5 or 6 digits of MCC and MNC")?;
            if let Some(number) = &sim.number {
                let digits = number.strip_prefix('+').unwrap_or(number);
                let good =
                    (3..=15).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit());
                require(good, "number", "must be 3 to 15 digits, with or without +")?;
            }
        }
        if let Some(locale) = &self.locale {
            only(&locale.language, "language", |c| c.is_ascii_alphanumeric() || c == '-')?;
            let zone = |c: char| c.is_ascii_alphanumeric() || "/_-+".contains(c);
            only(&locale.timezone, "timezone", zone)?;
        }
        Ok(())
    }
}

fn require(ok: bool, field: &'static str, problem: &'static str) -> Result<(), ProfileError> {
    if ok { Ok(()) } else { Err(ProfileError::Field { field, problem }) }
}

fn single_line(field: &'static str, value: &str) -> Result<(), ProfileError> {
    require(!value.trim().is_empty(), field, "must not be empty")?;
    require(!value.chars().any(char::is_control), field, "must be a single line")
}

/// What a cutout may consist of. It ends up in a command for Android.
fn drawable(c: char) -> bool {
    c.is_ascii_alphanumeric() || " ,.-@_".contains(c)
}

/// These values become part of commands and paths, so the allowed set is small.
fn only(
    value: &Option<String>,
    field: &'static str,
    allowed: impl Fn(char) -> bool,
) -> Result<(), ProfileError> {
    let good = value.as_ref().is_none_or(|v| !v.is_empty() && v.chars().all(allowed));
    require(good, field, "is empty or contains characters that are not allowed")
}

/// Profiles shipped inside the program; a test keeps them valid.
pub fn builtin() -> Vec<Profile> {
    [
        include_str!("../../../profiles/pixel8.toml"),
        include_str!("../../../profiles/galaxy-s24.toml"),
        include_str!("../../../profiles/redmi-note-15-5g.toml"),
    ]
    .into_iter()
    .filter_map(|text| Profile::parse(text).ok())
    .collect()
}
