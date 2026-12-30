//! Android system images from the SDK. Images are only read, never changed.

mod ramdisk;

pub use ramdisk::Entry;

use std::fs;
use std::path::{Path, PathBuf};

use litedroid_profiles::Profile;
use thiserror::Error;

/// Android version and the SDK platform we use for it.
const VERSIONS: [(u32, &str); 4] =
    [(14, "android-34"), (15, "android-35"), (16, "android-36.1"), (17, "android-37.2")];
const TAG: &str = "google_apis";

#[derive(Debug, Error)]
pub enum ImageError {
    #[error("Android {0} is not supported; known versions: {known}", known = known_versions())]
    UnknownVersion(u32),
    #[error(
        "Android {android} is not installed. Install it with:\n  sdkmanager \"system-images;{platform};{TAG};x86_64\""
    )]
    NotInstalled { android: u32, platform: &'static str },
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{0} has no usable build fingerprint")]
    NoFingerprint(PathBuf),
}

#[derive(Debug, Clone)]
pub struct Image {
    pub android: u32,
    pub platform: &'static str,
    folder: PathBuf,
}

impl Image {
    pub fn find(sdk: &Path, android: u32) -> Result<Self, ImageError> {
        let (_, platform) = VERSIONS
            .into_iter()
            .find(|(version, _)| *version == android)
            .ok_or(ImageError::UnknownVersion(android))?;
        let folder = sdk.join("system-images").join(platform).join(TAG).join("x86_64");
        let complete = ["system.img", "ramdisk.img", "build.prop"]
            .iter()
            .all(|file| folder.join(file).is_file());
        if complete {
            Ok(Self { android, platform, folder })
        } else {
            Err(ImageError::NotInstalled { android, platform })
        }
    }

    /// Value for `image.sysdir.1` in the phone's config.ini.
    pub fn sysdir(&self) -> String {
        format!("system-images\\{}\\{TAG}\\x86_64\\", self.platform)
    }

    pub fn tag(&self) -> &'static str {
        TAG
    }

    /// SIM card and operator files for the virtual modem, if the image has them.
    pub fn modem_files(&self) -> Option<PathBuf> {
        let folder = self.folder.join("data").join("misc").join("modem_simulator");
        folder.is_dir().then_some(folder)
    }

    /// A copy of the stock ramdisk that also carries the profile and `extra`
    /// files. Android lays the first folder of each pair in `laid` over the
    /// second one. An image that is not like those known gets only the profile.
    pub fn ramdisk_for(
        &self,
        profile: &Profile,
        extra: Vec<Entry>,
        laid: &[(&str, &str)],
    ) -> Result<Vec<u8>, ImageError> {
        let props = self.folder.join("build.prop");
        let text = String::from_utf8_lossy(&read(&props)?).into_owned();
        // The build part stays true to the image; only the device part changes.
        let build = text
            .lines()
            .find_map(|line| line.strip_prefix("ro.system.build.fingerprint="))
            .and_then(|fingerprint| fingerprint.split_once(':'))
            .map(|(_, build)| build.trim())
            .ok_or(ImageError::NoFingerprint(props))?;
        let mut bytes = read(&self.folder.join("ramdisk.img"))?;
        let mounts = ramdisk::mounts(&bytes, laid);
        let mut files = Vec::new();
        if let Some((path, table)) = &mounts {
            files = extra;
            files.push(Entry { path, data: table.as_bytes(), is_link: false });
        }
        bytes.extend(ramdisk::overlay(&properties(profile, build), &files));
        Ok(bytes)
    }
}

/// Known Android versions and whether each one is installed.
pub fn installed(sdk: &Path) -> Vec<(u32, bool)> {
    VERSIONS.into_iter().map(|(android, _)| (android, Image::find(sdk, android).is_ok())).collect()
}

fn known_versions() -> String {
    VERSIONS.map(|(android, _)| android.to_string()).join(", ")
}

fn read(path: &Path) -> Result<Vec<u8>, ImageError> {
    fs::read(path).map_err(|source| ImageError::Read { path: path.to_owned(), source })
}

/// How much memory a real phone gives to one app. Read from a real one with
/// 8 GB; the image for tests has numbers of its own. The largest size of all is
/// not here, as the image sets it once more later.
const HEAP: [(&str, &str); 5] = [
    ("heapstartsize", "8m"),
    ("heapgrowthlimit", "256m"),
    ("heapminfree", "8m"),
    ("heapmaxfree", "16m"),
    ("heaptargetutilization", "0.6"),
];

/// Partitions that carry their own copy of the device identity.
const PARTITIONS: [&str; 7] =
    ["system", "system_ext", "system_dlkm", "vendor", "vendor_dlkm", "odm", "product"];

fn properties(profile: &Profile, build: &str) -> String {
    let d = &profile.device;
    let fingerprint = format!("{}/{}/{}:{build}", d.brand, d.name, d.device);
    let mut lines = Vec::new();
    for part in PARTITIONS {
        for (key, value) in [
            ("brand", &d.brand),
            ("manufacturer", &d.manufacturer),
            ("model", &d.model),
            ("name", &d.name),
            ("device", &d.device),
        ] {
            lines.push(format!("ro.product.{part}.{key}={value}"));
        }
        lines.push(format!("ro.{part}.build.fingerprint={fingerprint}"));
    }
    lines.push(format!("ro.build.product={}", d.device));
    for (key, value) in [
        ("ro.product.board", &d.board),
        ("ro.soc.manufacturer", &d.soc_manufacturer),
        ("ro.soc.model", &d.soc_model),
        ("ro.board.platform", &d.platform),
    ] {
        lines.extend(value.iter().map(|value| format!("{key}={value}")));
    }
    // The build is written as release/id/incremental:type/keys.
    if let Some(id) = build.split('/').nth(1) {
        lines.push(format!("ro.build.display.id={id}"));
        lines.push(format!("ro.build.flavor={}-userdebug", d.name));
    }
    // Android's own way to tell with how much memory a phone was sold.
    if let Some(hardware) = &profile.hardware {
        lines.push(format!("ro.boot.ddr_size={}GB", hardware.ram_mb.div_ceil(1024)));
    }
    if profile.large_heap_mb().is_some() {
        lines.extend(HEAP.map(|(name, value)| format!("dalvik.vm.{name}={value}")));
    }
    lines.join("\n") + "\n"
}
