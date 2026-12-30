use litedroid_profiles::{Profile, collect};

/// What a Pixel 8 with Android 17 says, as recorded. What stands between
/// `storage` and the battery is made up.
const PIXEL: &str = "\
ro.product.manufacturer=Google
ro.product.brand=google
ro.product.model=Pixel 8
ro.product.name=shiba
ro.product.device=shiba
ro.product.board=shiba
ro.soc.manufacturer=Google
ro.soc.model=Tensor G3
ro.product.first_api_level=34
ro.build.version.sdk=37
ro.product.marketname=
ro.config.marketing_name=
Physical size: 1080x2400
Physical density: 420
MemTotal:        7731200 kB
width=1080, height=2400, fps=60.000004
width=1080, height=2400, fps=120.00001
displayWidth=1080 displayHeight=2400 physicalDisplayWidth=1080 physicalDisplayHeight=2400 density={2.625} cutoutSpec={m 576,65.75 a 36.25,36.25 0 0 0 -72.5,0 36.25,36.25 0 0 0 72.5,0 z @left}
position=TopLeft, radius=0
position=TopLeft, radius=102
storage=233472000
ro.board.platform=zuma
ro.bootloader=ripcurrent-17.0-14821930
gsm.version.baseband=g5300i-260611-260702-B-14690077,g5300i-260611-260702-B-14690077
cpu=2914000
density 420, 428.625 x 427.789 dpi
Estimated battery capacity: 4485
0x00000001) ICM45631 Accelerometer    | InvenSense      | ver: 1 | type: android.sensor.accelerometer(1) | perm: n/a | flags: 0x00000000
0x00000002) ICM45631 Accelerometer 2  | InvenSense      | ver: 1 | type: android.sensor.accelerometer(1) | perm: n/a | flags: 0x00000001
0x0000000e) MMC5616 Magnetometer-Uncalibrated | memsic  | ver: 1 | type: android.sensor.magnetic_field_uncalibrated(14) | perm: n/a | flags: 0x00000000
0x00000006) ICP20100 Pressure Sensor  | InvenSense      | ver: 1 | type: android.sensor.pressure(6) | perm: n/a | flags: 0x00000000
0x00000013) Step Counter              | Google          | ver: 1 | type: android.sensor.step_counter(19) | perm: n/a | flags: 0x00000002
";

fn changed(pairs: &[(&str, &str)]) -> String {
    pairs.iter().fold(PIXEL.to_string(), |text, (old, new)| {
        assert!(text.contains(old), "{old}");
        text.replace(old, new)
    })
}

#[test]
fn a_phone_becomes_a_profile() {
    let profile = collect::profile(PIXEL).unwrap();
    let device = &profile.device;
    assert_eq!((device.id.as_str(), device.model.as_str()), ("google-pixel-8", "Pixel 8"));
    assert_eq!((device.brand.as_str(), device.name.as_str()), ("google", "shiba"));
    assert_eq!(device.board.as_deref(), Some("shiba"));
    assert_eq!(device.soc_model.as_deref(), Some("Tensor G3"));
    assert_eq!(device.android, [14, 15, 16, 17]);
    let screen = &profile.screen;
    assert_eq!((screen.width, screen.height, screen.density), (1080, 2400, 420));
    assert_eq!(screen.refresh_hz, Some(120));
    assert!(screen.cutout.as_ref().unwrap().starts_with("m 576,65.75 a 36.25,36.25"));
    // The system keeps a part of the memory, the box says 8 GB and 256 GB.
    let hardware = profile.hardware.as_ref().unwrap();
    assert_eq!((hardware.ram_mb, hardware.storage_gb), (8192, Some(256)));
    assert_eq!(screen.corner_radius, Some(102));
    assert_eq!((screen.dpi, hardware.cpu_mhz), (Some(428), Some(2914)));
    assert_eq!(device.platform.as_deref(), Some("zuma"));
    assert_eq!(device.bootloader.as_deref(), Some("ripcurrent-17.0-14821930"));
    assert!(device.radio.as_ref().unwrap().starts_with("g5300i-260611-260702-B-14690077,g53"));
    let battery = profile.battery.as_ref().unwrap();
    assert_eq!((battery.capacity_mah, battery.level), (Some(4485), None));
    let sensors: Vec<_> =
        profile.sensors.iter().map(|sensor| (&*sensor.kind, &*sensor.name)).collect();
    let wanted = [
        ("accelerometer", "ICM45631 Accelerometer"),
        ("magnetometer-uncalibrated", "MMC5616 Magnetometer-Uncalibrated"),
        ("barometer", "ICP20100 Pressure Sensor"),
    ];
    assert_eq!(sensors, wanted);
    assert_eq!(profile.sensors[0].vendor, "InvenSense");
    assert_eq!(Profile::parse(&profile.to_toml().unwrap()).unwrap(), profile);
}

