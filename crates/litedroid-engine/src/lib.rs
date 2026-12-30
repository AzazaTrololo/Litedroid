//! Google's Android Emulator behind a replaceable interface.
//!
//! Everything that knows its flags, files and answers lives in this crate.

mod change;
mod command;
mod control;
mod device;
mod disk;
pub mod dress;
mod files;
pub mod gpu;
pub mod guest;
pub mod own;
pub mod saved;
mod screen;
pub mod sim;
pub mod watchman;
mod win;

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;

use control::Link;
use screen::Part;

pub use change::{Battery, Change, Gpu, Look, Network, Place, Posture};
pub use command::Output;
pub use control::discovered;
pub use device::{Attached, Device, devices};
pub use files::remove_folder;
pub use guest::FOR_APPS_MB;
pub use litedroid_net::Through;
pub use litedroid_net::proxy::{Exit, Proxy, ProxyError, Site};
pub use screen::{Frame, Input, Touch};
pub use sim::{Operator, Sim};
pub use win::{close_own_console, family, has_own_console, keep_stdio_private};

/// The hidden command of `litedroid` that calls `route`.
pub const ROUTER: &str = "router";
/// The process that runs Android; `emulator.exe` only starts it.
const MACHINE: &str = "qemu-system";
/// Below this the engine raises recent Android versions unless told otherwise.
const FULL_RAM_MB: u32 = 4096;
/// All emulators of a user share this event by mistake. One that closes switches
/// it on and nobody switches it off, so the main thread of every other one
/// spins from then on and takes a whole core. Seen in emulator 37.3.10.
const CLOSING: &str = "winsys-qt::sWakeEvent";
/// Where the engine keeps saved states, inside the folder of the phone.
const SNAPSHOTS: &str = "snapshots";
/// The one saved at closing.
const STATE: &str = "default_boot";
/// The file in it that is written only then; others change at a start as well.
const SAVED: &str = "ram.bin";
/// The engine keeps this file in it while the phone runs.
const UNSAVED: &str = "ram.img.dirty";
/// Nobody listens there.
const NOWHERE: &str = "http://127.0.0.1:9";
/// How long a phone may be away from adb before that is an answer.
const AWAY: Duration = Duration::from_secs(5);
/// How long an engine that has done everything may take to end; usually 1 s.
const FAREWELL: Duration = Duration::from_secs(2);
/// Without this file the engine takes the disks for new and empties `cache`.
const VERSION: &str = "version_num.cache";
/// The disk with everything a phone has not from its image.
const DATA: &str = "userdata-qemu.img";
/// How long the engine may take to make the disks; usually 4 s.
const DISKS: Duration = Duration::from_secs(60);
/// The SIM card a phone took at its start, inside its folder.
const CARD_IN_USE: &str = "modem_simulator";
/// The virtual room the cameras see by default.
const ROOM: &str = "mesh3d:Toren1BD.obj";
/// What Android needs to take one handful of keys before the next, see `screen::parts`.
const KEYS_PAUSE: Duration = Duration::from_millis(100);
/// The program in `su`, built by `build.rs` for Android.
const SU: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/su"));
const WAKE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wake"));
/// Where these lie for the moment between copying and use.
const SU_IN_PHONE: &str = "/data/local/tmp/litedroid-su";
const WAKE_IN_PHONE: &str = "/data/local/tmp/litedroid-wake";
const LAYER_IN_PHONE: &str = "/data/local/tmp/litedroid-layer";
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("cannot run {program}: {source}")]
    Run { program: String, source: io::Error },
    #[error("{program} did not answer within {seconds} s")]
    TimedOut { program: String, seconds: u64 },
    #[error("{0}")]
    Refused(String),
    #[error("cannot write {path}: {source}")]
    Write { path: PathBuf, source: io::Error },
    #[error("cannot control the phone: {0}")]
    Control(String),
}

#[derive(Debug, Clone)]
pub struct Hardware {
    pub width: u32,
    pub height: u32,
    /// Of the glass, dots per inch. Android draws with `Launch::density`.
    pub dpi: u32,
    pub ram_mb: u32,
    pub cores: u32,
    pub sysdir: String,
    pub tag: String,
    pub refresh_hz: u32,
    /// Folder of the ramdisk the phone will be launched with.
    pub ramdisk_folder: PathBuf,
    /// Where the image keeps its SIM card files, if it has any.
    pub modem: Option<PathBuf>,
    pub sim: Sim,
    pub model: dress::Model,
}

#[derive(Debug, Clone)]
pub struct Launch {
    pub name: String,
    pub avd_home: PathBuf,
    pub port: u16,
    pub ram_mb: u32,
    pub ramdisk: PathBuf,
    pub headless: bool,
    /// Boot Android from scratch instead of resuming the saved state.
    pub cold: bool,
    pub timezone: Option<String>,
    /// Android learns it when it boots; a saved state keeps the one it had.
    pub serial: Option<String>,
    /// `Build.BOOTLOADER`, learned the same way.
    pub bootloader: Option<String>,
    /// How large Android draws everything.
    pub density: u32,
    /// A chip for NFC. Android has to have a driver for it.
    pub nfc: bool,
    /// Folder for the network of this phone, one for each running phone.
    pub network: PathBuf,
    pub way: Way,
    /// Where `Way::Proxy` leads.
    pub through: Option<Through>,
    /// One of `Engine::builds`. Only the engine that saved a state can resume it.
    pub build: Option<u32>,
    pub log: PathBuf,
}

/// Which way the network of a phone goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Option<u8>", into = "Option<u8>")]
pub enum Way {
    /// The engine opens the connections in the name of Windows.
    #[default]
    Engine,
    /// Android itself does it, through the network adapter of Windows with this
    /// number. Only the Wi-Fi goes there.
    Adapter(u8),
    /// All of it goes through a proxy.
    Proxy,
}

