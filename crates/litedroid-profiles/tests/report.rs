//! A model from a report of Chek VM. The phone here is made up.

use litedroid_profiles::{Profile, ProfileError, Sensor, report};
use serde_json::{Value, json};

fn facts() -> Value {
    json!({
        "build_identity.brand": "samsung", "build_identity.manufacturer": "samsung",
        "build_identity.model": "SM-X1", "build_identity.product": "x1xx",
        "build_identity.device": "x1", "build_identity.board": "s5e1",
        "build_identity.hardware": "s5e1", "build_identity.sdk_int": 37,
        "build_identity.soc_manufacturer": "Samsung", "build_identity.soc_model": "s5e1",
        "build_identity.ro_kernel_qemu": "0",
        "build_identity.platform": { "ro.board.platform": "erd1", "ro.hardware.egl": "samsung" },
        "build_identity.versions": { "ro.product.first_api_level": "35" },
        "build_identity.bootloader": "X1AB", "build_identity.radio": "X1AB,X1AB",
        "display.size": "1080x2340", "display.refresh_rates": [60, 120],
        "display.density": { "dpi": 450, "xdpi": 386.366, "ydpi": 388.47 },
        "memory.total_mb": 7204, "memory.storage_mb": 230_350,
        "cpu.max_freq": [1_959_000, 1_959_000, 3_207_000],
        "gpu.gl_vendor": "ARM", "gpu.gl_renderer": "Mali-G710",
        "gpu.gl_version": "OpenGL ES 3.2 v1.r38p1",
        "telephony.sim_operator": { "name": "somebody's operator" },
        "sensors.list": [
            { "type": 65_592, "name": "Own of the maker", "vendor": "STM", "maxRange": 8.0,
              "resolution": 1.0, "minDelay": 0 },
            { "type": 1, "name": "LSM6 Accelerometer", "vendor": "STM", "maxRange": 78.4532,
              "resolution": 0.002_394_201_7, "minDelay": 8000, "fifoMax": 3000 },
            { "type": 1, "name": "A second one", "vendor": "STM", "maxRange": 1.0,
              "resolution": 1.0, "minDelay": 8000 },
            { "type": 8, "name": "Palm Proximity", "vendor": "Samsung", "maxRange": 5.0,
              "resolution": 0.0, "minDelay": 0 },
            { "type": 6, "name": "Барометр", "vendor": "Bosch", "maxRange": 1100.0,
              "resolution": 0.1, "minDelay": 80_000 },
        ],
    })
}

/// As the app writes it, with one fact changed.
fn written(change: Option<(&str, Value)>) -> String {
    let mut facts = facts();
    if let Some((id, value)) = change {
        facts[id] = value;
    }
    let signal = |(id, value): (&String, &Value)| {
        let status = if value.is_null() { "ABSENT" } else { "PRESENT" };
        json!({ "id": id, "status": status, "source": "JAVA", "value": value, "durationMs": 1 })
    };
    let signals: Vec<Value> = facts.as_object().unwrap().iter().map(signal).collect();
    json!({ "schemaVersion": 1, "app": { "version": "0.1.0" }, "signals": signals }).to_string()
}

fn sensor(kind: &str, name: &str, vendor: &str) -> Sensor {
    let (kind, name, vendor) = (kind.into(), name.into(), vendor.into());
    Sensor { kind, name, vendor, ..Sensor::default() }
}

#[test]
fn a_report_describes_the_model() {
    let profile = report::profile(&written(None)).unwrap();
    let device = &profile.device;
    assert_eq!((&*device.id, &*device.model, &*device.name), ("samsung-sm-x1", "SM-X1", "x1xx"));
    assert_eq!((&*device.device, &*device.android), ("x1", &[15, 16, 17][..]));
    assert_eq!(device.platform.as_deref(), Some("erd1"));
    assert_eq!(device.bootloader.as_deref(), Some("X1AB"));
    assert_eq!(device.radio.as_deref(), Some("X1AB,X1AB"));
    let screen = &profile.screen;
    assert_eq!((screen.width, screen.height, screen.density), (1080, 2340, 450));
    assert_eq!((screen.dpi, screen.refresh_hz), (Some(387), Some(120)));
    let hardware = profile.hardware.as_ref().unwrap();
    assert_eq!((hardware.ram_mb, hardware.storage_gb), (8192, Some(256)));
    assert_eq!(hardware.cpu_mhz, Some(3207));
    assert_eq!(profile.gpu.as_ref().unwrap().renderer, "Mali-G710");
    // It can be kept as a file, and nothing in there is about the owner.
    let text = profile.to_toml().unwrap();
    assert_eq!(Profile::parse(&text).unwrap(), profile);
    assert!(!text.contains("operator"), "{text}");
}

#[test]
fn only_an_app_learns_how_the_sensors_measure() {
    let sensors = report::profile(&written(None)).unwrap().sensors;
    let accelerometer = Sensor {
        range: Some(78.4532),
        resolution: Some(0.002_394_201_7),
        min_delay_us: Some(8000),
        ..sensor("accelerometer", "LSM6 Accelerometer", "STM")
    };
    // A number that says nothing is left out, and so is a name that cannot be shown.
    let palm = Sensor { range: Some(5.0), ..sensor("proximity", "Palm Proximity", "Samsung") };
    assert_eq!(sensors, [accelerometer, palm]);
}

#[test]
fn a_report_completes_what_a_cable_has_read() {
    let told = report::profile(&written(None)).unwrap();
    let mut read = told.clone();
    read.screen.corner_radius = Some(113);
    (read.gpu, read.hardware, read.screen.refresh_hz) = (None, None, None);
    read.sensors =
        vec![sensor("accelerometer", "LSM6 Accelerometer", "STM"), sensor("light", "L1", "AMS")];
    let done = read.clone().completed_by(&told);
    assert_eq!((&done.gpu, &done.hardware), (&told.gpu, &told.hardware));
    assert_eq!((done.screen.corner_radius, done.screen.refresh_hz), (Some(113), Some(120)));
    assert_eq!(done.battery, None);
    // The same sensor gets its numbers, and another one stays.
    assert_eq!(done.sensors, [told.sensors[0].clone(), read.sensors[1].clone()]);
}

#[test]
fn what_is_no_report_of_a_real_phone_is_refused() {
    let error = |text: &str| report::profile(text).unwrap_err();
    assert!(matches!(error("{"), ProfileError::Report(_)));
    assert!(matches!(error("{\"signals\": 5}"), ProfileError::Report(_)));
    assert!(matches!(error("{\"signals\": []}"), ProfileError::Missing(_)));
    for (id, value) in [
        ("build_identity.ro_kernel_qemu", json!("1")),
        ("build_identity.hardware", json!("ranchu")),
    ] {
        assert!(matches!(error(&written(Some((id, value)))), ProfileError::Emulator), "{id}");
    }
    for id in ["build_identity.model", "display.size", "display.density"] {
        let missing = error(&written(Some((id, Value::Null))));
        assert!(matches!(missing, ProfileError::Missing(_)), "{id}: {missing}");
    }
    let bad = error(&written(Some(("build_identity.model", json!("a\nro.debuggable=1")))));
    assert!(matches!(bad, ProfileError::Field { .. }), "{bad}");
}
