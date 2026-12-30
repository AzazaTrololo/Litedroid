use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use litedroid_engine::dress::Model;
use litedroid_engine::{
    Attached, Device, Engine, Files, GoogleEngine, Hardware, Launch, Output, ProcessRef, Sim, Way,
    arguments, busy_share, config_ini, devices, has_let_go, is_away, kept_home, remove_folder,
};

fn launch() -> Launch {
    Launch {
        name: "t1".into(),
        avd_home: PathBuf::from("avd"),
        port: 5600,
        ram_mb: 2048,
        ramdisk: PathBuf::from("ramdisk.img"),
        headless: true,
        cold: false,
        timezone: None,
        serial: None,
        bootloader: None,
        density: 420,
        nfc: false,
        network: PathBuf::from("network"),
        way: Way::Engine,
        through: None,
        build: None,
        log: PathBuf::from("emulator.log"),
    }
}

#[test]
fn nfc_is_there_only_when_android_knows_it() {
    assert!(!arguments(&launch()).iter().any(|arg| arg.contains("Nfc")));
    let args = arguments(&Launch { nfc: true, ..launch() });
    assert!(args.windows(2).any(|pair| pair == ["-feature", "VulkanSnapshots,Nfc"]), "{args:?}");
}

#[test]
fn an_engine_has_let_go_when_the_state_is_saved_and_the_disks_are_closed() {
    let avd = std::env::temp_dir().join(format!("litedroid-let-go-{}", std::process::id()));
    let state = avd.join("snapshots/default_boot");
    std::fs::create_dir_all(&state).unwrap();
    assert!(!has_let_go(&avd), "there is nothing to tell it by");
    let disks = ["cache.img.qcow2", "userdata-qemu.img.qcow2"].map(|name| avd.join(name));
    let mut open = Vec::from(disks.map(|disk| std::fs::File::create(disk).unwrap()));
    std::fs::write(state.join("ram.img.dirty"), "1").unwrap();
    assert!(!has_let_go(&avd), "it runs");
    std::fs::remove_file(state.join("ram.img.dirty")).unwrap();
    assert!(!has_let_go(&avd), "it still writes to its disks");
    open.pop();
    assert!(!has_let_go(&avd), "to one of them");
    open.clear();
    assert!(has_let_go(&avd));
    std::fs::write(state.join("ram.img.dirty"), "1").unwrap();
    assert!(!has_let_go(&avd), "the state is not saved");
    std::fs::remove_dir_all(&avd).unwrap();
}

fn has(args: &[String], wanted: &[&str]) -> bool {
    args.windows(wanted.len()).any(|w| w == wanted)
}

#[test]
fn the_wifi_of_a_direct_phone_comes_to_us() {
    let wanted = ["-feature", "-WiFiPacketStream", "-wifi-socket", "listen=127.0.0.1:18600"];
    let args = arguments(&Launch { way: Way::Adapter(2), ..launch() });
    assert!(has(&args, &wanted) && has(&args, &["-feature", "VulkanSnapshots"]));
    assert!(!arguments(&launch()).iter().any(|arg| arg.contains("ifi-socket")));
}

#[test]
fn with_a_proxy_the_mobile_network_comes_to_us_as_well() {
    let args = arguments(&Launch { way: Way::Proxy, ..launch() });
    assert!(has(&args, &["-wifi-socket", "listen=127.0.0.1:18600"]));
    assert!(has(&args, &["-net-socket", "listen=127.0.0.1:18601"]));
    let args = arguments(&Launch { way: Way::Adapter(2), ..launch() });
    assert!(!args.iter().any(|arg| arg == "-net-socket"));
}

#[test]
fn ways_are_written_as_numbers() {
    for (way, text) in [(Way::Engine, "null"), (Way::Proxy, "0"), (Way::Adapter(3), "3")] {
        assert_eq!(serde_json::to_string(&way).unwrap(), text);
        assert_eq!(serde_json::from_str::<Way>(text).unwrap(), way);
    }
    assert!(Way::Adapter(1).is_like(Way::Adapter(2)) && !Way::Adapter(1).is_like(Way::Proxy));
}