impl Way {
    pub fn adapter(self) -> Option<u8> {
        if let Self::Adapter(number) = self { Some(number) } else { None }
    }

    /// Whether a state saved with one can go on with the other.
    pub fn is_like(self, other: Self) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }
}

/// Written down like this since there were only adapters, counted from 1.
impl From<Option<u8>> for Way {
    fn from(number: Option<u8>) -> Self {
        match number {
            None => Self::Engine,
            Some(0) => Self::Proxy,
            Some(number) => Self::Adapter(number),
        }
    }
}

impl From<Way> for Option<u8> {
    fn from(way: Way) -> Self {
        match way {
            Way::Engine => None,
            Way::Proxy => Some(0),
            Way::Adapter(number) => Some(number),
        }
    }
}

/// Where a phone lives on the disk.
#[derive(Debug, Clone)]
pub struct Files {
    pub name: String,
    pub avd_home: PathBuf,
    pub ramdisk: PathBuf,
}

impl Files {
    fn folder(&self) -> PathBuf {
        self.avd_home.join(format!("{}.avd", self.name))
    }
}

/// A process id alone may be reused by Windows, the pair may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessRef {
    pub pid: u32,
    pub created: u64,
}

impl ProcessRef {
    pub fn of(pid: u32) -> Option<Self> {
        win::running_since(pid).map(|created| Self { pid, created })
    }

    /// End it by force, with all that it has started.
    fn end(&self) {
        if Self::of(self.pid) == Some(*self) {
            win::end_family(self.pid, self.created);
        }
    }
}

/// What a running phone has taken from the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    /// Time of all processor cores since the phone was started.
    pub cpu: Duration,
    pub ram_mb: u64,
}

pub trait Engine {
    fn define(&self, avd_home: &Path, name: &str, hardware: &Hardware) -> Result<(), EngineError>;
    /// Give a phone that is defined and was never started as much storage as one
    /// sold with this size has. Android uses it after `Change::Storage`.
    fn furnish(&self, files: &Files, storage_gb: u32) -> Result<(), EngineError>;
    /// Start the engine of a phone. It waits for its network until `connect`.
    fn launch(&self, launch: &Launch) -> Result<ProcessRef, EngineError>;
    /// Give a phone the way to the network it was launched for.
    fn connect(&self, launch: &Launch, process: ProcessRef) -> Result<(), EngineError>;
    /// The engines that are there, the best one first: builds of our own, and
    /// `None` for the one of the SDK.
    fn builds(&self) -> Vec<Option<u32>> {
        vec![None]
    }
    /// Copy apps, files and the saved state of a stopped phone into one that is
    /// defined and was never started.
    fn copy(&self, from: &Files, to: &Files) -> Result<(), EngineError>;
    fn is_alive(&self, process: ProcessRef) -> bool;
    /// `None` for those that do not run.
    fn usage(&self, processes: &[ProcessRef]) -> Vec<Option<Usage>>;
    /// Let Windows have the memory a phone holds and does not touch. Nothing is
    /// lost: what the phone needs comes back to it page by page.
    fn give_back(&self, process: ProcessRef);
    /// Whether Android answers at all, even if it is still booting.
    fn is_online(&self, port: u16) -> bool;
    fn is_booted(&self, port: u16) -> bool;
    /// Share of guest CPU in use over a few seconds, 0.0 to 1.0.
    fn guest_load(&self, port: u16) -> Option<f64>;
    fn install(&self, port: u16, apk: &Path) -> Result<(), EngineError>;
    fn shell(&self, port: u16, command: &str) -> Result<Output, EngineError>;
    /// Change the state of a running phone.
    fn adjust(&self, port: u16, change: &Change) -> Result<(), EngineError>;
    /// Show the screen, its longer side at most `side` pixels, until `each`
    /// returns false. While nothing changes `each` gets `None` now and then.
    fn watch(
        &self,
        port: u16,
        side: u32,
        each: &mut dyn FnMut(Option<Frame>) -> bool,
    ) -> Result<(), EngineError>;
    /// The whole screen as it is now, its longer side at most `side` pixels;
    /// 0 for the full size.
    fn screenshot(&self, port: u16, side: u32) -> Result<Frame, EngineError>;
    fn input(&self, port: u16, input: &Input) -> Result<(), EngineError>;
    /// Ask the phone to save its state and close. Returns whether Android had
    /// written everything down; if not, the state is not fit to be resumed.
    fn request_stop(&self, port: u16) -> Result<bool, EngineError>;
    /// End exactly this process and its children; does nothing if it is gone.
    fn kill(&self, process: ProcessRef) -> Result<(), EngineError>;
    /// End the engine of a phone nobody knows to run: whoever started it was
    /// ended before the start could be written down. Every phone has a `ramdisk`
    /// of its own.
    fn end_abandoned(&self, ramdisk: &Path);
    fn port_is_free(&self, port: u16) -> bool;
    /// When the state of a phone was saved last, in seconds since 1970.
    fn saved_at(&self, files: &Files) -> Option<u64>;
    /// Numbers of the network adapters phones may be connected with.
    fn adapters(&self) -> Vec<u8>;
    /// Whether nobody else uses this adapter.
    fn is_adapter_free(&self, number: u8) -> bool;
    /// Go through a proxy and see where it ends. Takes some seconds.
    fn look(&self, proxy: &Proxy) -> Result<Exit, ProxyError>;
    /// Real phones attached to the computer, never emulators.
    fn devices(&self) -> Result<Vec<Device>, EngineError>;
    /// Run a script on an attached phone and return what it says. The caller
    /// answers for the script changing nothing there.
    fn ask(&self, device: &str, script: &str) -> Result<String, EngineError>;
    fn free_ram_mb(&self) -> u64;
    fn total_ram_mb(&self) -> u64;
    fn free_disk_mb(&self, path: &Path) -> io::Result<u64>;
    /// Space all files in a folder take together.
    fn used_disk_mb(&self, folder: &Path) -> u64;
}

