//! A profile from the answers of a real phone.
//!
//! Only its model is described. Nothing that belongs to its owner is asked:
//! no serial number, IMEI, phone number, accounts, settings or apps.

use crate::{
    Battery, Device, Gpu, Hardware, Profile, ProfileError, SENSORS, STORAGE_GB, Screen, Sensor,
    drawable,
};

/// A script for the shell of the phone. It only reads, and prints only what
/// `profile` understands.
pub const QUESTIONS: &str = r"
for p in ro.product.manufacturer ro.product.brand ro.product.model ro.product.name \
ro.product.device ro.product.board ro.soc.manufacturer ro.soc.model \
ro.product.first_api_level ro.build.version.sdk ro.product.marketname \
ro.config.marketing_name ro.vendor.oplus.market.name ro.board.platform ro.bootloader \
gsm.version.baseband; do echo $p=$(getprop $p); done
wm size; wm density
grep MemTotal /proc/meminfo
echo storage=$(df -k /data | tail -n1 | tr -s ' ' | cut -d' ' -f2)
echo cpu=$(cat /sys/devices/system/cpu/cpu*/cpufreq/cpuinfo_max_freq 2>/dev/null | sort -n | tail -n1)
dumpsys display | grep -m1 -oE 'density [0-9]+, [0-9.]+ x [0-9.]+ dpi'
dumpsys display | tr '\n' ' ' | grep -oE 'width=[0-9]+, height=[0-9]+, fps=[0-9.]+|displayWidth=[0-9]+ displayHeight=[0-9]+ (physicalDisplayWidth=[0-9]+ physicalDisplayHeight=[0-9]+ )?density=[{][0-9.]+[}] cutoutSpec=[{][^}]*[}]|boundingRect=Rect[(][-0-9, ]*[)]|Bounds=[[][^]]*[]]|position=TopLeft, radius=[0-9]+' | sort -u
dumpsys SurfaceFlinger | grep -m1 GLES:
cmd gpu vkjson 2>/dev/null | grep -m8 -E 'apiVersion|deviceName'
dumpsys sensorservice | grep -E '[|] type: android[.]sensor[.]'
dumpsys batterystats | grep -m1 -oE '(Estimated battery capacity|Capacity): [0-9]+'
true
";

/// Memory sizes phones are sold with, in GB.
const SIZES_GB: [u32; 12] = [1, 2, 3, 4, 6, 8, 10, 12, 16, 18, 20, 24];

pub fn profile(answers: &str) -> Result<Profile, ProfileError> {
    let value = |name: &str| {
        let line =
            |line: &str| Some(line.strip_prefix(name)?.strip_prefix('=')?.trim().to_string());
        answers.lines().find_map(line).filter(|value| !value.is_empty())
    };
    let need = |name: &'static str| value(name).ok_or(ProfileError::Missing(name));
    let api = |name: &str| value(name)?.parse::<u32>().ok();

    let (width, height) = after(answers, "Physical size:")
        .and_then(|size| size.split_once('x'))
        .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)))
        .ok_or(ProfileError::Missing("screen size (wm size)"))?;
    let density = after(answers, "Physical density:")
        .and_then(|density| density.parse().ok())
        .ok_or(ProfileError::Missing("screen density (wm density)"))?;

    let now = api("ro.build.version.sdk").ok_or(ProfileError::Missing("ro.build.version.sdk"))?;
    let android = first_known(api("ro.product.first_api_level"), now);

    let (brand, model) = (need("ro.product.brand")?, need("ro.product.model")?);
    let shop = ["ro.product.marketname", "ro.config.marketing_name", "ro.vendor.oplus.market.name"]
        .iter()
        .find_map(|name| value(name));
    let profile = Profile {
        device: Device {
            id: name(&brand, shop.as_deref().unwrap_or(&model)),
            manufacturer: need("ro.product.manufacturer")?,
            name: need("ro.product.name")?,
            device: need("ro.product.device")?,
            board: value("ro.product.board"),
            soc_manufacturer: value("ro.soc.manufacturer"),
            soc_model: value("ro.soc.model"),
            platform: value("ro.board.platform").filter(|name| is_plain(name)),
            bootloader: value("ro.bootloader").filter(|name| name != "unknown" && is_plain(name)),
            radio: value("gsm.version.baseband").filter(|name| is_plain(name)),
            source: format!("Read from a real phone with Android {}", version(now)),
            brand,
            model,
            android,
        },
        screen: Screen {
            width,
            height,
            density,
            dpi: dpi(answers),
            refresh_hz: refresh(answers, width, height),
            emulation: None,
            cutout: cutout(answers, width, height),
            corner_radius: corner(answers),
        },
        hardware: after(answers, "MemTotal:").and_then(|kb| kb.parse::<u32>().ok()).map(|kb| {
            Hardware {
                ram_mb: memory(kb / 1024),
                storage_gb: value("storage").and_then(|kb| storage(kb.parse().ok()?)),
                cpu_mhz: api("cpu")
                    .map(|khz| khz / 1000)
                    .filter(|mhz| (300..=10_000).contains(mhz)),
            }
        }),
        gpu: gpu(answers).and_then(usable),
        battery: battery(answers),
        sim: None,
        network: None,
        locale: None,
        sensors: sensors(answers),
    };
    profile.validate()?;
    Ok(profile)
}