#[test]
fn two_gigabytes_need_the_lowram_flag() {
    // Without it the engine silently raises API 37 phones to 4096 MB.
    let args = arguments(&launch());
    assert!(has(&args, &["-memory", "2048"]) && has(&args, &["-lowram"]));
    let args = arguments(&Launch { ram_mb: 4096, ..launch() });
    assert!(has(&args, &["-memory", "4096"]) && !has(&args, &["-lowram"]));
}

#[test]
fn window_and_cold_start_follow_the_request() {
    let args = arguments(&launch());
    assert!(has(&args, &["-avd", "t1"]) && has(&args, &["-port", "5600"]));
    assert!(has(&args, &["-ramdisk", "ramdisk.img"]) && has(&args, &["-gpu", "host"]));
    assert!(has(&args, &["-no-window"]) && !has(&args, &["-no-snapshot-load"]));
    assert!(has(&args, &["-crash-report-mode", "disabled"]), "or a window waits for an answer");
    // A browser that draws with Vulkan would leave the phone without a state.
    assert!(has(&args, &["-feature", "VulkanSnapshots"]));
    let args = arguments(&Launch { headless: false, cold: true, ..launch() });
    assert!(!has(&args, &["-no-window"]) && has(&args, &["-no-snapshot-load"]));
}

#[test]
fn the_control_port_is_never_open_without_a_token() {
    let args = arguments(&launch());
    assert!(has(&args, &["-grpc", "8600", "-grpc-use-token"]), "{args:?}");
}

#[test]
fn the_time_zone_is_only_forced_when_chosen() {
    assert!(!has(&arguments(&launch()), &["-timezone"]));
    let args = arguments(&Launch { timezone: Some("Europe/Kyiv".into()), ..launch() });
    assert!(has(&args, &["-timezone", "Europe/Kyiv"]));
}

#[test]
fn a_phone_has_the_serial_number_it_was_given() {
    assert!(!arguments(&launch()).iter().any(|arg| arg.contains("serialno")));
    let args = arguments(&Launch { serial: Some("LD7K2M9QX4T".into()), ..launch() });
    // The engine writes its own number first, and only `:=` replaces it.
    assert!(has(&args, &["-append-userspace-opt", "androidboot.serialno:=LD7K2M9QX4T"]));
    // The flag made for this hangs emulator 37.3.10 before Android starts.
    assert!(!args.iter().any(|arg| arg == "-android-serialno"));
}

#[test]
fn a_phone_boots_with_the_firmware_and_the_size_of_its_model() {
    assert!(!arguments(&launch()).iter().any(|arg| arg.contains("bootloader")));
    let args = arguments(&Launch { bootloader: Some("A566BXXSBCZK3".into()), ..launch() });
    assert!(has(&args, &["-append-userspace-opt", "androidboot.bootloader=A566BXXSBCZK3"]));
    // The configuration has the dots of the glass, which are not the same.
    assert!(has(&args, &["-prop", "qemu.sf.lcd_density=420"]));
}

#[test]
fn only_real_phones_are_offered_for_reading() {
    // MEmu and others answer at 127.0.0.1, ours and Google's as emulator-*.
    let listing = "* daemon started successfully\n\
        List of devices attached\n\
        38201FDJG00ABC         device product:shiba model:Pixel_8 device:shiba transport_id:4\n\
        192.168.1.7:5555       device product:e1sxeea model:SM_S921B device:e1s transport_id:5\n\
        R5CX12ABCDE            unauthorized transport_id:6\n\
        0a1b2c3d               offline transport_id:7\n\
        0a1b2c3e               no permissions; see [http://x]\n\
        emulator-5556          device product:shiba model:Pixel_8 device:shiba transport_id:1\n\
        127.0.0.1:21503        device product:x model:Y device:z transport_id:2\n\
        localhost:5555         device product:x model:Y device:z transport_id:3\n\n\
        * daemon not running; starting now at tcp:5037\n\
        adb server version (40) doesn't match this client (41); killing...\n";
    let device = |serial: &str, model: &str, state| Device {
        serial: serial.into(),
        model: model.into(),
        state,
    };
    assert_eq!(
        devices(listing),
        [
            device("38201FDJG00ABC", "Pixel 8", Attached::Ready),
            device("192.168.1.7:5555", "SM S921B", Attached::Ready),
            device("R5CX12ABCDE", "", Attached::Unauthorized),
            device("0a1b2c3d", "", Attached::Offline),
            device("0a1b2c3e", "", Attached::Offline),
        ]
    );
}

