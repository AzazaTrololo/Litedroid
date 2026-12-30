use std::path::PathBuf;

use litedroid_engine::dress::Model;
use litedroid_engine::{
    Battery, Change, Engine, GoogleEngine, Gpu, Hardware, Look, Network, Operator, Place, Posture,
    Sim, discovered, gpu, guest, sim,
};

fn kyivstar(numeric: &str, number: Option<&str>) -> Sim {
    let operator = Operator { name: "Kyivstar".into(), numeric: numeric.into() };
    Sim { operator: Some(operator), number: number.map(Into::into), ..Sim::default() }
}

/// Same layout as `iccprofile_for_sim0.xml` in the Android 17 image.
const CARD: &str = r#"
<EF name="EF_ICCID" id="2FE2" structure="transparent">
  <SIMIO cmd="C0" p1="0" p2="0" p3="F" data="">144,0,6217</SIMIO>
  <SIMIO cmd="B0" p1="0" p2="0" p3="A" data="">144,0,98683081462002318379</SIMIO>
  <CCID>89860318640220133897</CCID>
</EF>
<EF name="EF_IMSI" id="6F07"><CIMI>310260000000000</CIMI></EF>
<EF name="EF_MSISDN" id="6F40">
  <SIMIO cmd="C0" p1="0" p2="0" p3="F" data="">144,0,6219</SIMIO>
  <SIMIO cmd="B2" p1="1" p2="4" p3="1C" data="">144,0,000000000000000000000000000007915155214365F7FFFFFFFFFFFF</SIMIO>
</EF>
<EF name="EF_AD" id="6FAD">
  <SIMIO cmd="C0" p1="0" p2="0" p3="F" data="">144,0,6217</SIMIO>
  <SIMIO cmd="B0" p1="0" p2="0" p3="4" data="">144,0,00000003</SIMIO>
</EF>"#;