pub struct GoogleEngine {
    sdk: PathBuf,
    /// Where engines of our own are, each in a folder named after its build.
    own: Option<PathBuf>,
    /// Open control connections by phone port.
    links: Mutex<HashMap<u16, Arc<Mutex<Link>>>>,
}

/// Tells apart what older versions of this program left in a saved phone.
fn version_of(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

impl GoogleEngine {
    pub fn new(sdk: PathBuf) -> Self {
        Self { sdk, own: None, links: Mutex::default() }
    }

    pub fn with_own(self, engines: PathBuf) -> Self {
        Self { own: Some(engines), ..self }
    }

    fn send<Q>(&self, port: u16, method: &'static str, message: Q) -> Result<(), EngineError>
    where
        Q: prost::Message + Clone + 'static,
    {
        // The list is locked only for a moment: a phone that does not answer
        // must not hold up the others.
        let links = || self.links.lock().unwrap_or_else(PoisonError::into_inner);
        let known = links().get(&port).cloned();
        if let Some(link) = known {
            let mut link = link.lock().unwrap_or_else(PoisonError::into_inner);
            match link.send(method, message.clone()) {
                // It may still arrive, and a text must not be typed twice.
                Err(EngineError::TimedOut { program, seconds }) => {
                    links().remove(&port);
                    return Err(EngineError::TimedOut { program, seconds });
                }
                // The phone behind this port was probably restarted.
                Err(_) => {}
                done => return done,
            }
        }
        let mut link = Link::open(port)?;
        link.send(method, message)?;
        links().insert(port, Arc::new(Mutex::new(link)));
        Ok(())
    }

    /// Run a script inside Android and turn its failure into an error.
    fn script(&self, port: u16, script: &str) -> Result<(), EngineError> {
        // The longest script waits 20 s for the SIM and then for the network.
        self.script_within(port, script, 120)
    }

    fn script_within(&self, port: u16, script: &str, seconds: u64) -> Result<(), EngineError> {
        let out = self.adb(port, &["shell", script], seconds)?;
        if out.code == 0 { Ok(()) } else { Err(EngineError::Refused(out.text.trim().to_string())) }
    }

    fn root_on(&self, port: u16) -> Result<(), EngineError> {
        let version = version_of(SU);
        // A phone that goes on from its saved state still has it.
        if self.adb(port, &["shell", &guest::is_root_on(&version)], 10)?.code == 0 {
            return Ok(());
        }
        // Whatever is left of it would be in the way.
        self.root_off(port)?;
        self.install_su(port, &version).inspect_err(|_| {
            // Half of it must not stay, as nobody would know. The first error counts.
            let _ = self.root_off(port);
        })
    }

    fn root_off(&self, port: u16) -> Result<(), EngineError> {
        self.script_within(port, &guest::root_off(SU_IN_PHONE), 30)
    }

    fn install_su(&self, port: u16, version: &str) -> Result<(), EngineError> {
        self.put(port, SU, SU_IN_PHONE)?;
        self.script_within(port, &guest::root_on(SU_IN_PHONE, version), 30)
    }

    /// Write a file of ours into a phone.
    fn put(&self, port: u16, bytes: &[u8], place: &str) -> Result<(), EngineError> {
        let name = place.rsplit('/').next().unwrap_or(place);
        let file = std::env::temp_dir().join(format!("{name}-{}-{port}", std::process::id()));
        fs::write(&file, bytes)
            .map_err(|source| EngineError::Write { path: file.clone(), source })?;
        let copied = self.adb(port, &["push", &file.to_string_lossy(), place], 30);
        let _ = fs::remove_file(&file);
        let copied = copied?;
        if copied.code == 0 {
            return Ok(());
        }
        Err(EngineError::Refused(copied.text.trim().to_string()))
    }

    fn name_gpu(&self, port: u16, gpu: &Gpu) -> Result<(), EngineError> {
        let layer = gpu::layer(gpu)?;
        let name = format!("libphone-{}.so", version_of(&layer));
        if self.adb(port, &["shell", &guest::is_layer_on(&name)], 10)?.code == 0 {
            return Ok(());
        }
        self.put(port, &layer, LAYER_IN_PHONE)?;
        self.script_within(port, &guest::layer_on(LAYER_IN_PHONE, &name), 30)
    }

    fn start_wake(&self, port: u16) -> Result<(), EngineError> {
        let version = version_of(WAKE);
        if self.adb(port, &["shell", &guest::is_wake_on(&version)], 10)?.code == 0 {
            return Ok(());
        }
        self.put(port, WAKE, WAKE_IN_PHONE)?;
        self.script_within(port, &guest::wake_on(WAKE_IN_PHONE, &version), 30)
    }

    /// A phone that has just gone on may be there, away and there again. What it
    /// was told meanwhile has not reached it, so it is told once more.
    fn adb(&self, port: u16, args: &[&str], seconds: u64) -> Result<Output, EngineError> {
        let begun = Instant::now();
        loop {
            let out = self.adb_once(port, args, seconds)?;
            if !is_away(&out) || begun.elapsed() > AWAY {
                return Ok(out);
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn adb_once(&self, port: u16, args: &[&str], seconds: u64) -> Result<Output, EngineError> {
        // Always address one emulator: a real phone may be attached as well.
        let serial = format!("emulator-{port}");
        let mut adb = Command::new(self.adb_program());
        adb.args(["-s", &serial]).args(args);
        command::run(adb, Duration::from_secs(seconds))
    }

    fn folder(&self, build: Option<u32>) -> PathBuf {
        match (&self.own, build) {
            (Some(own), Some(build)) => own.join(build.to_string()),
            _ => self.sdk.join("emulator"),
        }
    }

    /// The folder of the engine new phones are made with.
    fn best(&self) -> PathBuf {
        self.folder(self.builds()[0])
    }

    /// Let the engine make the disks of a new phone without starting it. A
    /// question about a saved state does that and ends within some seconds.
    fn make_disks(&self, files: &Files) -> Result<(), EngineError> {
        let program = self.best().join("emulator.exe").display().to_string();
        let run_error = |source| EngineError::Run { program: program.clone(), source };
        let mut child = kept_home(&program)
            .args(["-avd", &files.name, "-check-snapshot-loadable", STATE, "-no-window"])
            .args(["-no-metrics", "-crash-report-mode", "disabled"])
            .env("ANDROID_AVD_HOME", &files.avd_home)
            .env("ANDROID_HOME", &self.sdk)
            .env("ANDROID_SDK_ROOT", &self.sdk)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map_err(run_error)?;
        let begun = Instant::now();
        while child.try_wait().map_err(run_error)?.is_none() {
            if begun.elapsed() > DISKS {
                // The whole of it: this program only starts another one.
                ProcessRef::of(child.id()).inspect(ProcessRef::end);
                return Err(EngineError::TimedOut { program, seconds: DISKS.as_secs() });
            }
            thread::sleep(Duration::from_millis(50));
        }
        // It has also taken a SIM card, and not the one of this phone.
        let card = files.folder().join(CARD_IN_USE);
        remove_folder(&card).map_err(|source| EngineError::Write { path: card, source })
    }

    fn adb_program(&self) -> PathBuf {
        self.sdk.join("platform-tools").join("adb.exe")
    }
}

/// The engine of a phone if it runs, and the virtual machine it has started.
fn machine_of(
    process: ProcessRef,
    all: &[(u32, u32, String)],
) -> Option<(win::Process, Vec<(u32, win::Process)>)> {
    let own = win::look_at(process.pid).filter(|now| now.created == process.created)?;
    let children = all.iter().filter(|(_, parent, _)| *parent == process.pid);
    let machine = children.filter(|(_, _, program)| program.starts_with(MACHINE));
    let machine = machine.filter_map(|(pid, ..)| Some((*pid, win::look_at(*pid)?)));
    // An older one is the child of somebody who had this id before.
    Some((own, machine.filter(|(_, child)| child.created >= own.created).collect()))
}

impl Engine for GoogleEngine {
    fn define(&self, avd_home: &Path, name: &str, hardware: &Hardware) -> Result<(), EngineError> {
        let folder = avd_home.join(format!("{name}.avd"));
        let write = |path: PathBuf, text: String| {
            fs::write(&path, text).map_err(|source| EngineError::Write { path, source })
        };
        let snapshots = folder.join(SNAPSHOTS);
        fs::create_dir_all(&snapshots)
            .map_err(|source| EngineError::Write { path: snapshots.clone(), source })?;
        // Halves the saved memory, 2 GB for a usual phone. Not every disk can
        // do it, and then the phone just takes more space.
        let _ = win::compress(&snapshots);
        write(folder.join("config.ini"), config_ini(hardware))?;
        write(folder.join("environment.ini"), format!("version=1\nscene.mode={ROOM}\n"))?;
        if let Some(source) = &hardware.modem {
            let target = hardware.ramdisk_folder.join(sim::FOLDER);
            sim::install(source, &target, &hardware.sim)
                .map_err(|source| EngineError::Write { path: target, source })?;
            // The phone goes on with its own copy as long as it has one.
            let copy = folder.join(CARD_IN_USE);
            remove_folder(&copy).map_err(|source| EngineError::Write { path: copy, source })?;
        }
        write(
            avd_home.join(format!("{name}.ini")),
            format!("avd.ini.encoding=UTF-8\npath={}\n", folder.display()),
        )
    }

    fn furnish(&self, files: &Files, storage_gb: u32) -> Result<(), EngineError> {
        self.make_disks(files)?;
        let disk = files.folder().join(DATA);
        disk::prepare(&disk).map_err(|source| EngineError::Write { path: disk.clone(), source })?;
        let mut resize = Command::new(self.best().join("qemu-img.exe"));
        resize.args(["resize", "-f", "qcow2"]).arg(&disk);
        resize.arg(disk::data_bytes(storage_gb).to_string());
        let out = command::run(resize, Duration::from_secs(30))?;
        if out.code == 0 { Ok(()) } else { Err(EngineError::Refused(out.text.trim().to_string())) }
    }

    fn launch(&self, launch: &Launch) -> Result<ProcessRef, EngineError> {
        let program = self.folder(launch.build).join("emulator.exe");
        let run_error =
            |source| EngineError::Run { program: program.display().to_string(), source };
        let log = File::create(&launch.log)
            .map_err(|source| EngineError::Write { path: launch.log.clone(), source })?;
        let errors = log.try_clone().map_err(run_error)?;
        // Some other emulator may have closed without our noticing.
        clear_up();
        if !launch.cold {
            saved::free_processors(&launch.avd_home.join(format!("{}.avd", launch.name)));
        }
        let child = kept_home(&program)
            .args(arguments(launch))
            // Here the engine looks for a running `netsimd` and starts one if
            // there is none. By default all emulators of a user share it, and
            // then two resumed phones may have the same address in one network.
            .env("TMPDIR", &launch.network)
            .env("ANDROID_AVD_HOME", &launch.avd_home)
            .env("ANDROID_HOME", &self.sdk)
            .env("ANDROID_SDK_ROOT", &self.sdk)
            // OBS, Steam and others hang themselves into every program that
            // uses Vulkan. The two exceptions choose the graphics card.
            .env("VK_LOADER_LAYERS_DISABLE", "~implicit~")
            .env("VK_LOADER_LAYERS_ALLOW", "VK_LAYER_NV_optimus,VK_LAYER_AMD_switchable_graphics*")
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(errors)
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map_err(run_error)?;
        let process = ProcessRef::of(child.id()).ok_or_else(|| {
            EngineError::Refused(format!("emulator exited at once, see {}", launch.log.display()))
        })?;
        Ok(process)
    }

    fn connect(&self, launch: &Launch, process: ProcessRef) -> Result<(), EngineError> {
        if launch.way == Way::Engine { Ok(()) } else { start_router(launch, process) }
    }

    fn builds(&self) -> Vec<Option<u32>> {
        let own = self.own.as_deref().is_some_and(own::is_there).then_some(Some(own::BUILD));
        own.into_iter().chain([None]).collect()
    }

    fn copy(&self, from: &Files, to: &Files) -> Result<(), EngineError> {
        let (old, new) = (from.folder(), to.folder());
        let state = new.join(SNAPSHOTS);
        copy_files(&old, &new, &is_kept)
            .and_then(|()| copy_files(&old.join(SNAPSHOTS), &state, &|_| true))
            .and_then(|()| move_state(&state.join(STATE), from, to))
            .map_err(|source| EngineError::Write { path: new, source })
    }

    fn usage(&self, processes: &[ProcessRef]) -> Vec<Option<Usage>> {
        let all = win::processes();
        let cost = |process: &ProcessRef| {
            let (own, machine) = machine_of(*process, &all)?;
            let own = Usage { cpu: own.cpu, ram_mb: own.ram_mb };
            Some(machine.iter().fold(own, |sum, (_, child)| Usage {
                cpu: sum.cpu + child.cpu,
                ram_mb: sum.ram_mb + child.ram_mb,
            }))
        };
        processes.iter().map(cost).collect()
    }

    fn give_back(&self, process: ProcessRef) {
        for (pid, _) in machine_of(process, &win::processes()).map_or(Vec::new(), |(_, all)| all) {
            win::empty_working_set(pid);
        }
    }

    fn is_alive(&self, process: ProcessRef) -> bool {
        let alive = win::running_since(process.pid) == Some(process.created);
        if !alive {
            clear_up();
        }
        alive
    }

    fn is_online(&self, port: u16) -> bool {
        self.adb_once(port, &["get-state"], 10).is_ok_and(|out| out.text.trim() == "device")
    }

    fn is_booted(&self, port: u16) -> bool {
        let script = "getprop sys.boot_completed; pm path android";
        self.adb_once(port, &["shell", script], 10).is_ok_and(|out| {
            out.code == 0 && out.text.starts_with('1') && out.text.contains("package:")
        })
    }

    fn guest_load(&self, port: u16) -> Option<f64> {
        let script = "head -1 /proc/stat; sleep 3; head -1 /proc/stat";
        busy_share(&self.adb(port, &["shell", script], 15).ok()?.text)
    }

    fn install(&self, port: u16, apk: &Path) -> Result<(), EngineError> {
        let out = self.adb(port, &["install", "-r", &apk.to_string_lossy()], 300)?;
        if out.code == 0 { Ok(()) } else { Err(EngineError::Refused(out.text.trim().to_string())) }
    }

    fn shell(&self, port: u16, command: &str) -> Result<Output, EngineError> {
        self.adb(port, &["shell", command], 300)
    }

    fn watch(
        &self,
        port: u16,
        side: u32,
        each: &mut dyn FnMut(Option<Frame>) -> bool,
    ) -> Result<(), EngineError> {
        // Its own connection, as this one stays busy for as long as it runs.
        Link::open(port)?.watch(side, each)
    }

    fn screenshot(&self, port: u16, side: u32) -> Result<Frame, EngineError> {
        let image: control::Image =
            Link::open(port)?.ask("getScreenshot", control::ImageFormat::rgb(side))?;
        image.into_frame().ok_or_else(|| EngineError::Refused("the screen is off".to_string()))
    }

    fn input(&self, port: u16, input: &Input) -> Result<(), EngineError> {
        match input {
            Input::Touch(touch) => self.send(port, "sendTouch", control::TouchEvent::from(*touch)),
            Input::Key(key) => self.send(port, "sendKey", control::KeyboardEvent::press(key)),
            Input::Text(text) => {
                for (number, part) in screen::parts(text).into_iter().enumerate() {
                    match part {
                        Part::Keys(keys) => {
                            if number > 0 {
                                thread::sleep(KEYS_PAUSE);
                            }
                            self.send(port, "sendKey", control::KeyboardEvent::typed(keys))?;
                        }
                        Part::Paste(words) => self.input(port, &Input::Paste(words.to_string()))?,
                    }
                }
                Ok(())
            }
            Input::Paste(text) => {
                let old = self.adb(port, &["shell", guest::CLIPBOARD_STAMP], 20)?;
                if old.code != 0 {
                    return Err(EngineError::Refused(old.text.trim().to_string()));
                }
                self.send(port, "setClipboard", control::ClipData { text: text.clone() })?;
                self.script(port, &guest::paste(old.text.trim()))
            }
        }
    }

    fn adjust(&self, port: u16, change: &Change) -> Result<(), EngineError> {
        change.check()?;
        match change {
            Change::Battery(battery) => {
                // Android reads all of it when the engine tells the level.
                let _ = self.script_within(port, &guest::battery(*battery), 10);
                self.send(port, "setBattery", control::BatteryState::from(*battery))
            }
            Change::Storage(room_mb) => self.script(port, &guest::storage(*room_mb)),
            Change::Light(lux) => self.send(port, "setPhysicalModel", control::light(*lux)),
            Change::Place(place) => self.send(port, "setGps", control::GpsState::from(*place)),
            Change::Posture(posture) => {
                for model in control::physical_models(posture) {
                    self.send(port, "setPhysicalModel", model)?;
                }
                Ok(())
            }
            Change::Picture(picture) => {
                let mode = picture.as_deref().and_then(change::scene_mode);
                let mode = mode.unwrap_or_else(|| ROOM.to_string());
                self.send(port, "setEnvironment", control::Environment::scene(mode))
            }
            Change::Network(network) => self.script(port, &guest::network(*network)),
            Change::Language(tag) => self.script(port, &guest::language(tag)),
            Change::Timezone(zone) => self.script(port, &guest::timezone(zone)),
            Change::Quiet => self.script(port, &guest::quiet()),
            Change::Nfc => self.script(port, "cmd nfc enable-nfc"),
            Change::Sparing(on) => self.script(port, &guest::sparing(*on)),
            Change::Renew(id) => self.script(port, &guest::renew(id)),
            Change::Root(true) => self.root_on(port),
            Change::Root(false) => self.root_off(port),
            Change::Gpu(gpu) => self.name_gpu(port, gpu),
            Change::Mend => self.start_wake(port),
            Change::AccessPoint(numeric) => self.script(port, &guest::access_point(numeric)),
            Change::Look(look) => {
                guest::look(look).map_or(Ok(()), |script| self.script(port, &script))
            }
        }
    }

    fn request_stop(&self, port: u16) -> Result<bool, EngineError> {
        // Fresh writes are still in the memory of Android. The saved state has
        // that memory, but a cold start sees only the disk and would lose them.
        // A phone that does not answer must still be closed.
        // It takes a moment, on a slow disk some seconds.
        let hung =
            matches!(self.adb(port, &["shell", "sync"], 40), Err(EngineError::TimedOut { .. }));
        self.adb(port, &["emu", "kill"], 30).map(|_| !hung)
    }

    fn kill(&self, process: ProcessRef) -> Result<(), EngineError> {
        process.end();
        Ok(())
    }

    fn end_abandoned(&self, ramdisk: &Path) {
        let ramdisk = ramdisk.display().to_string().to_lowercase();
        for (pid, _, program) in win::processes() {
            let program = program.to_ascii_lowercase();
            let machine = program == "emulator.exe" || program.starts_with("qemu-system-");
            let line = || win::command_line(pid).unwrap_or_default().to_lowercase();
            if machine && line().contains(&ramdisk) {
                ProcessRef::of(pid).inspect(ProcessRef::end);
            }
        }
    }

    fn port_is_free(&self, port: u16) -> bool {
        // The console uses the even port, adb the next one.
        let [wifi, mobile] = card_ports(port);
        [port, port + 1, control_port(port), wifi, mobile]
            .iter()
            .all(|p| TcpListener::bind(("127.0.0.1", *p)).is_ok())
    }

    fn saved_at(&self, files: &Files) -> Option<u64> {
        let state = files.folder().join(SNAPSHOTS).join(STATE).join(SAVED);
        let time = fs::metadata(state).and_then(|file| file.modified()).ok()?;
        time.duration_since(UNIX_EPOCH).ok().map(|time| time.as_secs())
    }

    fn adapters(&self) -> Vec<u8> {
        litedroid_net::adapters()
    }

    fn is_adapter_free(&self, number: u8) -> bool {
        litedroid_net::is_free(number)
    }

    fn look(&self, proxy: &Proxy) -> Result<Exit, ProxyError> {
        litedroid_net::proxy::look(proxy)
    }

    fn devices(&self) -> Result<Vec<Device>, EngineError> {
        // A server that is not running yet needs some seconds to start.
        let mut adb = Command::new(self.adb_program());
        adb.args(["devices", "-l"]);
        let out = command::run(adb, Duration::from_secs(20))?;
        if out.code == 0 { Ok(devices(&out.text)) } else { Err(EngineError::Refused(out.text)) }
    }

    fn ask(&self, device: &str, script: &str) -> Result<String, EngineError> {
        let mut adb = Command::new(self.adb_program());
        adb.args(["-s", device, "shell", script]);
        let out = command::run(adb, Duration::from_secs(30))?;
        if out.code == 0 { Ok(out.text) } else { Err(EngineError::Refused(out.text)) }
    }

    fn free_ram_mb(&self) -> u64 {
        win::ram_mb().0
    }

    fn total_ram_mb(&self) -> u64 {
        win::ram_mb().1
    }

    fn free_disk_mb(&self, path: &Path) -> io::Result<u64> {
        win::free_disk_mb(path)
    }

    fn used_disk_mb(&self, folder: &Path) -> u64 {
        used_bytes(folder) >> 20
    }
}

fn is_kept(file: &Path) -> bool {
    // Every .img but the first layer has its changes in a .qcow2 next to it,
    // and they refer to each other by plain names.
    file.extension().is_some_and(|end| end == "img" || end == "qcow2")
        || file.file_name().is_some_and(|name| name == VERSION)
}

/// The engine resumes a state only on the hardware it was saved on, and names
/// and paths belong to its description.
fn move_state(state: &Path, from: &Files, to: &Files) -> io::Result<()> {
    let file = state.join("hardware.ini");
    // In another encoding or without a state the phone will just boot.
    let Ok(text) = fs::read_to_string(&file) else { return Ok(()) };
    let line = |line: &str| {
        let Some((key, value)) = line.split_once(" = ") else { return line.to_string() };
        let value = match key {
            "avd.name" | "avd.id" => to.name.clone(),
            "disk.ramdisk.path" => to.ramdisk.display().to_string(),
            _ => value
                .replace(&*from.folder().to_string_lossy(), &to.folder().to_string_lossy())
                .replace(&*from.avd_home.to_string_lossy(), &to.avd_home.to_string_lossy()),
        };
        format!("{key} = {value}")
    };
    fs::write(&file, text.lines().map(|old| line(old) + "\n").collect::<String>())
}

/// Copy those files of a folder that are `wanted`, with all inner folders.
fn copy_files(from: &Path, to: &Path, wanted: &dyn Fn(&Path) -> bool) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (old, new) = (entry.path(), to.join(entry.file_name()));
        if !wanted(&old) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::create_dir_all(&new)?;
            copy_files(&old, &new, wanted)?;
        } else {
            fs::copy(&old, &new)?;
        }
    }
    Ok(())
}

fn used_bytes(folder: &Path) -> u64 {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => used_bytes(&entry.path()),
            _ => win::used_bytes(&entry.path()),
        })
        .sum()
}