#[test]
fn config_describes_the_screen_and_image() {
    let text = config_ini(&Hardware {
        width: 1080,
        height: 2400,
        dpi: 428,
        ram_mb: 2048,
        cores: 2,
        sysdir: "system-images\\x\\".into(),
        tag: "google_apis".into(),
        refresh_hz: 120,
        ramdisk_folder: PathBuf::from("phone"),
        modem: None,
        sim: Sim::default(),
        model: Model::default(),
    });
    for line in [
        "hw.lcd.width=1080",
        "hw.lcd.density=428",
        "hw.lcd.vsync=120",
        "hw.ramSize=2048M",
        "image.sysdir.1=system-images\\x\\",
        "hw.sensors.humidity=no",
        "hw.sensors.pressure=no",
    ] {
        assert!(text.lines().any(|l| l == line), "{line} missing in\n{text}");
    }
}

#[test]
fn a_copy_has_the_disks_and_the_saved_state_but_no_leftovers() {
    let home = std::env::temp_dir().join(format!("litedroid-copy-{}", std::process::id()));
    let files = |name: &str| Files {
        name: name.to_string(),
        avd_home: home.join(name),
        ramdisk: home.join(format!("{name}.img")),
    };
    let (from, to) = (home.join("a/a.avd"), home.join("b/b.avd"));
    std::fs::create_dir_all(from.join("snapshots/default_boot")).unwrap();
    std::fs::create_dir_all(to.join("snapshots")).unwrap();
    for file in ["userdata-qemu.img", "version_num.cache", "netsim.ini", "a.lock"] {
        std::fs::write(from.join(file), file).unwrap();
    }
    std::fs::write(from.join("snapshots/default_boot/ram.img"), "state").unwrap();
    let hardware = |name: &str| {
        let (home, disk) = (files(name).avd_home, home.join(name).join(format!("{name}.avd")));
        format!(
            "hw.cpu.arch = x86_64\navd.name = {name}\navd.id = {name}\navd.home = {}\n\
             disk.ramdisk.path = {}\ndisk.dataPartition.path = {}\\userdata-qemu.img\nempty =\n",
            home.display(),
            files(name).ramdisk.display(),
            disk.display()
        )
    };
    std::fs::write(from.join("snapshots/default_boot/hardware.ini"), hardware("a")).unwrap();
    let engine = GoogleEngine::new(PathBuf::from("no-sdk"));
    engine.copy(&files("a"), &files("b")).unwrap();
    let mut copied: Vec<_> =
        std::fs::read_dir(&to).unwrap().map(|file| file.unwrap().file_name()).collect();
    copied.sort();
    let state = std::fs::read_to_string(to.join("snapshots/default_boot/ram.img")).unwrap();
    let moved = std::fs::read_to_string(to.join("snapshots/default_boot/hardware.ini")).unwrap();
    let missing = engine.copy(&files("none"), &files("b"));
    std::fs::remove_dir_all(&home).unwrap();
    assert_eq!(moved, hardware("b"));
    assert_eq!(copied, ["snapshots", "userdata-qemu.img", "version_num.cache"]);
    assert_eq!(state, "state");
    assert!(missing.is_err());
}

#[test]
fn a_process_costs_time_and_memory_while_it_runs() {
    let engine = GoogleEngine::new(PathBuf::from("no-sdk"));
    let me = ProcessRef::of(std::process::id()).unwrap();
    let gone = ProcessRef { created: me.created + 1, ..me };
    let before = engine.usage(&[me, gone]);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(100) {
        std::hint::spin_loop();
    }
    let after = engine.usage(&[me, gone]);
    let (first, second) = (before[0].unwrap(), after[0].unwrap());
    assert!(second.cpu >= first.cpu + Duration::from_millis(50), "{first:?} {second:?}");
    assert!((1..4_000).contains(&second.ram_mb), "{second:?}");
    assert!(before[1].is_none() && after[1].is_none());
}

