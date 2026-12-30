//! The program itself runs on Android only, see `tools/probe/check.py`.

#[path = "../dress/battery.rs"]
mod battery;
#[path = "../dress/sensors.rs"]
mod sensors;

use battery::{moment, values};
use litedroid_engine::dress::{self, Model};
use sensors::{Numbers, Sensor, rename};

const ACCELEROMETER: &str = "Goldfish 3-axis Accelerometer";
const LIGHT: &str = "Goldfish Light sensor";
const MAKER: &str = "The Android Open Source Project";
const TEXTS: usize = 0x1000;
const CODE: usize = 0x2000;
/// Range with resolution, and milliwatts with the shortest delay, of all sensors.
const NUMBERS: usize = 0x11c0;
/// Where the made-up function for texts stands.
const CALL: usize = CODE + 0x800;

/// A library like the engine's: texts, then code that takes a name and then
/// the maker from a register. `tight` leaves no unused bytes behind either.
fn library(tight: bool) -> Vec<u8> {
    let mut file = vec![0; 0x3000];
    file[..5].copy_from_slice(b"\x7fELF\x02");
    file[32] = 64;
    file[56] = 2;
    let (texts, code) = if tight { (0x1000, 0x1000) } else { (0x200, 0x900) };
    for (index, (flags, offset, size)) in
        [(4_u32, TEXTS, texts), (5, CODE, code)].into_iter().enumerate()
    {
        let header = &mut file[64 + index * 56..][..56];
        header[0] = 1;
        header[4..8].copy_from_slice(&flags.to_le_bytes());
        for (at, value) in [(8, offset), (16, offset), (32, size), (40, size)] {
            header[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
    let mut at = TEXTS + 1;
    let mut places = Vec::new();
    for text in [ACCELEROMETER, LIGHT, MAKER] {
        file[at..at + text.len()].copy_from_slice(text.as_bytes());
        places.push(at);
        at += text.len() + 1;
    }
    let mut code = CODE;
    let mut put = |bytes: &[u8], target: usize| {
        file[code..code + bytes.len()].copy_from_slice(bytes);
        code += bytes.len();
        let distance = target as i32 - (code as i32 + 4);
        file[code..code + 4].copy_from_slice(&distance.to_le_bytes());
        code += 4;
    };
    for (index, name) in places[..2].iter().enumerate() {
        put(&[0x48, 0x8d, 0x35], *name);
        put(&[0xe8], CALL);
        put(&[0x48, 0x8d, 0x3d], 0x2f00);
        if index == 0 {
            put(&[0x4c, 0x8d, 0x35], places[2]);
        }
        put(&[0x4c, 0x89, 0xf6, 0xe8], CALL);
        put(&[0xf2, 0x0f, 0x10, 0x05], NUMBERS);
        put(&[0xf2, 0x0f, 0x11, 0x05], 0x2f40);
        put(&[0xf2, 0x0f, 0x10, 0x05], NUMBERS + 16);
        put(&[0x0f, 0x11, 0x05], 0x2f48);
    }
    for (at, value) in [(0, 39.3_f32), (4, 0.5), (16, 3.0)] {
        file[NUMBERS + at..][..4].copy_from_slice(&value.to_le_bytes());
    }
    file[NUMBERS + 20..][..4].copy_from_slice(&10_000_i32.to_le_bytes());
    file
}

/// The numbers each sensor gets: range, resolution, power and delay.
fn numbers(file: &[u8]) -> Vec<(f32, f32, f32, i32)> {
    let loads = (CODE..CALL).filter(|at| file[*at..].starts_with(&[0xf2, 0x0f, 0x10, 0x05]));
    let four = |at: usize| -> [u8; 4] { file[at..at + 4].try_into().unwrap() };
    let pairs: Vec<_> = loads
        .map(|at| (at as i64 + 8 + i64::from(i32::from_le_bytes(four(at + 4)))) as usize)
        .map(|at| (four(at), four(at + 4)))
        .collect();
    let number = f32::from_le_bytes;
    let all = pairs.chunks(2).map(|both| {
        let [(range, step), (power, delay)] = both else { panic!("a load is missing") };
        (number(*range), number(*step), number(*power), i32::from_le_bytes(*delay))
    });
    all.collect()
}

/// Follow the code as a processor would: every text that reaches the call.
fn texts(file: &[u8]) -> Vec<String> {
    let distance = |at: usize| {
        let distance = i32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        (at as i64 + 4 + i64::from(distance)) as usize
    };
    let (mut at, mut back, mut text, mut maker, mut seen) = (CODE, 0, 0, 0, Vec::new());
    loop {
        match file[at..] {
            [0x48, 0x8d, 0x35, ..] => (text, at) = (distance(at + 3), at + 7),
            [0x4c, 0x8d, 0x35, ..] => (maker, at) = (distance(at + 3), at + 7),
            [0x48, 0x8d, 0x3d, ..] => at += 7,
            [0x4c, 0x89, 0xf6, ..] => (text, at) = (maker, at + 3),
            [0x0f, 0x1f, 0x00, ..] => at += 3,
            [0xf2, 0x0f, ..] => at += 8,
            [0x0f, 0x11, 0x05, ..] => at += 7,
            [0xe8, ..] => (back, at) = (at + 5, distance(at + 1)),
            [0xe9, ..] => at = distance(at + 1),
            _ => return seen,
        }
        if at == CALL {
            let bytes = file[text..].iter().take_while(|byte| **byte != 0).copied().collect();
            seen.push(String::from_utf8(bytes).unwrap());
            at = back;
        }
    }
}

fn sensor<'a>(kind: &'a str, name: &'a str, vendor: &'a str) -> Sensor<'a> {
    Sensor { kind, name, vendor, numbers: Numbers::default() }
}

#[test]
fn every_sensor_gets_a_name_and_a_maker_of_its_own() {
    let mut file = library(false);
    assert_eq!(texts(&file), [ACCELEROMETER, MAKER, LIGHT, MAKER]);
    let long = "A light sensor with a name longer than the engine's";
    let both = [
        sensor("light", long, "Sitronix"),
        sensor("accelerometer", "LSM6DSVTR Accelerometer", "STM"),
        sensor("heartbeat", "Nobody has this one", "Nobody"),
    ];
    assert_eq!(rename(&mut file, &both), 2);
    assert_eq!(texts(&file), ["LSM6DSVTR Accelerometer", "STM", long, "Sitronix"]);
}

#[test]
fn a_sensor_gets_the_numbers_of_the_real_one_and_keeps_those_nobody_knows() {
    let mut file = library(false);
    let stock = (39.3, 0.5, 3.0, 10_000);
    assert_eq!(numbers(&file), [stock, stock]);
    let real = Numbers { range: Some(78.4532), resolution: Some(0.0023942017), delay: Some(8000) };
    let accelerometer = Sensor { numbers: real, ..sensor("accelerometer", "LSM6DSVTR", "STM") };
    let light = Numbers { range: Some(60000.0), ..Numbers::default() };
    let light = Sensor { numbers: light, ..sensor("light", "STK33F11 Light", "Sitronix") };
    assert_eq!(rename(&mut file, &[accelerometer, light]), 2);
    let expected = [(78.4532, 0.0023942017, 3.0, 8000), (60000.0, 0.5, 3.0, 10_000)];
    assert_eq!(numbers(&file), expected);
    assert_eq!(texts(&file), ["LSM6DSVTR", "STM", "STK33F11 Light", "Sitronix"]);

    // Both share these numbers, so without room for more they have to stay.
    let mut file = library(true);
    assert_eq!(rename(&mut file, &[accelerometer]), 1);
    assert_eq!(numbers(&file), [stock, stock]);
}

#[test]
fn without_unused_bytes_names_go_over_the_old_ones() {
    let mut file = library(true);
    let both = [
        sensor("accelerometer", "LSM6DSVTR Accelerometer", "STM"),
        sensor("light", "A light sensor with a long name", "Sitronix"),
    ];
    assert_eq!(rename(&mut file, &both), 2);
    assert_eq!(texts(&file), ["LSM6DSVTR Accelerometer", "STM", "A light sensor with a", "STM"]);

    let mut file = library(true);
    assert_eq!(rename(&mut file, &[sensor("light", "Lightlightlightlightlight", "Sitronix")]), 0);
    assert_eq!(texts(&file)[2], LIGHT);
}

#[test]
fn an_unknown_library_stays_as_it_is() {
    for mut file in [Vec::new(), b"\x7fELF\x02".to_vec(), vec![7; 5000]] {
        let before = file.clone();
        assert_eq!(rename(&mut file, &[sensor("light", "x", "y")]), 0);
        assert_eq!(file, before);
    }
}

#[test]
fn a_battery_tells_what_its_level_means() {
    let value = |level, charging, name: &str| {
        let values = values(4900, level, charging);
        values.into_iter().find(|(known, _)| *known == name).unwrap().1
    };
    assert_eq!(value(50, false, "charge_counter"), 2_450_000);
    assert_eq!(value(50, false, "charge_full"), 4_900_000);
    // Millionths of a volt; a lithium battery is empty at about 3.4 V.
    let volts = [0, 20, 48, 80, 100].map(|level| value(level, false, "voltage_now"));
    assert!(volts.is_sorted(), "{volts:?}");
    assert!((3_300_000..3_500_000).contains(&volts[0]), "{volts:?}");
    // A real one with 48 % told 3.885 V.
    assert!((3_800_000..3_950_000).contains(&volts[2]), "{volts:?}");
    assert!((4_250_000..4_500_000).contains(&volts[4]), "{volts:?}");
    assert!(value(48, true, "voltage_now") > volts[2]);
    // Android counts what leaves the battery below zero.
    assert!(value(48, false, "current_now") < 0 && value(48, true, "current_now") > 0);
    assert!((250..400).contains(&value(48, false, "temp")));
}

fn put_on(model: &Model, path: &str) -> String {
    let files = dress::files(model);
    let file = files.into_iter().find(|file| file.path == path).expect(path);
    String::from_utf8(file.data).unwrap()
}

#[test]
fn a_phone_of_another_maker_does_not_promise_what_only_google_has() {
    let features = |google| {
        put_on(&Model { google, ..Model::default() }, "litedroid/etc/permissions/zz_litedroid.xml")
    };
    for (google, wanted) in [(true, false), (false, true)] {
        let features = features(google);
        assert!(features.contains("<unavailable-feature name=\"android.hardware.uwb\"/>"));
        assert_eq!(features.contains("GOOGLE_EXPERIENCE"), wanted, "{google}");
    }
}

#[test]
fn android_finds_no_keyboard_but_every_key_still_works() {
    let keys = put_on(&Model::default(), "litedroid/usr/keylayout/litedroid.kl");
    let characters = put_on(&Model::default(), "litedroid/usr/keychars/litedroid.kcm");
    let key = |name: &str| keys.lines().any(|line| line.split_whitespace().nth(2) == Some(name));
    assert!(!key("Q") && !key("DPAD_CENTER"));
    for name in ["RO", "W", "HOME", "BACK", "DPAD_LEFT", "ENTER", "DEL", "VOLUME_UP", "POWER"] {
        assert!(key(name), "{name}");
    }
    let moved = characters.split("key RO {").nth(1).unwrap().split('}').next().unwrap();
    assert!(moved.contains("'q'") && moved.contains("'Q'"));
    assert!(!characters.contains("key Q {"));
}

#[test]
fn the_program_learns_the_model() {
    let sensor = |kind: &str, name: &str, vendor: &str| dress::Sensor {
        kind: kind.into(),
        name: name.into(),
        vendor: vendor.into(),
        ..dress::Sensor::default()
    };
    let light = sensor("light", "STK33F11 Light", "Sitronix");
    let barometer = dress::Sensor {
        range: Some(1100.0),
        resolution: Some(0.00015625),
        min_delay_us: Some(80_000),
        ..sensor("barometer", "BMP580", "Bosch")
    };
    let sensors = vec![light, barometer];
    let model = Model { battery_mah: 4900, sensors, ..Model::default() };
    let text = put_on(&model, "litedroid/model");
    let lines: Vec<&str> = text.lines().collect();
    let expected = [
        "battery\t4900",
        "sensor\tlight\tSTK33F11 Light\tSitronix\t-\t-\t-",
        "sensor\tbarometer\tBMP580\tBosch\t1100\t0.00015625\t80000",
    ];
    assert_eq!(lines, expected);
}

#[test]
fn the_current_changes_all_the_time_but_keeps_its_average() {
    let now =
        |average| (0..30_000_u32).map(move |n| moment(average, n.wrapping_mul(2_654_435_761)));
    let used: Vec<i64> = now(-376_923).collect();
    // A real one with this average took 148 to 865 mA in five seconds.
    assert!(used.iter().all(|current| (-900_000..-140_000).contains(current)));
    let mean = used.iter().sum::<i64>() / used.len() as i64;
    assert!((-410_000..-340_000).contains(&mean), "{mean}");
    let pairs = used.windows(2).filter(|pair| pair[0] == pair[1]).count();
    assert!(pairs < 100, "{pairs} times the same twice");
    assert!(now(1_600_000).all(|current| (1_550_000..1_650_000).contains(&current)));
    assert_eq!(moment(0, 7), 0);
}

#[test]
fn a_copy_of_the_program_stays_for_the_battery() {
    let text = put_on(&Model::default(), "litedroid/etc/init/litedroid.rc");
    assert!(text.starts_with("service litedroid-battery ") && text.contains("dress breathe\"\n"));
    // It needs the files that the first one makes.
    let (late, stays) = (text.find("dress late").unwrap(), text.find("start litedroid-b").unwrap());
    assert!(late < stays);
}

#[test]
fn the_modem_and_the_processor_are_those_of_the_model() {
    let radio = Some("A566BXXSBCZK3,A566BXXSBCZK3".to_string());
    let model = Model { radio, cpu_mhz: Some(3207), ..Model::default() };
    // Android does not let the files of the vendor see this property.
    let rules = "litedroid/product/init/litedroid.rc";
    let rule = "\non property:gsm.version.baseband=1.0.0.0\n    \
                setprop gsm.version.baseband A566BXXSBCZK3,A566BXXSBCZK3\n";
    assert!(put_on(&model, rules).contains(rule), "{}", put_on(&model, rules));
    // When its service starts again, Android changes only the part of the first SIM card.
    let again = "\non property:gsm.version.baseband=1.0.0.0,A566BXXSBCZK3\n    \
                 setprop gsm.version.baseband A566BXXSBCZK3,A566BXXSBCZK3\n";
    assert!(put_on(&model, rules).ends_with(again), "{}", put_on(&model, rules));
    let one = Model { radio: Some("g5300".to_string()), ..Model::default() };
    assert_eq!(put_on(&one, rules).matches("on property").count(), 1);
    assert!(dress::LAID.contains(&("/metadata/litedroid/product", "/product/etc")));
    assert!(put_on(&model, "litedroid/model").contains("\ncpu\t3207000\n"));
    assert!(!put_on(&Model::default(), "litedroid/model").contains("cpu"));
    // The folder is there all the same: Android stops if it cannot lay it over.
    assert!(!put_on(&Model::default(), rules).contains("baseband"));
}

#[test]
fn a_phone_has_an_earpiece_and_no_radio() {
    let text = put_on(&Model::default(), "litedroid/etc/primary_audio_policy_configuration.xml");
    assert!(text.contains("<item>Earpiece</item>") && text.contains("AUDIO_DEVICE_OUT_EARPIECE"));
    assert!(text.contains("<defaultOutputDevice>Speaker</defaultOutputDevice>"));
    assert!(!text.contains("FM"));
}

#[test]
fn a_large_phone_gives_one_app_as_much_memory_as_a_real_one() {
    let start = |large_heap_mb| {
        put_on(&Model { large_heap_mb, ..Model::default() }, "litedroid/etc/init/litedroid.rc")
    };
    assert!(
        start(Some(512))
            .ends_with("start litedroid-battery\n    setprop dalvik.vm.heapsize 512m\n")
    );
    assert!(!start(None).contains("heapsize"));
}

#[test]
fn android_itself_learns_the_battery_and_the_corners() {
    let model = Model { battery_mah: 4000, corner_radius: 122, ..Model::default() };
    let files = dress::files(&model);
    let package =
        files.into_iter().find(|file| file.path.ends_with("/litedroid.apk")).unwrap().data;
    let has = |part: &[u8]| package.windows(part.len()).any(|bytes| bytes == part);
    assert!(has(b"04000") && !has(b"98765"));
    assert!(has(&[8, 0, 0, 5, 0, 122, 0, 0]) && !has(&[8, 0, 0, 5, 0, 0x39, 0x30, 0]));

    // The archive is whole: every file in it has the sum it says.
    let mut at = 0;
    for name in ["AndroidManifest.xml", "res/xml/power_profile.xml", "resources.arsc"] {
        let number = |at: usize| u32::from_le_bytes(package[at..at + 4].try_into().unwrap());
        assert_eq!(package[at..at + 4], *b"PK\x03\x04", "{name}");
        let extra = usize::from(package[at + 28]) + usize::from(package[at + 29]) * 256;
        let (sum, size) = (number(at + 14), number(at + 22) as usize);
        assert_eq!(package[at + 30..at + 30 + name.len()], *name.as_bytes());
        let data = at + 30 + name.len() + extra;
        assert_eq!(crc32fast::hash(&package[data..data + size]), sum, "{name}");
        at = data + size;
    }
}