fn control_port(port: u16) -> u16 {
    port + 3000
}

/// Where the engine hands out the frames of the phone's Wi-Fi and those of its
/// mobile network.
fn card_ports(port: u16) -> [u16; 2] {
    [port + 13_000, port + 13_001]
}

/// An engine that closes leaves things behind that harm those still there.
fn clear_up() {
    win::switch_off(CLOSING);
    watchman::dismiss();
}

/// Start the program between the network of a phone and the world. It has
/// to live as long as the phone, so it is a process of its own: this one ends
/// earlier. It closes together with the engine.
fn start_router(launch: &Launch, process: ProcessRef) -> Result<(), EngineError> {
    let path = launch.network.join("router.log");
    let program = std::env::current_exe().unwrap_or_default();
    let log = File::create(&path);
    let log = log.map_err(|source| EngineError::Write { path: path.clone(), source })?;
    let way = Option::<u8>::from(launch.way).unwrap_or_default();
    let numbers = [u32::from(way), u32::from(launch.port), process.pid];
    let started = Command::new(&program)
        .arg(ROUTER)
        .args(numbers.map(|number| number.to_string()))
        .arg(launch.avd_home.join(format!("{}.avd", launch.name)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log)
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn();
    let program = program.display().to_string();
    let mut child = started.map_err(|source| EngineError::Run { program, source })?;
    if let (Some(mut input), Some(through)) = (child.stdin.take(), &launch.through) {
        // Not as an argument, which every other program could read. If it does
        // not arrive, there will be no answer below.
        let _ = input.write_all(json!(through).to_string().as_bytes());
    }
    // It says one line when it has what it needs, or ends within some seconds.
    let mut line = String::new();
    let said = child.stdout.take().map(|out| BufReader::new(out).read_line(&mut line));
    if matches!(said, Some(Ok(length)) if length > 0) {
        return Ok(());
    }
    let reason = fs::read_to_string(&path).unwrap_or_default();
    let what = launch
        .way
        .adapter()
        .map_or("the way to the proxy".to_string(), |number| format!("network adapter {number}"));
    Err(EngineError::Refused(format!("{what} does not work: {}", reason.trim())))
}

/// Wait for the engine to end. With its own Wi-Fi it hangs at that every second
/// time, one thread waiting for another, until its watchman comes after 20 s.
/// Returns true as soon as this is the case.
fn outlives_its_work(avd: &Path, process: ProcessRef) -> bool {
    let unsaved = avd.join(SNAPSHOTS).join(STATE).join(UNSAVED);
    let (mut closing, mut since) = (false, None);
    while ProcessRef::of(process.pid) == Some(process) {
        // The disks are not touched before that: the engine may be opening them.
        closing = closing || !unsaved.exists() && is_closing(process);
        if closing && has_let_go(avd) {
            if since.get_or_insert_with(Instant::now).elapsed() > FAREWELL {
                return true;
            }
        } else {
            since = None;
        }
        thread::sleep(Duration::from_millis(500));
    }
    false
}

/// An engine tells that it closes by starting a watchman for itself.
fn is_closing(process: ProcessRef) -> bool {
    let all = win::processes();
    let machines = machine_of(process, &all).map_or(Vec::new(), |(_, machines)| machines);
    // An older one waits for somebody who had this id before.
    let is_younger = |pid| win::running_since(pid) >= Some(process.created);
    let is_watched = |(_, watched)| machines.iter().any(|(pid, _)| *pid == watched);
    watchman::of(&all).any(|one| is_watched(one) && is_younger(one.0))
}

/// Whether the engine has saved the state of its phone and closed all disks, so
/// that nothing gets lost any more.
pub fn has_let_go(avd: &Path) -> bool {
    if avd.join(SNAPSHOTS).join(STATE).join(UNSAVED).exists() {
        return false;
    }
    let files = fs::read_dir(avd).into_iter().flatten().flatten().map(|entry| entry.path());
    let disks: Vec<_> =
        files.filter(|path| path.extension().is_some_and(|e| e == "qcow2")).collect();
    // Windows refuses this while anybody else has the file open.
    let is_closed = |disk: &PathBuf| File::options().read(true).share_mode(0).open(disk).is_ok();
    !disks.is_empty() && disks.iter().all(is_closed)
}

/// What `litedroid` does when it is started by `start_router`.
pub fn route(way: u8, port: u16, pid: u32, avd: PathBuf) -> io::Result<()> {
    let through: Option<Through> = match Way::from(Some(way)) {
        Way::Proxy => Some(serde_json::from_reader(io::stdin())?),
        _ => None,
    };
    let process = ProcessRef::of(pid);
    let is_alive = move || process.is_some() && ProcessRef::of(pid) == process;
    let farewell = thread::spawn(move || {
        if let Some(process) = process.filter(|process| outlives_its_work(&avd, *process)) {
            eprintln!("the engine has saved everything but does not end; ending it");
            process.end();
        }
        clear_up();
    });
    let ready = || drop(writeln!(io::stdout(), "ready"));
    let ports = card_ports(port);
    if let Some(through) = through {
        ready();
        litedroid_net::run_proxied(&through, ports, &is_alive)?;
    } else {
        litedroid_net::run(way, ports[0], &is_alive, &ready)?;
    }
    let _ = farewell.join();
    Ok(())
}

pub fn config_ini(hardware: &Hardware) -> String {
    let Hardware { width, height, dpi, ram_mb, cores, sysdir, tag, refresh_hz, .. } = hardware;
    let pressure = if hardware.model.has(dress::BAROMETER) { "yes" } else { "no" };
    format!(
        "abi.type=x86_64\nhw.cpu.arch=x86_64\nhw.cpu.ncore={cores}\nhw.ramSize={ram_mb}M\n\
         hw.gpu.enabled=yes\nhw.gpu.mode=host\nhw.keyboard=yes\n\
         hw.lcd.width={width}\nhw.lcd.height={height}\nhw.lcd.density={dpi}\n\
         hw.lcd.vsync={refresh_hz}\n\
         skin.name={width}x{height}\nskin.path=_no_skin\nshowDeviceFrame=no\n\
         hw.sensors.temperature=no\nhw.sensors.humidity=no\nhw.sensors.pressure={pressure}\n\
         disk.dataPartition.size=6G\nimage.sysdir.1={sysdir}\ntag.id={tag}\n"
    )
}

pub fn arguments(launch: &Launch) -> Vec<String> {
    let mut args = vec!["-avd".to_string(), launch.name.clone()];
    args.extend(["-port".into(), launch.port.to_string()]);
    args.extend(["-memory".into(), launch.ram_mb.to_string()]);
    args.extend(["-ramdisk".into(), launch.ramdisk.display().to_string()]);
    args.extend(["-gpu", "host", "-no-boot-anim", "-no-metrics"].map(String::from));
    // The engine often fails at its very end, when everything is saved. With a
    // window it then asks about a report at the next start and waits for ever.
    // A report would also show Google the memory of the phone.
    args.extend(["-crash-report-mode", "disabled"].map(String::from));
    // Without this no state is saved while an app draws with Vulkan, as Chrome
    // does on Android 17, and the state from before is deleted.
    let features = if launch.nfc { "VulkanSnapshots,Nfc" } else { "VulkanSnapshots" };
    args.extend(["-feature", features].map(String::from));
    // Without the token anyone on the network could control the phone.
    args.extend(["-grpc".into(), control_port(launch.port).to_string(), "-grpc-use-token".into()]);
    // init reads the profile's properties only on an unlocked device.
    let unlocked = "androidboot.verifiedbootstate=orange";
    for option in [unlocked, dress::RUN] {
        args.extend(["-append-userspace-opt", option].map(String::from));
    }
    if let Some(version) = &launch.bootloader {
        let option = format!("androidboot.bootloader={version}");
        args.extend(["-append-userspace-opt".into(), option]);
    }
    // The engine would take the dots per inch of the glass for this.
    args.extend(["-prop".into(), format!("qemu.sf.lcd_density={}", launch.density)]);
    // Unlike the other camera modes, this one can change its picture later.
    args.extend(["-camera-back", "environment", "-camera-front", "environment"].map(String::from));
    if let Some(zone) = &launch.timezone {
        args.extend(["-timezone".into(), zone.clone()]);
    }
    if let Some(serial) = &launch.serial {
        // The flag for this, `-android-serialno`, hangs emulator 37.3.10. This
        // goes into the boot configuration after the engine's own number, and
        // `:=` replaces it there; a plain `=` would be a mistake for the kernel.
        let option = format!("androidboot.serialno:={serial}");
        args.extend(["-append-userspace-opt".into(), option]);
    }
    // The engine has to listen: connecting to somebody fails on Windows.
    let [wifi, mobile] = card_ports(launch.port).map(|port| format!("listen=127.0.0.1:{port}"));
    if launch.way != Way::Engine {
        // Otherwise the frames go to `netsimd` whatever comes next.
        args.extend(["-feature", "-WiFiPacketStream", "-wifi-socket", &wifi].map(String::from));
    }
    if launch.way == Way::Proxy {
        // Apps may ask for the mobile network even while there is Wi-Fi.
        args.extend(["-net-socket".into(), mobile]);
    }
    if launch.ram_mb < FULL_RAM_MB {
        args.push("-lowram".into());
    }
    if launch.headless {
        args.extend(["-no-window", "-no-audio"].map(String::from));
    }
    if launch.cold {
        args.push("-no-snapshot-load".into());
    }
    args
}

/// The engine, unable to go to the internet for itself. It asks Google for news
/// about itself at a start and has no switch for that, so Google would see this
/// computer together with a phone that is behind a proxy. Its library for that
/// (curl) looks for a proxy in these variables; nothing of a phone does.
pub fn kept_home(program: impl AsRef<OsStr>) -> Command {
    let mut engine = Command::new(program);
    engine.env("ALL_PROXY", NOWHERE).env_remove("HTTPS_PROXY");
    engine
}

/// Whether `adb` had nobody to give a command to. These are its own words and
/// nothing else: a command that has run must not run twice.
pub fn is_away(out: &Output) -> bool {
    let said = out.text.trim();
    let own = said.strip_prefix("adb.exe: ").or_else(|| said.strip_prefix("error: "));
    out.code != 0 && own == Some("device offline")
}

/// Busy share between two aggregated `cpu` lines of /proc/stat.
pub fn busy_share(text: &str) -> Option<f64> {
    let mut samples = text.lines().filter_map(|line| {
        let ticks: Vec<u64> =
            line.strip_prefix("cpu ")?.split_whitespace().map_while(|t| t.parse().ok()).collect();
        let idle = ticks.get(3)? + ticks.get(4)?;
        Some((ticks.iter().sum::<u64>(), idle))
    });
    let (first, second) = (samples.next()?, samples.next()?);
    let total = second.0.checked_sub(first.0).filter(|t| *t > 0)?;
    let idle = second.1.saturating_sub(first.1);
    Some(total.saturating_sub(idle) as f64 / total as f64)
}