#[test]
fn cpu_share_comes_from_two_proc_stat_lines() {
    // user nice system idle iowait irq softirq
    let text = "cpu  100 0 100 800 0 0 0\ncpu  110 0 110 880 0 0 0\n";
    assert_eq!(busy_share(text), Some(0.2));
    assert_eq!(busy_share("garbage"), None);
}

/// Windows has the same library the engine asks Google with.
#[test]
fn an_engine_cannot_go_to_the_internet_for_itself() {
    let curl = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/curl.exe");
    let asked = |url: &str| {
        let mut curl = kept_home(&curl);
        let out = curl.args(["-sSv", "--max-time", "5", url]).output().unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let said = asked("https://dl.google.com/");
    assert!(said.contains("127.0.0.1") && said.contains("port 9"), "{said}");
}

/// Only then the command is given once more.
#[test]
fn a_command_that_reached_nobody_is_told_from_one_that_ran() {
    let away = |code, text: &str| is_away(&Output { code, text: text.into() });
    assert!(away(1, "adb.exe: device offline\r\n"));
    assert!(away(1, "error: device offline\n"));
    assert!(!away(0, "adb.exe: device offline"));
    assert!(!away(1, "my device offline"));
    assert!(!away(1, "done\nadb.exe: device offline"));
    assert!(!away(1, "adb.exe: device 'emulator-5698' not found"));
}

#[test]
fn a_process_is_known_by_pid_and_start_time() {
    let engine = GoogleEngine::new(PathBuf::from("no-sdk"));
    let mut child =
        Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
    let process = ProcessRef::of(child.id()).expect("child is running");
    assert!(engine.is_alive(process));
    let reused_pid = ProcessRef { created: process.created + 1, ..process };
    assert!(!engine.is_alive(reused_pid));

    engine.kill(reused_pid).unwrap();
    assert!(engine.is_alive(process), "killed a process that is not ours");
    engine.kill(process).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.is_alive(process) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!engine.is_alive(process));
    child.wait().unwrap();
}

#[test]
fn memory_is_taken_only_from_the_machine_of_a_phone() {
    let engine = GoogleEngine::new(PathBuf::from("no-sdk"));
    let me = ProcessRef::of(std::process::id()).unwrap();
    let mut pages = vec![1_u8; 200 << 20];
    let before = engine.usage(&[me])[0].unwrap().ram_mb;
    // This program is no phone and has no machine.
    engine.give_back(me);
    pages[0] = 2;
    assert!(engine.usage(&[me])[0].unwrap().ram_mb + 50 > before);
    assert_eq!(pages.iter().map(|page| u64::from(*page)).sum::<u64>(), (200 << 20) + 1);
}

#[test]
fn host_resources_are_plausible() {
    let engine = GoogleEngine::new(PathBuf::from("no-sdk"));
    assert!((100..10_000_000).contains(&engine.free_ram_mb()));
    assert!(engine.total_ram_mb() > engine.free_ram_mb());
    assert!(engine.free_disk_mb(&std::env::temp_dir()).unwrap() > 0);
    let folder = std::env::temp_dir().join(format!("litedroid-size-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("inner")).unwrap();
    std::fs::write(folder.join("inner/file"), vec![1; 3 << 20]).unwrap();
    let used = engine.used_disk_mb(&folder);
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(used, 3);
}

/// The engine's own child holds the files a moment longer than the engine.
#[test]
fn a_folder_still_in_use_is_removed_a_moment_later() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = std::env::temp_dir().join(format!("litedroid-held-{}", std::process::id()));
    assert!(remove_folder(&folder).is_ok(), "there is nothing to remove");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("card"), "").unwrap();
    // 0: nobody else may even delete it.
    let card = folder.join("card");
    let held = std::fs::File::options().read(true).share_mode(0).open(card).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(held);
    });
    remove_folder(&folder).unwrap();
    release.join().unwrap();
    assert!(!folder.exists());
}
