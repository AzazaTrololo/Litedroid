//! A profile from a report of Chek VM, the checker of the same owner.
//!
//! An app on the phone sees what no command tells: in which range, how finely
//! and how often its sensors measure. The report also has things about the
//! owner, like the operator and the language; they are not taken.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

use crate::collect::{first_known, is_plain, memory, name, storage, usable, version};
use crate::{Device, Gpu, Hardware, Profile, ProfileError, SENSORS, Screen, Sensor};

#[derive(Deserialize)]
struct Report {
    signals: Vec<Fact>,
}

#[derive(Deserialize)]
struct Fact {
    id: String,
    #[serde(default)]
    value: Value,
}

struct Facts(HashMap<String, Value>);

impl Facts {
    fn at(&self, id: &str) -> &Value {
        self.0.get(id).unwrap_or(&Value::Null)
    }

    fn text(&self, id: &str) -> Option<String> {
        words(self.at(id))
    }

    fn need(&self, id: &str, name: &'static str) -> Result<String, ProfileError> {
        self.text(id).ok_or(ProfileError::Missing(name))
    }
}

pub fn profile(text: &str) -> Result<Profile, ProfileError> {
    let report: Report = serde_json::from_str(text)?;
    let facts = Facts(report.signals.into_iter().map(|fact| (fact.id, fact.value)).collect());
    let hardware = facts.text("build_identity.hardware");
    if facts.text("build_identity.ro_kernel_qemu").as_deref() == Some("1")
        || hardware.is_some_and(|name| ["ranchu", "goldfish"].contains(&&*name))
    {
        return Err(ProfileError::Emulator);
    }

    let (width, height) = facts
        .text("display.size")
        .and_then(|size| {
            let (width, height) = size.split_once('x')?;
            Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?))
        })
        .ok_or(ProfileError::Missing("screen size"))?;
    let density = &facts.at("display.density");
    let dpi = ["xdpi", "ydpi"].map(|side| density[side].as_f64());
    let dpi = if let [Some(x), Some(y)] = dpi { whole((x + y) / 2.0) } else { None };

    let now = number(facts.at("build_identity.sdk_int"));
    let now = now.ok_or(ProfileError::Missing("version of Android"))?;
    let versions = facts.at("build_identity.versions");
    let first = number(&versions["ro.product.first_api_level"]);
    let plain = |value: Option<String>| value.filter(|name| name != "unknown" && is_plain(name));

    let brand = facts.need("build_identity.brand", "brand")?;
    let model = facts.need("build_identity.model", "model")?;
    let profile = Profile {
        device: Device {
            id: name(&brand, &model),
            manufacturer: facts.need("build_identity.manufacturer", "manufacturer")?,
            name: facts.need("build_identity.product", "product")?,
            device: facts.need("build_identity.device", "device")?,
            board: facts.text("build_identity.board"),
            soc_manufacturer: facts.text("build_identity.soc_manufacturer"),
            soc_model: facts.text("build_identity.soc_model"),
            platform: plain(words(&facts.at("build_identity.platform")["ro.board.platform"])),
            bootloader: plain(facts.text("build_identity.bootloader")),
            radio: plain(facts.text("build_identity.radio")),
            android: first_known(first, now),
            source: format!("Read by Chek VM on a real phone with Android {}", version(now)),
            brand,
            model,
        },
        screen: Screen {
            width: width.min(height),
            height: width.max(height),
            density: number(&density["dpi"]).ok_or(ProfileError::Missing("screen density"))?,
            dpi: dpi.filter(|dpi| (72..=1000).contains(dpi)),
            refresh_hz: most(facts.at("display.refresh_rates"))
                .filter(|hz| (30..=240).contains(hz)),
            emulation: None,
            cutout: None,
            corner_radius: None,
        },
        hardware: number(facts.at("memory.total_mb")).map(|mb| Hardware {
            ram_mb: memory(mb),
            storage_gb: number(facts.at("memory.storage_mb"))
                .and_then(|mb| storage(u64::from(mb) * 1024)),
            cpu_mhz: most(facts.at("cpu.max_freq"))
                .map(|khz| khz / 1000)
                .filter(|mhz| (300..=10_000).contains(mhz)),
        }),
        gpu: gpu(&facts).and_then(usable),
        battery: None,
        sim: None,
        network: None,
        locale: None,
        sensors: sensors(facts.at("sensors.list")),
    };
    profile.validate()?;
    Ok(profile)
}

/// A text that says something.
fn words(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|text| !text.is_empty()).map(String::from)
}

/// Some numbers are written as texts.
fn number(value: &Value) -> Option<u32> {
    value.as_str().map_or_else(|| whole(value.as_f64()?), |text| text.trim().parse().ok())
}

fn whole(value: f64) -> Option<u32> {
    (value.is_finite() && value >= 0.0 && value < f64::from(u32::MAX))
        .then_some(value.round() as u32)
}

fn most(values: &Value) -> Option<u32> {
    values.as_array()?.iter().filter_map(number).max()
}

fn gpu(facts: &Facts) -> Option<Gpu> {
    Some(Gpu {
        vendor: facts.text("gpu.gl_vendor")?,
        renderer: facts.text("gpu.gl_renderer")?,
        version: facts.text("gpu.gl_version"),
    })
}

/// The first of each kind litedroid can name: this is the one apps get.
fn sensors(list: &Value) -> Vec<Sensor> {
    let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
    let told = |kind: &&str| {
        let one = list.iter().find(|one| one["type"].as_i64() == Some(number_of(kind)))?;
        let measure = |name: &str| {
            let value = one[name].as_f64()? as f32;
            (value.is_finite() && value > 0.0).then_some(value)
        };
        let sensor = Sensor {
            kind: (*kind).to_string(),
            name: words(&one["name"])?,
            vendor: words(&one["vendor"])?,
            range: measure("maxRange"),
            resolution: measure("resolution"),
            // Zero for those that speak only when something changes.
            min_delay_us: number(&one["minDelay"])
                .filter(|delay| (5000..=1_000_000).contains(delay)),
        };
        sensor.validate().is_ok().then_some(sensor)
    };
    SENSORS.iter().filter_map(told).collect()
}

/// Android's own number for a kind of sensor.
fn number_of(kind: &str) -> i64 {
    match kind {
        "accelerometer" => 1,
        "magnetometer" => 2,
        "orientation" => 3,
        "gyroscope" => 4,
        "light" => 5,
        "barometer" => 6,
        "proximity" => 8,
        "magnetometer-uncalibrated" => 14,
        "gyroscope-uncalibrated" => 16,
        "accelerometer-uncalibrated" => 35,
        _ => -1,
    }
}
