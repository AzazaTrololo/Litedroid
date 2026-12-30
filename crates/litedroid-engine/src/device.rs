//! Real phones attached to the computer.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Device {
    /// How `adb` tells it from the others: a serial number or an address.
    pub serial: String,
    /// Empty until the phone allows to be read.
    pub model: String,
    pub state: Attached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Attached {
    Ready,
    /// The question on its screen is not answered yet.
    Unauthorized,
    Offline,
}

/// Read the answer of `adb devices -l`. Emulators are left out: Google's are
/// called `emulator-*`, and other makers' answer on this computer itself.
pub fn devices(listing: &str) -> Vec<Device> {
    let emulator = |serial: &str| {
        ["emulator-", "127.", "localhost:", "[::1]"].iter().any(|start| serial.starts_with(start))
    };
    let device = |line: &str| {
        let mut words = line.split_whitespace();
        let serial = words.next().filter(|serial| !emulator(serial))?;
        let state = match words.next()? {
            "device" => Attached::Ready,
            "unauthorized" | "authorizing" => Attached::Unauthorized,
            "offline" | "connecting" | "no" | "recovery" | "rescue" | "sideload" | "bootloader"
            | "host" => Attached::Offline,
            // `adb` also tells here what it does with its own server.
            _ => return None,
        };
        let model = words.find_map(|word| word.strip_prefix("model:")).unwrap_or_default();
        Some(Device { serial: serial.to_string(), model: model.replace('_', " "), state })
    };
    let lines = listing.lines().skip_while(|line| !line.starts_with("List of devices"));
    lines.skip(1).filter_map(device).collect()
}