#[test]
fn the_card_carries_operator_and_number() {
    let card = sim::card_for(CARD, &kyivstar("25503", Some("+380441234567"))).unwrap();
    assert!(card.contains("<CIMI>255030000000000</CIMI>"), "{card}");
    assert!(card.contains(r#"cmd="B0" p1="0" p2="0" p3="4" data="">144,0,00000002<"#), "{card}");
    let number = "00000000000000000000000000000791834014325476FFFFFFFFFFFF";
    assert!(card.contains(&format!("144,0,{number}<")), "{card}");
}

#[test]
fn the_stock_number_is_reproduced_byte_for_byte() {
    // Proof that the record is encoded the way Google's own file is.
    let card = sim::card_for(CARD, &kyivstar("310260", Some("+15551234567"))).unwrap();
    assert_eq!(card, CARD);
}

#[test]
fn every_card_can_have_numbers_of_its_own() {
    let own = Sim {
        iccid: Some("8901260001234567893".into()),
        subscriber: Some("1234567890".into()),
        ..Sim::default()
    };
    let card = sim::card_for(CARD, &own).unwrap();
    assert!(card.contains("<CCID>8901260001234567893</CCID>"), "{card}");
    // The same number as the card itself keeps it: swapped pairs, F at the end.
    assert!(card.contains(r#"p3="A" data="">144,0,981062001032547698F3<"#), "{card}");
    assert!(card.contains("<CIMI>310260123456789</CIMI>"), "{card}");
    let own = Sim { subscriber: own.subscriber, ..kyivstar("25503", None) };
    let card = sim::card_for(CARD, &own).unwrap();
    assert!(card.contains("<CIMI>255031234567890</CIMI>"), "{card}");
    assert_eq!(sim::card_for(CARD, &Sim::default()).unwrap(), CARD, "nothing asked, as it was");
}

#[test]
fn the_operator_list_names_our_operator() {
    let stock = "<string-array name=\"numeric_to_operator\">\n<item numeric=\"310260\">T-Mobile=TMOBILE</item>";
    let operator = kyivstar("25503", None).operator.unwrap();
    let list = sim::operators_for(stock, &operator).unwrap();
    assert!(list.contains("<item numeric=\"25503\">Kyivstar=Kyivstar</item>"), "{list}");
    assert!(sim::operators_for("something else", &operator).is_none());
}

#[test]
fn bad_values_are_refused_before_they_reach_the_phone() {
    let place = |latitude, longitude| {
        Change::Place(Place { latitude, longitude, altitude: 0.0, speed: 0.0, bearing: 0.0 })
    };
    let posture = |pitch| Change::Posture(Posture { pitch, yaw: 0.0, roll: 0.0, tremor: 0.0 });
    let look = |text: &str| Change::Look(Look { cutout: Some(text.into()), ..Look::default() });
    for bad in [
        Change::Battery(Battery { level: 101, charging: false }),
        place(91.0, 0.0),
        place(0.0, 181.0),
        place(f64::NAN, 0.0),
        posture(f32::INFINITY),
        Change::Language("uk; reboot".into()),
        Change::Language(String::new()),
        Change::Timezone("$(reboot)".into()),
        Change::Picture(Some(PathBuf::from("a.exe"))),
        look("M 0,0'; reboot"),
        Change::AccessPoint("25503; reboot".into()),
    ] {
        assert!(bad.check().is_err(), "{bad:?}");
    }
    for good in [
        Change::Battery(Battery { level: 0, charging: true }),
        place(-90.0, 180.0),
        posture(-30.0),
        Change::Language("uk-UA".into()),
        Change::Timezone("America/Argentina/Buenos_Aires".into()),
        Change::Timezone("Etc/GMT+3".into()),
        Change::Picture(Some(PathBuf::from("C:/a b/photo.JPG"))),
        Change::Picture(None),
        look("M 0,0 h -40 v 80 h 80 v -80 Z @left"),
    ] {
        assert!(good.check().is_ok(), "{good:?}");
    }
}

#[test]
fn network_types_match_the_bits_android_uses() {
    // Bit n-1 stands for TelephonyManager.NETWORK_TYPE n: LTE is 13, NR is 20.
    assert!(guest::network(Network::Lte).contains(" 1001101001110000111 "));
    assert!(guest::network(Network::FiveG).contains(" 11001101001110000111 "));
    assert!(guest::network(Network::Offline).contains("airplane-mode enable"));
}

#[test]
fn a_new_clipboard_is_noticed_on_every_android() {
    // Android 14 keeps the time out of its report, but describes the content.
    assert!(guest::CLIPBOARD_STAMP.contains("= 34 ]; then service call clipboard 5 "));
    assert!(guest::CLIPBOARD_STAMP.contains("else dumpsys clipboard "));
    // Both stamps reach the script whole, and nothing else does.
    for stamp in ["2140277770", "12-26 22:40:28.165"] {
        assert!(guest::paste(stamp).contains(&format!("!= '{stamp}' ]")), "{stamp}");
    }
    assert!(guest::paste("1'; reboot; '").contains("!= '1  ' ]"));
}

#[test]
fn a_new_language_on_android_14_is_ready_when_the_network_is_back() {
    let script = guest::language("de-DE");
    let place = |part: &str| script.find(part).unwrap_or_else(|| panic!("{part} in {script}"));
    // What was connected is known only before everything starts anew.
    let restart = place("ctl.restart zygote");
    assert!(place("was=$(net)") < restart);
    assert!(restart < place("sys.boot_completed)\" = 1"));
    assert!(place("sys.boot_completed)\" = 1") < place("[ \"$(net)\" = \"$was\" ] && break"));
}

#[test]
fn only_known_helpers_are_switched_off() {
    // Apps use the keyboard, speech, web view and services of Google.
    let script = guest::quiet();
    assert_eq!(script.matches("disable-user").count(), 1, "{script}");
    assert!(script.contains("for p in com.google.android.as.oss com.google.android.as;"));
    // Without a lasting replacement apps no longer find phone numbers in a text.
    let replaced = script.find("|| exit 0").unwrap();
    assert!(script[..replaced].contains("device_config override"), "{script}");
    assert!(script.find("disable-user").unwrap() > replaced, "{script}");
}

#[test]
fn traffic_is_spared_and_only_that_is_taken_back() {
    let script = guest::sparing(true);
    assert!(script.contains("netpolicy add restrict-background-blacklist $u"), "{script}");
    assert!(script.contains("set metered-network \"$name\" true"), "{script}");
    // Right after the first start there is no Wi-Fi yet to say this about.
    assert!(script.find("[ -n \"$(wifi)\" ] && break") < script.find("set metered-network"));
    assert!(!script.contains("exit 0;; esac"), "{script}");
    let script = guest::sparing(false);
    assert!(script.find("exit 0;; esac").unwrap() < script.find("netpolicy remove").unwrap());
    assert!(script.contains("set metered-network \"$name\" undefined"), "{script}");
}

#[test]
fn look_uses_the_ready_overlay_or_the_given_path() {
    assert_eq!(guest::look(&Look::default()), None);
    let ready = Look { emulation: Some("pixel_8".into()), ..Look::default() };
    assert!(guest::look(&ready).unwrap().contains("com.android.internal.emulation.pixel_8"));
    let own = Look { cutout: Some("M 0,0 Z".into()), ..Look::default() };
    let script = guest::look(&own).unwrap();
    assert!(script.contains("string 'M 0,0 Z'"));
    // Android drops this overlay when it reboots, so the script runs at every
    // start and must leave a cutout that is still there alone.
    assert!(script.contains("[x] com.android.shell:litedroid_cutout"), "{script}");
}

#[test]
fn a_phone_never_has_less_room_than_android_needs() {
    for (room, limit) in [(0, 1024), (30_000, 30_000), (900_000, 65_536)] {
        let script = guest::storage(room);
        assert!(script.contains(&format!("free - {limit}")), "{script}");
        // It stands inside single quotes.
        assert_eq!(script.matches('\'').count(), 2, "{script}");
    }
}

#[test]
fn a_phone_without_our_program_still_takes_its_level() {
    let script = guest::battery(Battery { level: 48, charging: true });
    assert!(script.contains("[ ! -x /metadata/litedroid/dress ] ||"), "{script}");
    assert!(script.contains("battery 48 1"), "{script}");
}

#[test]
fn finds_the_control_port_of_the_right_phone() {
    let folder = std::env::temp_dir().join(format!("litedroid-found-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).unwrap();
    write("pid_1.ini", "port.serial=5556\r\ngrpc.port=8556\r\ngrpc.token=one\r\n");
    write("pid_2.ini", "port.serial=5558\ngrpc.port=8558\ngrpc.token=two\n");
    write("pid_3.ini", "port.serial=5560\n");
    assert_eq!(discovered(&folder, 5558), Some((8558, "two".to_string())));
    assert_eq!(discovered(&folder, 5556), Some((8556, "one".to_string())));
    assert_eq!(discovered(&folder, 5560), None);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn sim_files_lie_next_to_the_ramdisk() {
    let root = std::env::temp_dir().join(format!("litedroid-sim-{}", std::process::id()));
    let list = "etc/modem_simulator/files/numeric_operator.xml";
    let source = root.join("image");
    std::fs::create_dir_all(source.join(list).parent().unwrap()).unwrap();
    std::fs::write(source.join("iccprofile_for_sim0.xml"), CARD).unwrap();
    std::fs::write(source.join(list), "<string-array><item numeric=\"1\">A=A</item>").unwrap();
    let engine = GoogleEngine::new(PathBuf::from("no-sdk"));
    let hardware = Hardware {
        width: 1080,
        height: 2400,
        dpi: 428,
        ram_mb: 2048,
        cores: 2,
        sysdir: String::new(),
        tag: String::new(),
        refresh_hz: 60,
        ramdisk_folder: root.join("phone"),
        modem: Some(source),
        sim: kyivstar("25503", None),
        model: Model::default(),
    };
    // The phone keeps a copy of its card and would not look at a new one.
    let old = root.join("phone/avd/t1.avd/modem_simulator");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("iccprofile_for_sim0.xml"), "old").unwrap();
    engine.define(&root.join("phone/avd"), "t1", &hardware).unwrap();
    assert!(!old.exists());
    let placed = root.join("phone/data/misc/modem_simulator");
    let card = std::fs::read_to_string(placed.join("iccprofile_for_sim0.xml")).unwrap();
    assert!(card.contains("25503") && placed.join(list).is_file());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_unknown_operator_gets_an_access_point() {
    let script = guest::access_point("25503");
    assert!(script.contains("numeric:s:25503") && script.contains("mnc:s:03"), "{script}");
}

#[test]
fn new_identifiers_go_in_while_nothing_uses_them() {
    let script = guest::renew("0123456789abcdef");
    let place = |what: &str| script.find(what).unwrap_or_else(|| panic!("no {what}: {script}"));
    assert!(place("android_id 0123456789abcdef") < place("stop;"));
    for file in [
        "settings_ssaid.xml",
        "/data/vendor/mediadrm",
        "adid_settings.xml",
        // Google's services restore their registration from any of these.
        "files/checkin*",
        "files/security_token",
        "databases/gservices.db*",
        "shared_prefs/Checkin*.xml",
        "/data/misc_ce/0/checkin/*",
    ] {
        assert!(place("stop;") < place(file) && place(file) < place("start"), "{file}: {script}");
    }
    for bad in ["", "0123456789ABCDEF", "0123456789abcde", "0123456789abcde;"] {
        assert!(Change::Renew(bad.into()).check().is_err(), "{bad:?}");
    }
    assert!(Change::Renew("0123456789abcdef".into()).check().is_ok());
}

#[test]
fn root_for_apps_is_ready_before_they_can_see_it() {
    let script = guest::root_on("/data/local/tmp/x", "v1");
    let place = |what: &str| script.find(what).unwrap_or_else(|| panic!("no {what}: {script}"));
    // SELinux lets apps run only what looks like a part of the system.
    assert!(
        place("system_file") < place("--serve") && place("--serve") < place("mount -t overlay")
    );
    assert!(
        place("rm -f /data/local/tmp/x") < place("mount -t overlay"),
        "nothing stays on the disk"
    );
    // A phone may go on from a state with the program of an older litedroid.
    assert!(guest::is_root_on("v1").contains("/v1/") && place("litedroid/v1") < place("--serve"));
    let script = guest::root_off("/data/local/tmp/x");
    assert!(script.contains("umount") && script.contains("cgroup.kill"), "{script}");
    assert!(script.contains("/data/local/tmp/x"), "it may be left by a broken start: {script}");
    assert!(Change::Root(true).check().is_ok());
}

fn mali() -> Gpu {
    Gpu { vendor: "ARM".into(), renderer: "Mali-G715".into(), version: None }
}

#[test]
fn the_graphics_layer_carries_the_names_of_one_gpu() {
    let layer = gpu::layer(&mali()).unwrap();
    let text = |at: usize| {
        let end = layer[at..].iter().position(|byte| *byte == 0).unwrap();
        String::from_utf8(layer[at..at + end].to_vec()).unwrap()
    };
    let mark = b"litedroid names:";
    let marks: Vec<usize> =
        (0..layer.len() - mark.len()).filter(|at| layer[*at..].starts_with(mark)).collect();
    let [at] = marks[..] else { panic!("the place for the names must be clear: {marks:?}") };
    let at = at + mark.len();
    assert_eq!([text(at), text(at + 128)], ["ARM", "Mali-G715"]);
    // Nothing is made up when the text after the number is not known.
    assert_eq!(text(at + 256), "OpenGL ES 3.2");
    let known = Gpu { version: Some("OpenGL ES 3.2 v1.r32p1".into()), ..mali() };
    assert_ne!(gpu::layer(&known).unwrap(), layer);
}

#[test]
fn names_of_a_gpu_are_checked() {
    assert!(Change::Gpu(mali()).check().is_ok());
    let xclipse = "ANGLE ((Samsung Xclipse 940) on Vulkan 1.3.304)";
    assert!(Change::Gpu(Gpu { renderer: xclipse.into(), ..mali() }).check().is_ok());
    for renderer in [String::new(), "x".repeat(128), "Mali\n".into(), "Малі".into()] {
        assert!(Change::Gpu(Gpu { renderer, ..mali() }).check().is_err());
    }
    // Apps read the number after these words.
    for version in ["3.2", "OpenGL ES-CM 1.1", "OpenGL ES 3"] {
        let gpu = Gpu { version: Some(version.into()), ..mali() };
        assert!(Change::Gpu(gpu).check().is_err(), "{version}");
    }
}

#[test]
fn helpers_in_a_phone_leave_no_files_behind_and_replace_older_ones() {
    let script = guest::layer_on("/data/local/tmp/x", "libphone-1.so");
    let place = |what: &str| script.find(what).unwrap_or_else(|| panic!("no {what}: {script}"));
    assert!(place("libphone-*.so") < place("cat /data/local/tmp/x"), "the older one goes first");
    assert!(place("system_file") < place("setprop debug.gles.layers libphone-1.so"), "{script}");
    assert!(script.contains("rm -f /data/local/tmp/x"), "{script}");
    let script = guest::wake_on("/data/local/tmp/litedroid-wake", "v1");
    let place = |what: &str| script.find(what).unwrap_or_else(|| panic!("no {what}: {script}"));
    assert!(place("pkill -x litedroid-wake") < place("pgrep -x litedroid-wake"), "{script}");
    assert!(place("pgrep -x litedroid-wake") < place("setsid"), "the older one is gone: {script}");
    // It would end together with `adbd` otherwise, for example at `adb root`.
    assert!(place("cgroup.procs") < place("setsid"), "{script}");
    assert!(guest::is_wake_on("v1").contains("litedroid-wake-v1$"));
}
