//! What `dress` puts on a phone while Android boots, see `dress/main.rs`.

use std::fmt::Write;

/// The model a phone is dressed up as.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    /// Whether Google made it: then it has what Android brings for those.
    pub google: bool,
    pub battery_mah: u32,
    /// Of the screen, in pixels.
    pub corner_radius: u32,
    /// The most memory one app may use, if this is known.
    pub large_heap_mb: Option<u32>,
    /// The fastest its processor runs.
    pub cpu_mhz: Option<u32>,
    /// `Build.getRadioVersion()`.
    pub radio: Option<String>,
    pub sensors: Vec<Sensor>,
}

impl Model {
    pub(crate) fn has(&self, kind: &str) -> bool {
        self.sensors.iter().any(|sensor| sensor.kind == kind)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sensor {
    /// One of `litedroid_profiles::SENSORS`.
    pub kind: String,
    pub name: String,
    pub vendor: String,
    /// Where these are not known, those of the engine stay.
    pub range: Option<f32>,
    pub resolution: Option<f32>,
    pub min_delay_us: Option<u32>,
}

/// A file for the boot image. The path has no slash at its beginning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub data: Vec<u8>,
    /// Data is the path of another file then.
    pub is_link: bool,
}

/// Folders of Android and what is laid over them.
pub const LAID: [(&str, &str); 4] = [
    ("/metadata/litedroid/etc", "/vendor/etc"),
    ("/metadata/litedroid/usr", "/vendor/usr"),
    ("/metadata/litedroid/overlay", "/product/overlay"),
    ("/metadata/litedroid/product", "/product/etc"),
];
/// Lets Android run `/first_stage.sh`, and with it `dress`.
pub(crate) const RUN: &str = "androidboot.first_stage_console=1";

const DRESS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dress"));

const LOOKS: &[u8] = include_bytes!("../dress/looks.apk");

/// Android's image for tests promises them, but the engine has none.
const ABSENT: [&str; 5] = [
    "android.hardware.uwb",
    "android.hardware.thread_network",
    "android.hardware.sensor.ambient_temperature",
    "android.hardware.sensor.relative_humidity",
    "android.software.adoptable_storage",
];
/// Not every phone has one.
pub(crate) const BAROMETER: &str = "barometer";
/// Only phones of Google have them. Compared with a real Samsung on Android 17.
const GOOGLE_ONLY: [&str; 13] = [
    "android.hardware.context_hub",
    "android.hardware.bluetooth_le.channel_sounding",
    "android.hardware.reboot_escrow",
    "android.hardware.identity_credential",
    "android.software.device_lock",
    "android.software.virtualization_framework",
    "com.android.extensions.computercontrol",
    "com.google.android.apps.dialer.SUPPORTED",
    "com.google.android.feature.EXCHANGE_6_2",
    "com.google.android.feature.GOOGLE_BUILD",
    "com.google.android.feature.GOOGLE_EXPERIENCE",
    "com.google.android.feature.PERSONAL_SAFETY",
    "com.google.android.feature.WELLBEING",
];
/// The keyboard of a computer from the last century, and touch screens for
/// displays that nobody has attached.
const KEYBOARD: &str = "AT Translated Set 2 keyboard";
const TOUCH: &str = "virtio_input_multi_touch_";
const OTHER_DISPLAYS: std::ops::RangeInclusive<u32> = 2..=11;

/// After Android has its data and before it starts anything that asks for
/// sensors or the battery. Through a shell, as nothing may get other rights by
/// being started from this partition.
const START: &str = "on post-fs-data\n    exec u:r:su:s0 root root -- \
                     /system/bin/sh -c \"/metadata/litedroid/dress late\"\n    \
                     start litedroid-battery\n";
/// Lets the current of the battery change.
const BREATHE: &str = "service litedroid-battery /system/bin/sh -c \
                       \"exec /metadata/litedroid/dress breathe\"\n    \
                       user root\n    group root\n    seclabel u:r:su:s0\n    \
                       disabled\n    oneshot\n\n";
/// What the engine's modem calls itself.
const RADIO: &str = "1.0.0.0";

pub fn files(model: &Model) -> Vec<File> {
    let text = |path: &str, text: &str| File {
        path: format!("litedroid/{path}"),
        data: text.as_bytes().to_vec(),
        is_link: false,
    };
    let program = "first_stage.sh";
    vec![
        File { path: program.to_string(), data: DRESS.to_vec(), is_link: false },
        // Android 14 starts it with a shell, and there is none this early.
        File {
            path: "system/bin/sh".to_string(),
            data: format!("/{program}").into_bytes(),
            is_link: true,
        },
        text("model", &described(model)),
        text("etc/init/litedroid.rc", &start(model)),
        text("product/init/litedroid.rc", &modem(model)),
        text("etc/excluded-input-devices.xml", &excluded()),
        text("etc/primary_audio_policy_configuration.xml", include_str!("../dress/audio.xml")),
        text("etc/permissions/zz_litedroid.xml", &unavailable(model)),
        File {
            path: "litedroid/overlay/litedroid.apk".to_string(),
            data: looks(model),
            is_link: false,
        },
        text("usr/idc/qwerty2.idc", include_str!("../dress/qwerty2.idc")),
        text("usr/keylayout/litedroid.kl", include_str!("../dress/litedroid.kl")),
        text("usr/keychars/litedroid.kcm", include_str!("../dress/litedroid.kcm")),
    ]
}

fn start(model: &Model) -> String {
    // The image has just set what the engine thinks right for such a screen.
    let heap = |size| format!("    setprop dalvik.vm.heapsize {size}m\n");
    let heap = model.large_heap_mb.map(heap).unwrap_or_default();
    format!("{BREATHE}{START}{heap}")
}

/// What the modem calls itself. This is no rule for `/vendor`: Android does not
/// let the files there wait for this property. The file is there in any case,
/// as Android does not start without a folder that it has to lay over.
fn modem(model: &Model) -> String {
    let property = "gsm.version.baseband";
    let mut text = "# From litedroid.\n".to_string();
    if let Some(radio) = &model.radio {
        // With two SIM cards there are two names, and Android changes only the
        // first of them whenever its service for calls starts again.
        let rest = radio.find(',').map(|comma| format!("{RADIO}{}", &radio[comma..]));
        for seen in [Some(RADIO.to_string()), rest].into_iter().flatten() {
            let _ =
                write!(text, "\non property:{property}={seen}\n    setprop {property} {radio}\n");
        }
    }
    text
}

/// Resources of Android with what it has to know about the model. The pattern
/// comes from `tools/looks`; numbers in it are only places for the real ones.
/// Android checks who signed a file of its own image, but not what is in it.
fn looks(model: &Model) -> Vec<u8> {
    let mut package = LOOKS.to_vec();
    let mut put = |place: &[u8], value: &[u8]| {
        let at = package.windows(place.len()).position(|bytes| bytes == place);
        let at = at.expect("the pattern has a place for every number");
        package[at..at + place.len()].copy_from_slice(value);
    };
    // A size in whole pixels: its length, no more, the kind, the number.
    let size = |pixels: u32| [&[8, 0, 0, 5][..], &(pixels << 8).to_le_bytes()].concat();
    put(&size(12345), &size(model.corner_radius));
    put(b"98765", format!("{:05}", model.battery_mah.min(99_999)).as_bytes());
    seal(&mut package);
    package
}

/// Count the check sums of a ZIP archive again. Nothing in it is packed.
fn seal(archive: &mut [u8]) {
    let number = |archive: &[u8], at: usize, size: usize| {
        archive[at..at + size].iter().rev().fold(0, |all, byte| all << 8 | usize::from(*byte))
    };
    let mut at = 0;
    while let Some(next) = archive[at..].windows(4).position(|bytes| bytes == b"PK\x01\x02") {
        at += next;
        let (size, name) = (number(archive, at + 24, 4), number(archive, at + 28, 2));
        let file = number(archive, at + 42, 4);
        let data = file + 30 + number(archive, file + 26, 2) + number(archive, file + 28, 2);
        let sum = crc32fast::hash(&archive[data..data + size]).to_le_bytes();
        archive[file + 14..file + 18].copy_from_slice(&sum);
        archive[at + 16..at + 20].copy_from_slice(&sum);
        at += 46 + name;
    }
}

/// What `dress` has to know, one thing a line.
fn described(model: &Model) -> String {
    let mut text = format!("battery\t{}\n", model.battery_mah);
    // Android counts in thousands of Hertz.
    if let Some(speed) = model.cpu_mhz {
        let _ = writeln!(text, "cpu\t{}", speed * 1000);
    }
    fn known(value: Option<impl ToString>) -> String {
        value.map_or("-".to_string(), |value| value.to_string())
    }
    for Sensor { kind, name, vendor, range, resolution, min_delay_us } in &model.sensors {
        let numbers = [known(*range), known(*resolution), known(*min_delay_us)].join("\t");
        let _ = writeln!(text, "sensor\t{kind}\t{name}\t{vendor}\t{numbers}");
    }
    text
}

fn excluded() -> String {
    let screens = OTHER_DISPLAYS.map(|number| format!("{TOUCH}{number}"));
    let names = [KEYBOARD.to_string()].into_iter().chain(screens);
    let names: String = names.map(|name| format!("    <device name=\"{name}\"/>\n")).collect();
    format!("<devices>\n{names}</devices>\n")
}

fn unavailable(model: &Model) -> String {
    let google_only = if model.google { &[][..] } else { &GOOGLE_ONLY };
    let barometer = format!("android.hardware.sensor.{BAROMETER}");
    let missing = (!model.has(BAROMETER)).then_some(barometer.as_str());
    let names = ABSENT.iter().chain(google_only).copied().chain(missing);
    let names: String =
        names.map(|name| format!("    <unavailable-feature name=\"{name}\"/>\n")).collect();
    format!("<permissions>\n{names}</permissions>\n")
}