#[test]
fn a_phone_that_hides_its_firmware_is_a_profile_all_the_same() {
    let text = changed(&[
        ("ro.bootloader=ripcurrent-17.0-14821930", "ro.bootloader=unknown"),
        ("ro.board.platform=zuma", "ro.board.platform="),
        ("gsm.version.baseband=g5300i", "gsm.version.baseband=a b;reboot"),
        ("cpu=2914000", "cpu="),
        ("density 420, 428.625 x 427.789 dpi", "density 420, ? dpi"),
    ]);
    let profile = collect::profile(&text).unwrap();
    let device = &profile.device;
    assert_eq!((&device.bootloader, &device.platform, &device.radio), (&None, &None, &None));
    assert_eq!((profile.screen.dpi, profile.hardware.unwrap().cpu_mhz), (None, None));
}

#[test]
fn the_name_from_the_shop_is_used_where_the_phone_knows_it() {
    let text = changed(&[
        ("ro.product.manufacturer=Google", "ro.product.manufacturer=Xiaomi"),
        ("ro.product.brand=google", "ro.product.brand=Redmi"),
        ("ro.product.model=Pixel 8", "ro.product.model=25098RA98G"),
        ("ro.product.marketname=", "ro.product.marketname=Redmi Note 15 5G"),
    ]);
    let device = collect::profile(&text).unwrap().device;
    assert_eq!((device.id.as_str(), device.model.as_str()), ("redmi-note-15-5g", "25098RA98G"));
}

/// Samsung draws a smaller picture by default, but the model is what it is.
#[test]
fn a_changed_resolution_does_not_change_the_model() {
    let text = changed(&[
        ("Physical size: 1080x2400", "Physical size: 1440x3120\nOverride size: 1080x2340"),
        ("Physical density: 420", "Physical density: 600\nOverride density: 450"),
        (
            "width=1080, height=2400, fps=60.000004",
            "width=1440, height=3120, fps=60.0\nwidth=1440, height=3120, fps=96.0",
        ),
        ("physicalDisplayWidth=1080 physicalDisplayHeight=2400", ""),
    ]);
    let screen = collect::profile(&text).unwrap().screen;
    assert_eq!((screen.width, screen.height, screen.density), (1440, 3120, 600));
    assert_eq!(screen.refresh_hz, Some(96), "the other modes are for another size");
    assert_eq!(screen.cutout, None, "it is drawn for another size as well");
}

/// Before Android 12 there is no path, only the box around the camera.
#[test]
fn an_older_phone_is_described_as_far_as_it_answers() {
    let path = PIXEL.lines().find(|line| line.contains("cutoutSpec")).unwrap();
    let text = changed(&[
        ("ro.product.first_api_level=34", "ro.product.first_api_level=29"),
        ("ro.build.version.sdk=37", "ro.build.version.sdk=30"),
        ("ro.soc.manufacturer=Google", "ro.soc.manufacturer="),
        ("ro.soc.model=Tensor G3", "ro.soc.model="),
        (path, "boundingRect=Rect(480, 0 - 600, 90)"),
    ]);
    let profile = collect::profile(&text).unwrap();
    assert_eq!(profile.device.android, [10, 11]);
    assert!(profile.device.soc_manufacturer.is_none() && profile.device.soc_model.is_none());
    assert_eq!(profile.screen.cutout.as_deref(), Some("M -60,0 H 60 V 90 H -60 Z"));
    assert!(profile.supports(17), "newer than it ever had, but good for a test");

    let none = changed(&[(path, "boundingRect=Rect(0, 0 - 0, 0)")]);
    assert_eq!(collect::profile(&none).unwrap().screen.cutout, None);
}

#[test]
fn what_is_missing_is_named() {
    for (line, named) in [
        ("ro.product.model=Pixel 8", "ro.product.model"),
        ("Physical size: 1080x2400", "wm size"),
        ("ro.build.version.sdk=37", "ro.build.version.sdk"),
    ] {
        let error = collect::profile(&changed(&[(line, "")])).unwrap_err().to_string();
        assert!(error.contains(named), "{error}");
    }
}

#[test]
fn nothing_personal_is_asked() {
    let asked = collect::QUESTIONS.to_lowercase();
    for word in ["serial", "imei", "iccid", "android_id", "account", "settings", "pm ", "uniqueid"]
    {
        assert!(!asked.contains(word), "{word}");
    }
    for word in [" > ", ">>", "setprop", " rm ", "\nrm ", "svc ", " put ", "install"] {
        assert!(!asked.contains(word), "it must only read: {word}");
    }
}