/// The versions a phone has had, from the API level it was sold with.
pub(crate) fn first_known(first: Option<u32>, now: u32) -> Vec<u32> {
    let mut android: Vec<u32> = (first.unwrap_or(now).min(now)..=now).map(version).collect();
    android.dedup();
    android
}

/// Whether a name of the firmware can be handed to the engine as it is.
pub(crate) fn is_plain(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._,-".contains(c);
    name.len() < 92 && name.chars().all(plain)
}

/// Of the glass, the mean of both directions. Some phones only repeat how large
/// they draw.
fn dpi(answers: &str) -> Option<u32> {
    let line = answers.lines().find_map(|line| line.trim().strip_prefix("density "))?;
    let (_, sizes) = line.strip_suffix(" dpi")?.split_once(", ")?;
    let (x, y) = sizes.split_once(" x ")?;
    let mean = (x.parse::<f32>().ok()? + y.parse::<f32>().ok()?) / 2.0;
    Some(mean.round() as u32).filter(|dpi| (72..=1000).contains(dpi))
}

/// The first word after `start` at the beginning of a line.
fn after<'a>(answers: &'a str, start: &str) -> Option<&'a str> {
    answers.lines().find_map(|line| line.trim().strip_prefix(start)?.split_whitespace().next())
}

/// Android's own number for an API level.
pub(crate) fn version(api: u32) -> u32 {
    match api {
        ..=20 => 4,
        21 | 22 => 5,
        23 => 6,
        24 | 25 => 7,
        26 | 27 => 8,
        28..=31 => api - 19,
        32 => 12,
        _ => api - 20,
    }
}

pub(crate) fn name(brand: &str, name: &str) -> String {
    let (brand, name) = (id(brand), id(name));
    if name.starts_with(&brand) { name } else { format!("{brand}-{name}") }
}

/// Text as a part of a profile id.
pub fn id(text: &str) -> String {
    let letters = text.replace('+', " plus ").to_ascii_lowercase();
    let words = letters.split(|c: char| !c.is_ascii_alphanumeric());
    words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join("-")
}

/// The names for OpenGL ES. A phone that draws with Vulkan tells only that
/// name; the usual makers call the card the same in both.
fn gpu(answers: &str) -> Option<Gpu> {
    let line = |start: &str| answers.lines().find_map(|line| line.trim().strip_prefix(start));
    if let Some(told) = line("GLES:") {
        let (names, version) = told.trim().split_once(", OpenGL ES ")?;
        // Both names may have commas inside.
        let at = names.find(", ANGLE (").or_else(|| names.rfind(", "))?;
        return Some(Gpu {
            vendor: names[..at].to_string(),
            renderer: names[at + 2..].to_string(),
            version: Some(format!("OpenGL ES {version}")),
        });
    }
    let value = |line: &str| {
        let value = line.split_once(':')?.1.trim();
        Some(value.trim_end_matches(',').trim_matches('"').to_string())
    };
    let lines: Vec<&str> = answers.lines().map(str::trim).collect();
    let at = lines.iter().position(|line| line.starts_with("\"deviceName\""))?;
    let name = value(lines[at])?;
    let (vendor, renderer) = match name.split([' ', '-']).next()? {
        "Mali" | "Immortalis" => ("ARM", name.to_string()),
        "Adreno" => ("Qualcomm", name.to_string()),
        "Samsung" => {
            // OpenGL works through Vulkan there and tells its version.
            // That of the card stands last before its name.
            let api = lines[..at].iter().rfind(|line| line.starts_with("\"apiVersion\""))?;
            let api = value(api)?.split('.').next()?.parse::<u32>().ok()?;
            let api = format!("{}.{}.{}", api >> 22, api >> 12 & 0x3ff, api & 0xfff);
            ("Samsung Electronics Co., Ltd.", format!("ANGLE (({name}) on Vulkan {api})"))
        }
        _ => return None,
    };
    Some(Gpu { vendor: vendor.to_string(), renderer, version: None })
}

