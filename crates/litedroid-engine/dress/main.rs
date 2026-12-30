//! Dresses Android up as the phone it plays.
//!
//! Android itself runs this while it boots, long before any of its services.
//! Right after the kernel it is `/first_stage.sh`, meant for tests, and puts the
//! files that come with the boot image where Android takes them for parts of its
//! own. Later, started by one of these files, it renames the sensors and gives
//! the battery and the processors their values. One copy stays and lets the
//! current of the battery change. `litedroid` runs it once more when the battery
//! changes. The images stay as they are; all of this ends with the boot image.

mod battery;
mod sensors;

use std::ffi::{CString, c_char, c_int, c_ulong, c_void};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use sensors::{Numbers, Sensor};

const ITSELF: &str = "/first_stage.sh";
/// In the boot image, whose files are gone a second later.
const BROUGHT: &str = "/litedroid";
/// The only place Android keeps from the first second on.
const HOME: &str = "/metadata/litedroid";
/// About the model, one thing a line, words divided by tabs. What is not known
/// is a dash.
const MODEL: &str = "/metadata/litedroid/model";
/// Kept in memory, for what is made anew at every start. `su` has a folder of
/// its own next to it.
const FRESH: &str = "/dev/litedroid-dress";
const SENSORS: &str = "/vendor/lib64/hw/android.hardware.sensors@2.1-impl.ranchu.so";
const BATTERY: &str = "/sys/class/power_supply/battery";
const PROCESSORS: &str = "/sys/devices/system/cpu/cpufreq";

const MS_BIND: c_ulong = 4096;
const GET_FLAGS: c_int = 0x8008_6601_u32 as c_int;
const SET_FLAGS: c_int = 0x4008_6602;
const IMMUTABLE: c_int = 0x10;
/// Somebody has read a file to its end.
const WAS_READ: u32 = 0x10;

unsafe extern "C" {
    fn mount(
        source: *const c_char,
        target: *const c_char,
        kind: *const c_char,
        flags: c_ulong,
        data: *const c_void,
    ) -> c_int;
    fn setxattr(
        path: *const c_char,
        name: *const c_char,
        value: *const c_void,
        size: usize,
        flags: c_int,
    ) -> c_int;
    fn ioctl(fd: c_int, request: c_int, value: *mut c_int) -> c_int;
    fn inotify_init() -> c_int;
    fn inotify_add_watch(fd: c_int, path: *const c_char, events: u32) -> c_int;
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let done = match words[..] {
        // Android 14 has a shell run it, which is this program as well.
        [ITSELF] | [_, ITSELF] => bring(),
        [_, "late"] => late(),
        [_, "breathe"] => breathe(),
        [_, "battery", level, charging] => charge(level.parse().unwrap_or(0), charging == "1"),
        // The console that comes after it.
        _ => Ok(()),
    };
    let Err(error) = done else { return ExitCode::SUCCESS };
    let text = format!("litedroid: cannot dress this phone: {error}\n");
    eprint!("{text}");
    let _ = OpenOptions::new().write(true).open("/dev/kmsg").map(|mut log| log.write(text.as_bytes()));
    ExitCode::FAILURE
}

fn bring() -> io::Result<()> {
    let home = Path::new(HOME);
    if home.exists() {
        protect(home, false)?;
        fs::remove_dir_all(home)?;
    }
    // At the very first start the engine has left another label here, and then
    // Android may not even look inside.
    label(Path::new("/metadata"), "metadata_file")?;
    copy(Path::new(BROUGHT), home, "")?;
    copy(Path::new(ITSELF), &home.join("dress"), "/dress")?;
    // A moment later Android would give all files here a label of its own,
    // and then nobody could read them.
    protect(home, true)
}

/// Copy a folder with the labels Android gives to files like these.
fn copy(from: &Path, to: &Path, inner: &str) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let name = entry?.file_name();
            let inner = format!("{inner}/{}", name.to_string_lossy());
            copy(&from.join(&name), &to.join(&name), &inner)?;
        }
        fs::set_permissions(to, Permissions::from_mode(0o755))?;
    } else {
        fs::copy(from, to)?;
        let mode = if inner == "/dress" { 0o755 } else { 0o644 };
        fs::set_permissions(to, Permissions::from_mode(mode))?;
    }
    label(to, kind_of(inner))
}

fn kind_of(inner: &str) -> &'static str {
    match inner {
        // Android starts nothing that is not labelled as a program.
        "/dress" => "shell_exec",
        _ if inner.starts_with("/usr/idc") => "vendor_idc_file",
        _ if inner.starts_with("/usr/keylayout") => "vendor_keylayout_file",
        _ if inner.starts_with("/usr/keychars") => "vendor_keychars_file",
        _ if inner.starts_with("/usr") => "vendor_file",
        _ if inner.starts_with("/overlay") || inner.starts_with("/product") => "system_file",
        _ => "vendor_configs_file",
    }
}

fn late() -> io::Result<()> {
    fs::create_dir_all(FRESH)?;
    let model = fs::read_to_string(MODEL)?;
    let named = name_sensors(&model).and(time_processors(&model));
    let level = fs::read_to_string(Path::new(BATTERY).join("capacity"))?;
    let status = fs::read_to_string(Path::new(BATTERY).join("status"))?;
    charge(level.trim().parse().unwrap_or(50), status.trim() != "Discharging")?;
    // The battery is worth having without them.
    named
}