#[test]
fn every_version_of_android_has_its_name() {
    for (api, android) in [(23, 6), (24, 7), (26, 8), (27, 8), (28, 9), (31, 12), (33, 13)] {
        let first = format!("ro.product.first_api_level={api}");
        let answers = changed(&[("ro.product.first_api_level=34", &first)]);
        assert_eq!(collect::profile(&answers).unwrap().device.android[0], android, "API {api}");
    }
}

#[test]
fn a_plus_in_the_name_makes_another_model() {
    let id = |name: &str| {
        let shop = format!("ro.product.marketname={name}");
        let answers = changed(&[("ro.product.marketname=", &shop)]);
        collect::profile(&answers).unwrap().device.id
    };
    assert_eq!(id("Redmi Note 13 Pro 5G"), "google-redmi-note-13-pro-5g");
    assert_eq!(id("Redmi Note 13 Pro+ 5G"), "google-redmi-note-13-pro-plus-5g");
}

#[test]
fn a_cutout_nobody_can_draw_does_not_spoil_the_rest() {
    let answers = changed(&[("m 576,65.75 a", "m 576,65.75;a")]);
    let profile = collect::profile(&answers).unwrap();
    assert_eq!((profile.device.model.as_str(), profile.screen.cutout), ("Pixel 8", None));
}

fn gpu(answer: &str) -> Option<(String, String, Option<String>)> {
    let gpu = collect::profile(&format!("{PIXEL}{answer}\n")).unwrap().gpu?;
    Some((gpu.vendor, gpu.renderer, gpu.version))
}

#[test]
fn a_phone_tells_its_graphics_card() {
    assert_eq!(gpu(""), None);
    let some = |vendor: &str, renderer: &str, version: Option<&str>| {
        Some((vendor.to_string(), renderer.to_string(), version.map(Into::into)))
    };
    let told = "GLES: ARM, Mali-G715, OpenGL ES 3.2 v1.r32p1-01eac0.1234";
    assert_eq!(gpu(told), some("ARM", "Mali-G715", Some("OpenGL ES 3.2 v1.r32p1-01eac0.1234")));
    // As a Samsung with Android 17 answers a site: a comma in the maker's name.
    let (maker, xclipse) =
        ("Samsung Electronics Co., Ltd.", "ANGLE ((Samsung Xclipse 940) on Vulkan 1.3.304)");
    let told = format!("GLES: {maker}, {xclipse}, OpenGL ES 3.2 (ANGLE 2.1.1)");
    assert_eq!(gpu(&told), some(maker, xclipse, Some("OpenGL ES 3.2 (ANGLE 2.1.1)")));
    // Phones that draw with Vulkan do not mention OpenGL.
    // Android's own version of Vulkan comes first, before that of the driver.
    let vulkan = |name: &str, api: &str| {
        gpu(&format!(
            "\"apiVersion\" : 4210688.0,\n\"apiVersion\" : {api},\n\t\"deviceName\" : \"{name}\","
        ))
    };
    assert_eq!(vulkan("Mali-G715", "4206896.0"), some("ARM", "Mali-G715", None));
    assert_eq!(vulkan("Immortalis-G925", "4206896"), some("ARM", "Immortalis-G925", None));
    assert_eq!(vulkan("Adreno (TM) 750", "4206896"), some("Qualcomm", "Adreno (TM) 750", None));
    assert_eq!(vulkan("Samsung Xclipse 940", "4206896.0"), some(maker, xclipse, None));
    assert_eq!(vulkan("PowerVR D-Series", "4206896"), None, "nothing is made up");
}

#[test]
fn a_strange_graphics_card_does_not_spoil_the_rest() {
    let old = gpu("GLES: ARM, Mali-400 MP, OpenGL ES 2.0");
    assert_eq!(old, Some(("ARM".into(), "Mali-400 MP".into(), None)));
    assert_eq!(gpu("GLES: ARM, Mali\u{2122}, OpenGL ES 3.2"), None);
    assert_eq!(gpu(&format!("GLES: ARM, {}, OpenGL ES 3.2", "x".repeat(128))), None);
}

#[test]
fn storage_is_the_size_on_the_box() {
    for (kb, gb) in
        [(51_000_000_u64, 64), (112_000_000, 128), (231_000_000, 256), (472_000_000, 512)]
    {
        let answers = changed(&[("storage=233472000", &format!("storage={kb}"))]);
        assert_eq!(collect::profile(&answers).unwrap().hardware.unwrap().storage_gb, Some(gb));
    }
}

#[test]
fn a_sensor_with_a_strange_name_does_not_spoil_the_rest() {
    let answers = changed(&[
        ("ICP20100 Pressure Sensor ", "\u{6c14}\u{538b} "),
        ("battery capacity: 4485", "battery capacity: 0"),
    ]);
    let profile = collect::profile(&answers).unwrap();
    assert_eq!((profile.sensors.len(), profile.battery), (2, None));
}