/// The phone is worth keeping without them, and the names without a version
/// that no supported Android has.
pub(crate) fn usable(mut gpu: Gpu) -> Option<Gpu> {
    if gpu.validate().is_err() {
        gpu.version = None;
    }
    gpu.validate().is_ok().then_some(gpu)
}

/// The system keeps a part of the memory for itself, so take the next size up.
pub(crate) fn memory(mb: u32) -> u32 {
    SIZES_GB.iter().map(|gb| gb * 1024).find(|size| *size >= mb).unwrap_or(mb)
}

/// The same for the storage, whose makers count in thousands.
pub(crate) fn storage(kb: u64) -> Option<u32> {
    let gb = kb.checked_mul(1024)? / 1_000_000_000;
    STORAGE_GB.into_iter().find(|size| u64::from(*size) >= gb)
}

fn corner(answers: &str) -> Option<u32> {
    let radius = |line: &str| line.trim().strip_prefix("position=TopLeft, radius=")?.parse().ok();
    answers.lines().filter_map(radius).find(|radius| (1..=400).contains(radius))
}

fn battery(answers: &str) -> Option<Battery> {
    let capacity = ["Estimated battery capacity:", "Capacity:"];
    let capacity = capacity.iter().find_map(|name| after(answers, name))?.parse().ok()?;
    let battery = Battery { level: None, charging: false, capacity_mah: Some(capacity) };
    battery.validate().is_ok().then_some(battery)
}

/// One of each kind litedroid can name. Some phones have several.
fn sensors(answers: &str) -> Vec<Sensor> {
    let told = |kind: &str| {
        let ending = format!(".{}(", named(kind));
        answers.lines().find_map(|line| {
            let mut parts = line.split('|').map(str::trim);
            let (name, vendor) = (parts.next()?.split_once(") ")?.1.trim(), parts.next()?);
            let ours = parts.any(|part| part.starts_with("type: ") && part.contains(&ending));
            let (kind, name, vendor) = (kind.to_string(), name.to_string(), vendor.to_string());
            let sensor = Sensor { kind, name, vendor, ..Sensor::default() };
            (ours && sensor.validate().is_ok()).then_some(sensor)
        })
    };
    SENSORS.iter().filter_map(|kind| told(kind)).collect()
}

/// Android's own word for a kind of sensor.
fn named(kind: &str) -> String {
    match kind {
        "barometer" => "pressure".to_string(),
        _ => kind.replace("magnetometer", "magnetic_field").replace('-', "_"),
    }
}

/// The fastest mode of the whole screen.
fn refresh(answers: &str, width: u32, height: u32) -> Option<u32> {
    let start = format!("width={width}, height={height}, fps=");
    let modes = answers.lines().filter_map(|line| line.trim().strip_prefix(&start));
    let modes = modes.filter_map(|fps| fps.parse::<f32>().ok()).map(|fps| fps.round() as u32);
    modes.filter(|fps| (30..=240).contains(fps)).max()
}

fn cutout(answers: &str, width: u32, height: u32) -> Option<String> {
    // Android 13 tells the size the path is drawn for, Android 12 only the
    // size in use. A folding phone has a path for each of its screens.
    let physical = format!("physicalDisplayWidth={width} physicalDisplayHeight={height} ");
    let used = format!("displayWidth={width} displayHeight={height} density");
    let path = |line: &str| {
        let ours = line.contains(&physical) || line.trim().starts_with(&used);
        let path = line.split_once("cutoutSpec={").filter(|_| ours)?.1.split('}').next()?;
        let path = path.split_whitespace().collect::<Vec<_>>().join(" ");
        // The phone is worth keeping without it as well.
        Some(path).filter(|path| !path.is_empty() && path.chars().all(drawable))
    };
    answers.lines().find_map(path).or_else(|| answers.lines().find_map(|line| camera(line, width)))
}

/// The box around a camera at the upper edge as a path. Paths are drawn from
/// the middle of that edge.
fn camera(line: &str, width: u32) -> Option<String> {
    let line = line.trim();
    let boxes = line.strip_prefix("boundingRect=").or_else(|| line.strip_prefix("Bounds="))?;
    boxes.split("Rect(").skip(1).find_map(|one| {
        let sides = one.split(')').next()?.split([',', '-']).map(|side| side.trim().parse().ok());
        let [left, top, right, bottom] = sides.collect::<Option<Vec<i32>>>()?.try_into().ok()?;
        let middle = i32::try_from(width).ok()? / 2;
        let (left, right) = (left - middle, right - middle);
        (top == 0 && bottom > 0).then(|| format!("M {left},0 H {right} V {bottom} H {left} Z"))
    })
}
