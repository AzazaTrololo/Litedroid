use litedroid_profiles::{NetworkType, Profile, builtin};

const GOOD: &str = include_str!("../../../profiles/pixel8.toml");

fn error(from: &str, to: &str) -> String {
    assert!(GOOD.contains(from), "test is out of date: {from}");
    Profile::parse(&GOOD.replace(from, to)).unwrap_err().to_string()
}

#[test]
fn reads_a_complete_profile() {
    let profile = Profile::parse(GOOD).unwrap();
    assert_eq!(profile.device.model, "Pixel 8");
    assert_eq!((profile.screen.width, profile.screen.height), (1080, 2400));
    assert!(profile.supports(17));
    assert!(!profile.supports(13));
    assert!(profile.supports(18) && !profile.had(18), "newer is allowed, but it is known");
}

#[test]
fn rejects_values_that_would_corrupt_properties() {
    assert!(error("\"Pixel 8\"", "\"Pixel\\nro.debuggable=1\"").contains("model"));
    assert!(error("\"Pixel 8\"", "\"\"").contains("model"));
    assert!(error("brand = \"google\"", "brand = \"goo/gle\"").contains("brand"));
    assert!(error("device = \"shiba\"", "device = \"shi:ba\"").contains("device"));
    // These get into commands for the engine and for Android.
    for field in ["platform", "bootloader", "radio"] {
        for value in ["", "a b", "a\\nb", "a;b", "a=b", &"a".repeat(92)] {
            let line = format!("[device]\n{field} = \"{value}\"");
            assert!(error("[device]", &line).contains(field), "{field} {value}");
        }
    }
}

#[test]
fn a_model_that_knows_more_completes_an_older_description() {
    let more = "[device]\nplatform = \"zuma\"\nbootloader = \"b-1\"\nradio = \"r-1,r-1\"";
    let newer =
        GOOD.replace("[device]", more).replace("ram_mb = 8192", "ram_mb = 8192\ncpu_mhz = 2914");
    let named = "type = \"light\"\nrange = 60000.0";
    let newer = Profile::parse(&newer.replace("type = \"light\"", named)).unwrap();
    let mut old = Profile::parse(GOOD).unwrap();
    old.screen.dpi = None;
    assert_eq!(old.clone().completed_by(&newer), newer);
    // What it knows itself stays.
    old.device.bootloader = Some("b-0".into());
    old.sensors.truncate(1);
    old.sensors[0].resolution = Some(0.5);
    let done = old.clone().completed_by(&newer);
    assert_eq!((&done.device.bootloader, &done.sensors), (&old.device.bootloader, &old.sensors));
    assert_eq!(done.device.radio, newer.device.radio);
}

#[test]
fn rejects_numbers_no_phone_has() {
    assert!(error("[screen]", "[screen]\ndpi = 5").contains("dpi"));
    assert!(error("ram_mb = 8192", "ram_mb = 8192\ncpu_mhz = 3207000").contains("cpu_mhz"));
    for (line, field) in [
        ("range = 0.0", "range"),
        ("range = inf", "range"),
        ("resolution = -1.0", "resolution"),
        ("min_delay_us = 1000", "min_delay_us"),
    ] {
        let sensor = format!("type = \"light\"\n{line}");
        assert!(error("type = \"light\"", &sensor).contains(field), "{line}");
    }
}

#[test]
fn rejects_impossible_or_incomplete_profiles() {
    assert!(error("width = 1080", "width = 10").contains("width"));
    assert!(error("density = 420", "density = 5").contains("density"));
    assert!(error("android = [14, 15, 16, 17]", "android = []").contains("android"));
    assert!(error("id = \"pixel8\"", "id = \"../x\"").contains("id"));
    assert!(error("[screen]", "[screen]\nwidht = 1").contains("widht"));
}

#[test]
fn builtin_profiles_are_valid_and_unique() {
    let profiles = builtin();
    let mut ids: Vec<_> = profiles.iter().map(|p| p.device.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), profiles.len());
    // A profile that does not parse is left out, so count the files.
    let files = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../profiles")).unwrap();
    assert_eq!(profiles.len(), files.count());
    assert!(profiles.iter().all(|p| p.had(17)));
}

#[test]
fn builtin_profiles_know_their_hardware() {
    for profile in builtin() {
        let id = &profile.device.id;
        assert!(profile.sensors.len() >= 9, "{id}");
        assert_eq!(profile.sensors(), profile.sensors, "{id}");
        assert!(profile.battery.as_ref().is_some_and(|b| b.capacity_mah.is_some()), "{id}");
        assert!(profile.hardware.as_ref().is_some_and(|h| h.storage_gb.is_some()), "{id}");
        let screen = &profile.screen;
        assert!(screen.corner_radius.is_some() || screen.emulation.is_some(), "{id}");
    }
}

const STATE: &str = r#"
[sim]
operator = "Kyivstar"
numeric = "25503"
number = "+380441234567"