fn name_sensors(model: &str) -> io::Result<()> {
    let sensors: Vec<Sensor> = model
        .lines()
        .filter_map(|line| match line.split('\t').collect::<Vec<_>>()[..] {
            ["sensor", kind, name, vendor, range, resolution, delay] => {
                let numbers = Numbers {
                    range: range.parse().ok(),
                    resolution: resolution.parse().ok(),
                    delay: delay.parse().ok(),
                };
                Some(Sensor { kind, name, vendor, numbers })
            }
            _ => None,
        })
        .collect();
    let mut library = fs::read(SENSORS)?;
    if sensors.is_empty() || sensors::rename(&mut library, &sensors) == 0 {
        return Ok(());
    }
    let ours = Path::new(FRESH).join("sensors.so");
    write(&ours, &library, "vendor_file")?;
    lay_over(&ours, Path::new(SENSORS))
}

/// The processors of the engine tell Android that they run at 2 kHz.
fn time_processors(model: &str) -> io::Result<()> {
    let Some(speed) = model.lines().find_map(|line| line.strip_prefix("cpu\t")) else {
        return Ok(());
    };
    let ours = Path::new(FRESH).join("cpuinfo_max_freq");
    write(&ours, format!("{speed}\n").as_bytes(), "vendor_configs_file")?;
    for group in fs::read_dir(PROCESSORS)? {
        let kernel = group?.path().join("cpuinfo_max_freq");
        if kernel.exists() {
            lay_over(&ours, &kernel)?;
        }
    }
    Ok(())
}

/// Give the battery another current whenever somebody has read the last one. It
/// sleeps in between, so a phone at rest stays at rest.
fn breathe() -> io::Result<()> {
    let folder = Path::new(FRESH).join("battery");
    let (now, average) = (folder.join("current_now"), folder.join("current_avg"));
    // SAFETY: it takes nothing and gives a new file or -1.
    let events = unsafe { inotify_init() };
    checked(events.min(0), &now)?;
    // SAFETY: nobody else has this file.
    let mut events = unsafe { File::from_raw_fd(events) };
    // SAFETY: the text ends with a zero.
    let watch = unsafe { inotify_add_watch(events.as_raw_fd(), text(&now)?.as_ptr(), WAS_READ) };
    checked(watch.min(0), &now)?;
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
    let mut random = time.subsec_nanos() | 1;
    loop {
        events.read(&mut [0; 4096])?;
        for shift in [13, -17, 5] {
            random ^= if shift > 0 { random << shift } else { random >> -shift };
        }
        let average = fs::read_to_string(&average)?.trim().parse().map_err(io::Error::other)?;
        put(&now, battery::moment(average, random))?;
    }
}

/// Tell Android's battery service what the level means for this battery.
fn charge(level: i64, charging: bool) -> io::Result<()> {
    let model = fs::read_to_string(MODEL)?;
    let capacity = model.lines().find_map(|line| line.strip_prefix("battery\t"));
    let Some(capacity) = capacity.and_then(|capacity| capacity.parse().ok()) else { return Ok(()) };
    let folder = Path::new(FRESH).join("battery");
    let known = folder.exists();
    fs::create_dir_all(&folder)?;
    for (name, value) in battery::values(capacity, level, charging) {
        let (ours, kernel) = (folder.join(name), Path::new(BATTERY).join(name));
        if known {
            put(&ours, value)?;
        } else if kernel.exists() {
            write(&ours, line(value).as_bytes(), "vendor_configs_file")?;
            lay_over(&ours, &kernel)?;
        }
    }
    Ok(())
}

/// Always as long as any other, so that nobody ever reads half of a number.
fn line(value: i64) -> String {
    format!("{value:<11}\n")
}

/// Write a number in place: Android sees this very file.
fn put(path: &Path, value: i64) -> io::Result<()> {
    // Android has no such file if the engine has none.
    match OpenOptions::new().write(true).open(path) {
        Ok(mut file) => file.write_all(line(value).as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn write(path: &Path, bytes: &[u8], kind: &str) -> io::Result<()> {
    fs::write(path, bytes)?;
    fs::set_permissions(path, Permissions::from_mode(0o644))?;
    label(path, kind)
}

fn text(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)
}

fn checked(result: c_int, path: &Path) -> io::Result<()> {
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    Err(io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

fn lay_over(ours: &Path, theirs: &Path) -> io::Result<()> {
    let (source, target) = (text(ours)?, text(theirs)?);
    // SAFETY: both texts end with a zero, the rest may be null for this kind.
    let result = unsafe {
        mount(source.as_ptr(), target.as_ptr(), std::ptr::null(), MS_BIND, std::ptr::null())
    };
    checked(result, theirs)
}

fn label(path: &Path, kind: &str) -> io::Result<()> {
    let value = CString::new(format!("u:object_r:{kind}:s0")).map_err(io::Error::other)?;
    let name = c"security.selinux";
    let value = value.as_bytes_with_nul();
    // SAFETY: the texts end with a zero and the value is as long as it says.
    let result = unsafe {
        setxattr(text(path)?.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0)
    };
    checked(result, path)
}

/// Whether nothing about a folder and all in it can be changed.
fn protect(path: &Path, on: bool) -> io::Result<()> {
    // A folder has to be opened for changes before what is in it, and closed after.
    if !on {
        set_flag(path, on)?;
    }
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            protect(&entry?.path(), on)?;
        }
    }
    if on { set_flag(path, on) } else { Ok(()) }
}

fn set_flag(path: &Path, on: bool) -> io::Result<()> {
    let file = File::open(path)?;
    let mut flags = 0;
    // SAFETY: the kernel reads or writes one number at the given place.
    let result = unsafe {
        ioctl(file.as_raw_fd(), GET_FLAGS, &mut flags) | {
            flags = if on { flags | IMMUTABLE } else { flags & !IMMUTABLE };
            ioctl(file.as_raw_fd(), SET_FLAGS, &mut flags)
        }
    };
    checked(result, path)
}