[network]
type = "lte"

[locale]
language = "uk-UA"
timezone = "Europe/Kyiv"
"#;

#[test]
fn reads_the_optional_state_of_the_phone() {
    let profile = Profile::parse(&format!("{GOOD}{STATE}")).unwrap();
    assert_eq!(profile.sim.as_ref().unwrap().numeric, "25503");
    assert_eq!(profile.network.as_ref().unwrap().kind, NetworkType::Lte);
    assert_eq!(profile.locale.as_ref().unwrap().timezone.as_deref(), Some("Europe/Kyiv"));
}

#[test]
fn a_profile_with_only_the_basics_is_enough() {
    // Phones made before these fields existed keep such a copy.
    let old = r#"
        [device]
        id = "x"
        manufacturer = "X"
        brand = "x"
        model = "X 1"
        name = "x"
        device = "x"
        android = [17]
        source = "test"
        [screen]
        width = 720
        height = 1600
        density = 320
    "#;
    let profile = Profile::parse(old).unwrap();
    assert!(profile.sim.is_none() && profile.screen.cutout.is_none());
    assert_eq!((profile.storage_gb(), profile.battery_mah()), (256, 5000));
    assert!(profile.sensors().iter().any(|sensor| sensor.kind == "accelerometer"));
}

#[test]
fn a_phone_can_get_a_number_of_its_own() {
    let number = |profile: &Profile| profile.sim.clone().unwrap().number.unwrap();
    // Without a card in the profile it stays the one of Google's image.
    let plain = Profile::parse(GOOD).unwrap().with_number("+38 (067) 123-45-67").unwrap();
    assert_eq!(number(&plain), "+380671234567");
    assert_eq!(plain.sim.clone().unwrap().numeric, "310260");
    let own = Profile::parse(&format!("{GOOD}{STATE}")).unwrap().with_number("0671234567").unwrap();
    assert_eq!((number(&own).as_str(), own.sim.unwrap().numeric.as_str()), ("0671234567", "25503"));
    for bad in ["", "12", "+38o671234567", "1234567890123456", "12; reboot", "+"] {
        let error = Profile::parse(GOOD).unwrap().with_number(bad).unwrap_err().to_string();
        assert!(error.contains("number"), "{bad}: {error}");
    }
}

#[test]
fn rejects_impossible_state() {
    let bad = |from: &str, to: &str| {
        let text = format!("{GOOD}{STATE}");
        assert!(text.contains(from), "test is out of date: {from}");
        Profile::parse(&text.replace(from, to)).unwrap_err().to_string()
    };
    assert!(bad("[battery]", "[battery]\nlevel = 101").contains("level"));
    assert!(bad("[battery]\ncapacity_mah = 4", "[battery]\ncapacity_mah = 40").contains("mah"));
    assert!(bad("storage_gb = 256", "storage_gb = 200").contains("storage_gb"));
    assert!(bad("type = \"light\"", "type = \"smell\"").contains("type"));
    assert!(bad("\"TMD3719 Ambient Light\"", "\"TMD\\t1\"").contains("name"));
    assert!(bad("\"MEMSIC\"", "\"\"").contains("vendor"));
    assert!(bad("\"25503\"", "\"2550\"").contains("numeric"));
    assert!(bad("\"25503\"", "\"25503a\"").contains("numeric"));
    assert!(bad("\"Kyivstar\"", "\"<b>\"").contains("operator"));
    assert!(bad("\"+380441234567\"", "\"12; reboot\"").contains("number"));
    assert!(bad("\"uk-UA\"", "\"uk; reboot\"").contains("language"));
    assert!(bad("\"Europe/Kyiv\"", "\"Europe Kyiv\"").contains("timezone"));
    assert!(bad("\"pixel_8\"", "\"pixel 8\"").contains("emulation"));
    assert!(bad("refresh_hz = 120", "refresh_hz = 1").contains("refresh_hz"));
    assert!(bad("\"lte\"", "\"6g\"").contains("6g"));
}

#[test]
fn the_graphics_card_is_named_like_a_driver_does() {
    for profile in builtin() {
        let gpu = profile.gpu.as_ref().unwrap_or_else(|| panic!("{}", profile.device.id));
        assert!(!gpu.renderer.contains("Emulator") && !gpu.vendor.is_empty());
    }
    assert!(error("\"Mali-G715\"", "\"\"").contains("renderer"));
    assert!(error("\"Mali-G715\"", "\"Mali\\n\"").contains("renderer"));
    assert!(
        error("vendor = \"ARM\"", &format!("vendor = \"{}\"", "x".repeat(128))).contains("vendor")
    );
    for version in ["3.2", "OpenGL ES 2.0", "OpenGL ES 3.x"] {
        let wrong = format!("vendor = \"ARM\"\nversion = \"{version}\"");
        assert!(error("vendor = \"ARM\"", &wrong).contains("version"), "{version}");
    }
}
