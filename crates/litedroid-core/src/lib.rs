//! Life of a phone: create, start, stop, reset, delete.
//!
//! There is no background service. State is kept in files, and whether a
//! phone runs is decided by looking at its process.

mod abroad;
mod battery;
mod identity;
mod line;
mod player;
mod route;
mod settings;
mod shelf;
mod store;

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use litedroid_engine::{
    Attached, Engine, EngineError, FOR_APPS_MB, Files, Gpu, Hardware, Launch, Look, Operator,
    Output, ProcessRef, Sim, Through, Usage, Way, dress,
};
use litedroid_images::{Entry, Image, ImageError};
use litedroid_profiles::{Profile, ProfileError, collect, report};
use serde::{Serialize, Serializer};
use thiserror::Error;

pub use abroad::language;
pub use identity::Identity;
use line::{Line, Spot, WAITING};
pub use litedroid_engine::{
    Battery, Change, Device, Exit, Frame, Input, Network, Place, Proxy, ProxyError, Site, Touch,
};
pub use player::spawn_player;
pub use route::Route;
pub use settings::{Motion, Proxied, Settings, Turn};
pub use shelf::{Known, Shelf};
use store::{Record, Run, Store};

/// adb only finds emulators by itself up to port 5585. 5554 is left to Android Studio.
const PORTS: std::ops::RangeInclusive<u16> = 5556..=5584;
/// Of the processor of a phone. More of them only take turns with each other.
const CORES: std::ops::RangeInclusive<u32> = 2..=8;
/// Space a phone needs besides its saved memory, and what must stay free.
const PHONE_DISK_MB: u64 = 3_000;
const DISK_RESERVE_MB: u64 = 10_000;
const AFRESH: Start = Start { headless: true, cold: true, root: None, direct: None };
const GIVEN_UP: &str =
    "Android booted from scratch this once: its state was saved by another engine";
const LOST: &str = "it was closed by its window, so the last changes of its apps may be missing";
/// What a phone with `Settings::direct` tells after a start without an adapter.
const NO_ADAPTER_NOW: &str = "no network adapter was free, so Windows opens the connections of this phone until its next start";
const RENEWING: &str = "giving it identifiers of its own, this takes a minute or two";
/// Measured on Android 17: a 2048 MB phone takes about 2900 MB of the host.
const ENGINE_RAM_MB: u64 = 900;
/// How long a new phone may take to claim its memory from Windows.
const CLAIM_SECONDS: u64 = 30;
/// The first boot keeps two cores busy, and more of them at once only slow
/// each other down.
const PREPARED_AT_ONCE: usize = 3;
/// A phone keeps its two cores and the engine busy while it starts or stops.
/// Measured with 16 threads and four saved phones: all at once 8 s with peaks of
/// 68 % of the processor, two at once 9 s and 46 %, one by one 15 s and 38 %.
const THREADS_PER_PHONE: usize = 8;
/// What a new phone leaves to Windows and other programs: a twentieth of all
/// memory. Without it the whole computer begins to swap.
const RAM_RESERVE: u64 = 20;
/// A phone holds all memory Android has ever touched, about 2.8 GB, and works
/// with a third of it. When less than this part of all memory is free, phones
/// at rest let go of what they do not use.
const CROWDED: u64 = 3;
/// With less than this part even busy ones do, before Windows begins to swap.
const FULL: u64 = 8;
/// With less than this it has nothing worth giving.
const HELD_MB: u64 = 900;
/// Processor cores a phone keeps busy when somebody uses it.
const WORKING: f64 = 0.5;
/// Android breaks its files when the disk of the computer runs full. Its memory
/// comes on top, which is written when the phone stops.
const START_DISK_MB: u64 = 2_000;
/// A room in the evening. The engine itself keeps its phones in the dark.
const ROOM_LUX: f32 = 140.0;
/// Share of one processor core below which a machine stands still. While a phone
/// resumes it uses one to three cores, and one that hangs next to nothing.
const PULSE: f64 = 0.1;
/// The same for the memory it reads or loses, in megabytes a second.
const PULSE_MB: f64 = 1.0;
/// Guest CPU share below which Android has finished its start-up work.
const CALM: f64 = 0.15;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error(
        "bad phone name {0:?}: use a-z, 0-9 and -, up to 31 characters, starting with a letter or digit"
    )]
    BadName(String),
    #[error("phone {0:?} already exists")]
    Exists(String),
    #[error("there is no phone {0:?}; see `litedroid list`")]
    Unknown(String),
    #[error("{model} came out with Android {first}, there was no Android {android} for it")]
    NotForThisPhone { model: String, android: u32, first: u32 },
    #[error("{0} MB of memory is not supported; use 1536 to 16384")]
    BadRam(u32),
    #[error("a phone cannot have {0} cores; use 2 to 8")]
    BadCores(u32),
    #[error("not enough resources: {need} MB of disk space needed, {free} MB free")]
    LowDisk { need: u64, free: u64 },
    #[error(
        "not enough resources: {need} MB of memory needed, {free} MB free; stop another phone or program"
    )]
    LowRam { need: u64, free: u64 },
    #[error("phone {name:?} is running on port {port}; stop it first")]
    AlreadyRunning { name: String, port: u16 },
    #[error("phone {0:?} is not running; start it first")]
    NotRunning(String),
    #[error("no free port between 5556 and 5584")]
    NoPort,
    #[error("the direct network needs adapters in Windows; run `litedroid adapters install`")]
    NoAdapters,
    #[error("this phone has no proxy; give its address first")]
    NoProxy,
    #[error("none of the {0} network adapters is free; stop a phone with the direct network")]
    NoFreeAdapter(usize),
    #[error("the emulator closed before Android started, see {log}", log = .0.display())]
    Exited(PathBuf),
    #[error("Android did not start within {seconds} s, see {log}", log = .log.display())]
    BootTimeout { seconds: u64, log: PathBuf },
    #[error(
        "phone {0:?} did not close in time and was ended by force; its last changes may be lost"
    )]
    Killed(String),
    #[error(
        "phone {0:?} could not be closed even by force; close its emulator.exe in Task Manager"
    )]
    StillAlive(String),
    #[error("phone {0:?} is busy with another litedroid command")]
    Busy(String),
    #[error(
        "phone {0:?} is not prepared yet; if nothing is preparing it, run `litedroid reset {0}`"
    )]
    Unready(String),
    #[error("there is no profile {0:?}; see `litedroid profiles`")]
    UnknownProfile(String),
    #[error("profile {0:?} belongs to litedroid itself; give yours another id")]
    BuiltinProfile(String),
    #[error("bad profile id {0:?}: use a-z, 0-9 and -, up to 64 characters")]
    BadProfileId(String),
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error("no phone {0:?} is attached to the computer; see `litedroid devices`")]
    UnknownDevice(String),
    #[error("phone {0:?} does not let itself be read; allow USB debugging on its screen")]
    Unauthorized(String),
    #[error("phone {0:?} does not answer; attach it again")]
    Offline(String),
    #[error("Windows gave no random numbers: {0}")]
    NoRandom(io::Error),
    #[error(transparent)]
    Proxy(#[from] ProxyError),
    #[error("the proxy works, but nobody knows where it is; try later or do not follow it")]
    NoPlace,
    #[error("language, time zone and place follow the proxy of this phone; end that first")]
    Follows,
    #[error("cannot use this route: {0}")]
    BadRoute(String),
    #[error("{path}: {source}", path = .path.display())]
    File { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    Image(#[from] ImageError),
}

#[derive(Debug, Clone)]
pub struct NewPhone {
    pub profile: Profile,
    pub android: u32,
    pub ram_mb: u32,
    pub cores: u32,
    /// From the first start on, which already tells Google about the phone.
    pub proxy: Option<Proxied>,
}

#[derive(Debug, Clone, Copy)]
pub struct Start {
    pub headless: bool,
    pub cold: bool,
    /// Whether apps can become root from now on; `None` leaves it as it was.
    pub root: Option<bool>,
    /// The same for the direct network, see `Settings::direct`.
    pub direct: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Started {
    pub port: u16,
    /// The saved state did not come back to life, so Android booted afresh.
    /// Apps and files are kept, only what was open is lost.
    pub recovered: bool,
    /// Settings the phone did not accept; it runs nevertheless.
    pub warnings: Vec<String>,
    /// Where its proxy ends.
    pub exit: Option<Exit>,
}

#[derive(Default)]
struct Restored {
    /// What the phone refused.
    warnings: Vec<String>,
    /// Android has stopped answering altogether.
    frozen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum State {
    Stopped,
    Starting {
        port: u16,
    },
    Running {
        port: u16,
    },
    /// The process ended without `stop`: a crash or a closed window.
    Exited,
    /// Being prepared right now, or the preparation failed.
    Unready,
    /// Its description cannot be read; it can only be deleted.
    Damaged,
}

#[derive(Debug, Clone, Serialize)]
pub struct Phone {
    pub name: String,
    pub model: String,
    pub android: u32,
    pub ram_mb: u32,
    pub cores: u32,
    /// Pixels of the screen held upright.
    pub width: u32,
    pub height: u32,
    #[serde(flatten)]
    pub state: State,
    /// `None` for a phone made by an older version, which shares them with
    /// others like it until it is renewed.
    pub identity: Option<Identity>,
    pub settings: Settings,
    /// Only for a phone that is on.
    pub online: Option<Online>,
}

/// How a phone that is on reaches the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Online {
    #[serde(serialize_with = "way_in_words")]
    pub way: Way,
    /// Its settings ask for another way since then, which takes a restart.
    pub outdated: bool,
    /// As it is right now, set by somebody or not.
    pub battery: Battery,
}

fn way_in_words<S: Serializer>(way: &Way, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(match way {
        Way::Engine => "windows",
        Way::Adapter(_) => "direct",
        Way::Proxy => "proxy",
    })
}

/// What the computer has left, and what every phone takes.
#[derive(Debug, Clone, Serialize)]
pub struct Host {
    pub free_ram_mb: u64,
    pub total_ram_mb: u64,
    pub free_disk_mb: u64,
    /// Network adapters for phones with the direct network.
    pub adapters: usize,
    /// Whether phones use an engine of our own; with the one of the SDK they get
    /// slow after a while.
    pub own_engine: bool,
    pub phones: BTreeMap<String, Load>,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Load {
    /// Processor cores in use on average since the last question; `None` for
    /// the first one and for a stopped phone.
    pub cores: Option<f64>,
    pub ram_mb: Option<u64>,
    pub disk_mb: u64,
}

/// Processor time a phone had used by some moment.
#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    cpu: Duration,
    cores: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub first_boot: Duration,
    pub boot: Duration,
    /// How long a saved state may take to answer before we boot afresh.
    pub resume: Duration,
    /// How long it may stay silent altogether. One of about thirty states never
    /// wakes up: the engine loses a timer of the second CPU.
    pub silent: Duration,
    /// How long its processor may do nothing before it answers.
    pub still: Duration,
    pub stop: Duration,
    pub settle: Duration,
    /// How long to wait for another command that uses the same phone.
    pub lock: Duration,
    /// How long the port of a phone may stay busy before the phone takes another.
    pub port: Duration,
    pub poll: Duration,
    /// Pause between two movements of a phone, and between two points of a route.
    pub tick: Duration,
    pub place: Duration,
    /// How often a phone looks whether others need its memory.
    pub crowd: Duration,
    /// How many phones may start at once, and how many may stop.
    pub at_once: usize,
    /// Shortest time worth measuring the load of a phone over.
    pub sample: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            first_boot: Duration::from_secs(300),
            boot: Duration::from_secs(180),
            // Usually 2 s, but a cheap disk that is still busy with earlier
            // writes needs minutes. Giving up early makes that worse: a fresh
            // boot writes 2 GB more, and a forced stop loses data.
            resume: Duration::from_secs(150),
            // A busy computer needs up to 20 s, a cheap disk more.
            silent: Duration::from_secs(60),
            // A healthy phone at rest does next to nothing as well, and adb needs
            // up to 20 s for its answer when the computer is busy.
            still: Duration::from_secs(30),
            stop: Duration::from_secs(300),
            settle: Duration::from_secs(150),
            lock: Duration::from_secs(5),
            port: Duration::from_secs(3),
            poll: Duration::from_millis(250),
            // The engine smooths what happens in between.
            tick: Duration::from_millis(100),
            place: Duration::from_secs(1),
            crowd: Duration::from_secs(30),
            sample: Duration::from_secs(1),
            at_once: (thread::available_parallelism().map_or(1, usize::from) / THREADS_PER_PHONE)
                .clamp(1, 2),
        }
    }
}

pub struct Manager<E> {
    engine: E,
    sdk: PathBuf,
    store: Store,
    shelf: Shelf,
    limits: Limits,
    /// Processes started here, and whether their Android has answered already.
    booted: Mutex<HashMap<ProcessRef, bool>>,
    samples: Mutex<HashMap<ProcessRef, Sample>>,
    /// See `PREPARED_AT_ONCE` and what follows it.
    preparing: Line,
    starting: Line,
    stopping: Line,
}

impl<E: Engine> Manager<E> {
    pub fn new(engine: E, sdk: PathBuf, data: PathBuf) -> Self {
        let (shelf, limits) = (Shelf::new(data.join("profiles")), Limits::default());
        Self {
            engine,
            sdk,
            store: Store::new(data),
            shelf,
            limits,
            booted: Mutex::default(),
            samples: Mutex::default(),
            preparing: Line::default(),
            starting: Line::default(),
            stopping: Line::default(),
        }
    }

    pub fn with_limits(self, limits: Limits) -> Self {
        Self { limits, ..self }
    }

    pub fn engine(&self) -> &E {
        &self.engine
    }

    pub fn shelf(&self) -> &Shelf {
        &self.shelf
    }

    /// Real phones attached to the computer.
    pub fn devices(&self) -> Result<Vec<Device>, CoreError> {
        Ok(self.engine.devices()?)
    }

    /// Read the model of a real phone and keep it as a profile of one's own.
    /// Nothing is changed on the phone.
    pub fn collect(&self, serial: &str) -> Result<Profile, CoreError> {
        let device = self.engine.devices()?.into_iter().find(|device| device.serial == serial);
        match device.ok_or_else(|| CoreError::UnknownDevice(serial.to_string()))?.state {
            Attached::Ready => {}
            Attached::Unauthorized => return Err(CoreError::Unauthorized(serial.to_string())),
            Attached::Offline => return Err(CoreError::Offline(serial.to_string())),
        }
        let mut profile = collect::profile(&self.engine.ask(serial, collect::QUESTIONS)?)?;
        self.name_own(&mut profile);
        // What this way cannot tell may be known from a report.
        if let Ok(known) = self.shelf.find(&profile.device.id) {
            profile = profile.completed_by(&known);
        }
        self.shelf.keep(&profile.to_toml()?)
    }

    /// Add a model from the text of a file: a profile, or a report of Chek VM
    /// from a real phone. Such a report completes the model if it is known.
    pub fn add_profile(&self, text: &str) -> Result<Profile, CoreError> {
        if !text.trim_start().starts_with('{') {
            return self.shelf.keep(text);
        }
        let told = report::profile(text)?;
        let names =
            |profile: &Profile| [&profile.device.model, &profile.device.device].map(Clone::clone);
        let same =
            self.shelf.list()?.into_iter().filter(|known| names(&known.profile) == names(&told));
        // The own one, if there are both.
        let mut profile = match same.max_by_key(|known| known.own) {
            Some(known) => known.profile.completed_by(&told),
            None => told,
        };
        self.name_own(&mut profile);
        self.shelf.keep(&profile.to_toml()?)
    }

    /// Give a model read from a real phone an id that no other model has.
    fn name_own(&self, profile: &mut Profile) {
        if shelf::is_builtin(&profile.device.id) {
            profile.device.id += "-own";
        }
        // Shops sell different models under one name.
        let same_name = self.shelf.find(&profile.device.id);
        if same_name.is_ok_and(|known| known.device.model != profile.device.model) {
            let words = [&profile.device.id, &profile.device.model].map(|text| collect::id(text));
            profile.device.id = words.join("-");
        }
    }

    /// Find out quickly whether `create` has a chance.
    pub fn check_new(&self, name: &str, new: &NewPhone) -> Result<(), CoreError> {
        self.check_free(name)?;
        let device = &new.profile.device;
        if !new.profile.supports(new.android) {
            return Err(CoreError::NotForThisPhone {
                model: device.model.clone(),
                android: new.android,
                first: device.android.iter().min().copied().unwrap_or_default(),
            });
        }
        if !(1536..=16384).contains(&new.ram_mb) {
            return Err(CoreError::BadRam(new.ram_mb));
        }
        if !CORES.contains(&new.cores) {
            return Err(CoreError::BadCores(new.cores));
        }
        Image::find(&self.sdk, new.android)?;
        Ok(())
    }

    fn check_free(&self, name: &str) -> Result<(), CoreError> {
        store::check_name(name)?;
        if self.store.exists(name) { Err(CoreError::Exists(name.to_string())) } else { Ok(()) }
    }

    /// Create a phone and do Android's slow first boot right away.
    /// Returns what the phone refused.
    pub fn create(
        &self,
        name: &str,
        new: &NewPhone,
        progress: &dyn Fn(&str),
    ) -> Result<Vec<String>, CoreError> {
        self.check_new(name, new)?;
        self.store.prepare()?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let record = Record {
            way: Way::Engine,
            build: None,
            android: new.android,
            ram_mb: new.ram_mb,
            cores: new.cores,
            ready: false,
            renewing: false,
            unfit: false,
            port: None,
            identity: Some(Identity::random(&new.profile)?),
            storage_gb: None,
            profile: new.profile.clone(),
        };
        self.add(name, &record)?;
        let known = Settings { proxy: new.proxy.clone(), ..Settings::default() };
        let mut warnings =
            self.set_up(name, record, known, progress).inspect_err(|_| self.give_up(name))?;
        if !new.profile.had(new.android) {
            let Profile { device, .. } = &new.profile;
            warnings.push(format!("a real {} never had Android {}", device.model, new.android));
        }
        Ok(warnings)
    }

    /// Forget a phone that could not be prepared; the error is told already.
    /// One that still runs must stay known, otherwise nobody could stop it.
    fn give_up(&self, name: &str) {
        if matches!(self.live(name), Ok(None)) {
            let _ = self.store.remove(name);
        }
    }

    fn add(&self, name: &str, record: &Record) -> Result<(), CoreError> {
        let _all = self.store.lock_all(self.limits.boot)?;
        self.check_free(name)?;
        self.check_disk(name, whole_phone(record), 0)?;
        self.store.add(name, record)
    }

    /// Find out quickly whether `copy` has a chance.
    pub fn check_copy(&self, from: &str, to: &str) -> Result<(), CoreError> {
        store::check_name(to)?;
        if !self.store.record(from)?.ready {
            return Err(CoreError::Unready(from.to_string()));
        }
        self.check_free(to)?;
        self.require_stopped(from)
    }

    /// Make a new phone with the apps, files and settings of a stopped one.
    ///
    /// Android has to boot once to get identifiers of its own. With `same` it
    /// keeps those of the original, and goes on exactly where that one is.
    /// `progress` is first called when the original is not needed any more.
    /// Returns what the phone refused.
    pub fn copy(
        &self,
        from: &str,
        to: &str,
        same: bool,
        progress: &dyn Fn(&str),
    ) -> Result<Vec<String>, CoreError> {
        self.check_copy(from, to)?;
        let original = self.store.share_phone(from, self.limits.lock)?;
        let _to = self.store.lock_phone(to, self.limits.lock)?;
        self.end_abandoned(from)?;
        self.check_copy(from, to)?;
        let twin = self.as_saved(from, self.store.record(from)?)?;
        let twin = Record { ready: false, port: None, ..twin };
        let mut record = twin.clone();
        if !same {
            record.identity = Some(Identity::random(&record.profile)?);
            record.renewing = false;
        }
        let unwritten = self.closed_run(from)?.is_some();
        self.add(to, &record)?;
        let finish = || {
            self.fill(from, to, &record)?;
            drop(original);
            let mut warnings = Vec::new();
            if !same {
                let _turn = self.take_turn(progress);
                progress(RENEWING);
                if unwritten {
                    self.write_down(to, &twin)?;
                }
                warnings = self.twice(to, progress, |_| {
                    let run = self.launch(to, &record, AFRESH)?;
                    self.become_another(to, &record, run, progress)
                })?;
            }
            let record = self.store.record(to)?; // may know its port by now
            self.store.set_record(to, &Record { ready: true, ..record })?;
            Ok(warnings)
        };
        finish().inspect_err(|_| self.give_up(to))
    }

    /// Find out quickly whether `renew` has a chance.
    pub fn check_renew(&self, name: &str) -> Result<(), CoreError> {
        if !self.store.record(name)?.ready {
            return Err(CoreError::Unready(name.to_string()));
        }
        self.require_stopped(name)
    }

    /// Give a stopped phone new identifiers. Its apps and files stay.
    /// Returns what the phone refused. If this breaks off, `start` tells so
    /// until it is done again.
    pub fn renew(&self, name: &str, progress: &dyn Fn(&str)) -> Result<Vec<String>, CoreError> {
        self.check_renew(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        self.check_renew(name)?;
        let old = self.store.record(name)?;
        self.check_disk(name, u64::from(old.ram_mb), 0)?;
        let _turn = self.take_turn(progress);
        progress(RENEWING);
        if self.closed_run(name)?.is_some() {
            self.write_down(name, &old)?;
        }
        let old = self.store.record(name)?; // may know another port by now
        let identity = Some(Identity::random(&old.profile)?);
        let profile = self.up_to_date(&old.profile);
        let record = Record { identity, profile, renewing: true, ..old.clone() };
        self.store.set_record(name, &record)?;
        let begin = self.define(name, &record).and_then(|()| self.launch(name, &record, AFRESH));
        let run = begin.inspect_err(|_| {
            // Android has not seen anything of this yet.
            if self.define(name, &old).is_ok() {
                let _ = self.store.set_record(name, &old);
            }
        })?;
        let mut run = Some(run);
        let warnings = self.twice(name, progress, |_| {
            let run = run.take().map_or_else(|| self.launch(name, &record, AFRESH), Ok)?;
            self.become_another(name, &record, run, progress)
        })?;
        let record = self.store.record(name)?; // here as well
        self.store.set_record(name, &Record { renewing: false, ..record })?;
        Ok(warnings)
    }

    /// Android keeps its last changes in memory until it is asked to write
    /// them to the disk. Nobody asked a phone that was closed by its window or
    /// by another program. Its saved state still has them, but a cold start
    /// ignores that. Returns false if nobody can go on with that state.
    fn write_down(&self, name: &str, record: &Record) -> Result<bool, CoreError> {
        // In the network it was in, or it could not go on.
        let settings = self.store.settings(name)?;
        let Record { way, build, .. } = self.as_saved(name, record.clone())?;
        // A phone that got a proxy since then must not be seen without it, and
        // one that lost it has no other network to go on with.
        if (way == Way::Proxy) != settings.proxy.is_some() || !self.engine.builds().contains(&build)
        {
            return Ok(false);
        }
        let direct = Some(way.adapter().is_some());
        let woken = self.wake(name, record, Start { cold: false, direct, ..AFRESH });
        self.store.set_settings(name, &settings)?;
        woken?;
        self.close(name).map(|_| true)
    }

    /// Make Android and Google's services in a phone that has just been
    /// launched forget who they were, and save it.
    fn become_another(
        &self,
        name: &str,
        record: &Record,
        run: Run,
        progress: &dyn Fn(&str),
    ) -> Result<Vec<String>, CoreError> {
        self.wait_boot(name, run, self.limits.boot)?;
        if let Err(error) = self.insist(name, run, &Change::Renew(identity::android_id()?)) {
            self.kill(name, run)?;
            self.store.clear_run(name)?;
            return Err(error);
        }
        let warnings = self.restore(name, record, run, true)?.warnings;
        self.save(name, run, progress)?;
        Ok(warnings)
    }

    /// Close a phone that has just booted. Every later start resumes the state
    /// saved now, so let Android finish its start-up work first.
    fn save(&self, name: &str, run: Run, progress: &dyn Fn(&str)) -> Result<(), CoreError> {
        progress("waiting for Android to calm down");
        self.wait(self.limits.settle, || {
            self.engine.guest_load(run.port).is_some_and(|load| load < CALM)
                || !self.engine.is_alive(run.process)
        });
        progress("saving the state");
        // An engine that falls right now closes as well, but has saved nothing.
        let is_saved = || self.engine.saved_at(&self.files(name)) >= Some(run.started);
        if self.close(name)? && is_saved() {
            Ok(())
        } else {
            Err(CoreError::Exited(self.store.log(name)))
        }
    }

    fn files(&self, name: &str) -> Files {
        Files {
            name: name.to_string(),
            avd_home: self.store.avd_home(name),
            ramdisk: self.store.ramdisk(name),
        }
    }

    /// The record with what the saved state of a phone needs. The engine also
    /// saves one when its window is closed, and then nobody has written this down.
    fn as_saved(&self, name: &str, record: Record) -> Result<Record, CoreError> {
        Ok(match self.closed_run(name)? {
            Some(Run { way, build, .. }) => Record { way, build, ..record },
            None => record,
        })
    }

    /// The last run of a phone if the engine has saved it without our asking. One
    /// that fell has saved nothing, and what is there is older than the files.
    fn closed_run(&self, name: &str) -> Result<Option<Run>, CoreError> {
        let run = self.store.run(name)?.filter(|run| !self.engine.is_alive(run.process));
        Ok(run.filter(|run| self.engine.saved_at(&self.files(name)) > Some(run.started)))
    }

    fn best(&self) -> Option<u32> {
        self.engine.builds().first().copied().flatten()
    }

    fn fill(&self, from: &str, to: &str, record: &Record) -> Result<(), CoreError> {
        self.define(to, record)?;
        self.engine.copy(&self.files(from), &self.files(to))?;
        let mut settings = self.store.settings(from)?;
        if let Some(picture) = &settings.picture {
            settings.picture = Some(self.store.keep_picture(to, picture)?);
        }
        self.store.set_settings(to, &settings)?;
        if let Some(route) = self.store.route(from)? {
            self.store.set_route(to, &route)?;
        }
        Ok(())
    }

    pub fn host(&self) -> Result<Host, CoreError> {
        self.store.prepare()?;
        let root = self.store.root();
        let free_disk_mb = self.free_disk_mb()?;
        let names = self.store.names()?;
        // A file in the middle of a change counts as a stopped phone.
        let live = |name: &String| self.live(name).ok().flatten().map(|run| run.process);
        let running: Vec<Option<ProcessRef>> = names.iter().map(live).collect();
        let processes: Vec<ProcessRef> = running.iter().flatten().copied().collect();
        let mut usages = self.engine.usage(&processes).into_iter();
        let mut samples = self.samples.lock().unwrap_or_else(PoisonError::into_inner);
        samples.retain(|process, _| processes.contains(process));
        let mut phones = BTreeMap::new();
        for (name, process) in names.into_iter().zip(running) {
            let disk_mb = self.engine.used_disk_mb(&root.join(&name));
            let usage = process.and_then(|process| Some((process, usages.next()??)));
            let cores =
                usage.and_then(|(process, usage)| self.cores(&mut samples, process, usage.cpu));
            let ram_mb = usage.map(|(_, usage)| usage.ram_mb);
            phones.insert(name, Load { cores, ram_mb, disk_mb });
        }
        let (free_ram_mb, total_ram_mb) = (self.engine.free_ram_mb(), self.engine.total_ram_mb());
        let adapters = self.engine.adapters().len();
        let own_engine = self.best().is_some();
        Ok(Host { free_ram_mb, total_ram_mb, free_disk_mb, adapters, own_engine, phones })
    }

    fn cores(
        &self,
        samples: &mut HashMap<ProcessRef, Sample>,
        process: ProcessRef,
        cpu: Duration,
    ) -> Option<f64> {
        let at = Instant::now();
        let last = samples.entry(process).or_insert(Sample { at, cpu, cores: None });
        let time = at - last.at;
        if time >= self.limits.sample {
            let cores = cpu.saturating_sub(last.cpu).as_secs_f64() / time.as_secs_f64();
            *last = Sample { at, cpu, cores: Some((cores * 100.0).round() / 100.0) };
        }
        last.cores
    }

    pub fn list(&self) -> Result<Vec<Phone>, CoreError> {
        let mut phones = Vec::new();
        for name in self.store.names()? {
            let Ok(record) = self.store.record(&name) else {
                // Deleted a moment ago, or damaged.
                if self.store.exists(&name) {
                    let model = "?".to_string();
                    phones.push(Phone {
                        name,
                        model,
                        android: 0,
                        ram_mb: 0,
                        cores: 0,
                        width: 0,
                        height: 0,
                        state: State::Damaged,
                        identity: None,
                        settings: Settings::default(),
                        online: None,
                    });
                }
                continue;
            };
            let run = self.store.run(&name)?;
            let state = match run {
                _ if !record.ready => State::Unready,
                None => State::Stopped,
                Some(run) if !self.engine.is_alive(run.process) => State::Exited,
                Some(run) if self.has_booted(run) => State::Running { port: run.port },
                Some(run) => State::Starting { port: run.port },
            };
            let settings = self.store.settings(&name).unwrap_or_default();
            let on = matches!(state, State::Running { .. } | State::Starting { .. });
            let online = run.filter(|_| on).map(|run| Online {
                way: run.way,
                outdated: run.network.is_some_and(|print| print != settings.network_print()),
                battery: settings.battery.unwrap_or_else(|| battery::natural(&name, now())),
            });
            phones.push(Phone {
                name,
                model: record.profile.device.model,
                android: record.android,
                ram_mb: record.ram_mb,
                cores: record.cores,
                width: record.profile.screen.width,
                height: record.profile.screen.height,
                state,
                identity: record.identity,
                settings,
                online,
            });
        }
        Ok(phones)
    }

    /// Asking Android takes a process each time, and up to ten seconds if it is
    /// busy starting. So the list only asks about phones started elsewhere.
    fn has_booted(&self, run: Run) -> bool {
        let known = self.known_boots().get(&run.process).copied();
        known.unwrap_or_else(|| {
            let answer = self.engine.is_booted(run.port);
            if answer {
                self.known_boots().insert(run.process, true);
            }
            answer
        })
    }

    fn known_boots(&self) -> MutexGuard<'_, HashMap<ProcessRef, bool>> {
        self.booted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Start a phone and wait until Android answers. Phones start one after
    /// another; `progress` hears about the waiting.
    pub fn start(
        &self,
        name: &str,
        start: Start,
        progress: &dyn Fn(&str),
    ) -> Result<Started, CoreError> {
        self.store.record(name)?; // no lock file for a phone that does not exist
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let record = self.store.record(name)?;
        if !record.ready {
            return Err(CoreError::Unready(name.to_string()));
        }
        self.end_abandoned(name)?;
        self.require_stopped(name)?;
        let _turn = self.line_up(&self.starting, "start", "starting", progress)?;
        self.check_start_disk(&record)?;
        let build = self.as_saved(name, record.clone())?.build;
        let old = !start.cold && !record.unfit && build != self.best();
        let lost = old && self.closed_run(name)?.is_some() && !self.write_down(name, &record)?;
        let record = if old { self.store.record(name)? } else { record };
        let mut started = self.wake(name, &record, Start { cold: start.cold || old, ..start })?;
        if old {
            started.warnings.push(GIVEN_UP.to_string());
        }
        if lost {
            started.warnings.push(LOST.to_string());
        }
        if record.renewing {
            started.warnings.push(format!(
                "the change of identifiers was not finished; run `litedroid renew {name}` again"
            ));
        }
        Ok(started)
    }

    fn wake(&self, name: &str, record: &Record, start: Start) -> Result<Started, CoreError> {
        let asked = start;
        let mut settings = self.store.settings(name)?;
        settings.direct = asked.direct.unwrap_or(settings.direct);
        settings.root = asked.root.or(settings.root);
        let record = &self.as_saved(name, record.clone())?;
        let start = Start { cold: asked.cold || record.unfit, ..asked };
        let run = self.launch(name, record, start)?;
        let cold = start.cold || !run.way.is_like(record.way);
        if asked.root.is_some() || asked.direct.is_some() {
            let Settings { direct, root, .. } = settings;
            settings = Settings { direct, root, ..self.store.settings(name)? };
            self.store.set_settings(name, &settings)?;
        }
        let exit = self.store.settings(name)?.proxy.and_then(|proxied| proxied.exit);
        let started = |recovered, mut warnings: Vec<String>| {
            if let Some(exit) = exit.as_ref().filter(|exit| exit.changing) {
                warnings.push(format!(
                    "the proxy changes its address between connections, {} is one of them",
                    exit.ip
                ));
            }
            Started { port: run.port, recovered, warnings, exit: exit.clone() }
        };
        if cold {
            let run = self.boot(name, record, start, run)?;
            let warnings = self.restore(name, record, run, true)?.warnings;
            let recovered = record.unfit && !asked.cold;
            return Ok(Started { port: run.port, ..started(recovered, warnings) });
        }
        let (begun, mut online, mut answered) = (Instant::now(), false, false);
        let (mut pulse, mut still) = (None, false);
        self.wait(self.limits.resume, || {
            answered = self.engine.is_booted(run.port);
            online = online || answered || self.engine.is_online(run.port);
            still = !answered && self.stands_still(run, &mut pulse);
            answered
                || still
                || !self.engine.is_alive(run.process)
                || (!online && begun.elapsed() >= self.limits.silent)
        });
        if answered {
            self.wait_boot(name, run, self.limits.boot)?;
            let Restored { warnings, frozen } = self.restore(name, record, run, false)?;
            if !frozen {
                return Ok(started(false, warnings));
            }
        }
        if self.closed_run(name)?.is_some() {
            return Err(CoreError::Exited(self.store.log(name)));
        }
        if online && !still {
            // The broken state gets saved now, but a cold start ignores
            // it and the next `stop` replaces it.
            match self.close(name) {
                Ok(_) | Err(CoreError::Killed(_)) => {}
                Err(error) => return Err(error),
            }
        } else {
            // Nothing has happened in it since it was saved.
            self.kill(name, run)?;
            self.store.clear_run(name)?;
        }
        self.store.keep_log(name);
        let run = self.launch(name, record, Start { cold: true, ..start })?;
        let run = self.boot(name, record, start, run)?;
        let warnings = self.restore(name, record, run, true)?.warnings;
        Ok(Started { port: run.port, ..started(true, warnings) })
    }

    /// The engine forgets most of its state between runs, so tell it again.
    fn restore(
        &self,
        name: &str,
        record: &Record,
        run: Run,
        booted_now: bool,
    ) -> Result<Restored, CoreError> {
        let port = run.port;
        let settings = self.store.settings(name)?.in_effect();
        let mut changes = Vec::new();
        // Android remembers it, but this may be the first start with or without
        // the proxy, or in another mode.
        if [record.way, run.way].contains(&Way::Proxy) {
            let saving = settings.proxy.as_ref().is_some_and(|proxied| proxied.saving);
            changes.push(Change::Sparing(saving));
        }
        // Early, as an old Android starts anew for it and forgets some of the rest.
        changes.extend(settings.language.clone().map(Change::Language));
        // Android itself drops a cutout of our own whenever it reboots.
        if record.profile.screen.cutout.is_some() {
            changes.push(Change::Look(look_of(record)));
        }
        if record.storage_gb.is_some() {
            changes.push(Change::Storage(self.share_disk(name)?));
        }
        changes.extend(settings.changes());
        if settings.battery.is_none() {
            changes.push(Change::Battery(battery::natural(name, now())));
        }
        changes.push(Change::Light(ROOM_LUX));
        changes.extend(self.gpu_of(record).map(Change::Gpu));
        if run.way == Way::Engine {
            changes.push(Change::Mend);
        }
        // Android says it has booted long before it is connected.
        if booted_now && settings.network.is_none() {
            changes.push(Change::Network(Network::Wifi));
        }
        let mut restored = Restored::default();
        if run.way == Way::Engine && settings.direct {
            restored.warnings.push(NO_ADAPTER_NOW.to_string());
        }
        for change in &changes {
            let Err(error) = self.engine.adjust(port, change) else { continue };
            restored.warnings.push(error.to_string());
            // Every further change would only wait for its time to run out. A
            // slow disk may keep a healthy phone silent for a while, too.
            restored.frozen = matches!(error, EngineError::TimedOut { .. })
                && !self.wait(self.limits.silent, || self.engine.is_booted(port));
            if restored.frozen {
                break;
            }
        }
        Ok(restored)
    }

    /// A phone keeps the profile it was made from. What profiles did not tell
    /// then comes from the one of the same model.
    fn up_to_date(&self, profile: &Profile) -> Profile {
        let newer = self.shelf.find(&profile.device.id);
        newer.map_or_else(|_| profile.clone(), |newer| profile.clone().completed_by(&newer))
    }

    /// Phones made before profiles had a graphics card take it from the
    /// profile of the same model.
    fn gpu_of(&self, record: &Record) -> Option<Gpu> {
        let own = record.profile.gpu.clone();
        let gpu = own.or_else(|| self.shelf.find(&record.profile.device.id).ok()?.gpu)?;
        Some(Gpu { vendor: gpu.vendor, renderer: gpu.renderer, version: gpu.version })
    }

    pub fn settings(&self, name: &str) -> Result<Settings, CoreError> {
        self.store.record(name)?;
        self.store.settings(name)
    }

    /// Change the state of a phone now, or at its next start if it is stopped.
    /// Returns whether it was running.
    pub fn change(&self, name: &str, change: Change) -> Result<bool, CoreError> {
        change.check()?;
        let record = self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        // Our own copy: the original may be edited or deleted later, and the
        // engine only notices a new picture by its new name.
        let change = match change {
            Change::Picture(Some(file)) => {
                Change::Picture(Some(self.store.keep_picture(name, &file)?))
            }
            other => other,
        };
        let mut settings = self.store.settings(name)?;
        let followed =
            matches!(change, Change::Language(_) | Change::Timezone(_) | Change::Place(_));
        if followed && settings.follows() {
            return Err(CoreError::Follows);
        }
        let running = self.live(name)?;
        if let Some(run) = running {
            self.engine.adjust(run.port, &change)?;
            // As in `restore`.
            if matches!(change, Change::Language(_)) && record.profile.screen.cutout.is_some() {
                self.engine.adjust(run.port, &Change::Look(look_of(&record)))?;
            }
        }
        settings.remember(&change);
        self.store.set_settings(name, &settings)?;
        self.store.drop_old_pictures(name, settings.picture.as_deref());
        Ok(running.is_some())
    }

    /// Choose who opens the connections of a phone, see `Settings::direct`.
    /// This works from its next start on, which boots Android afresh. Returns
    /// whether the phone is running.
    pub fn set_direct(&self, name: &str, on: bool) -> Result<bool, CoreError> {
        self.store.record(name)?;
        if on && self.engine.adapters().is_empty() {
            return Err(CoreError::NoAdapters);
        }
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let settings = Settings { direct: on, ..self.store.settings(name)? };
        self.store.set_settings(name, &settings)?;
        Ok(self.live(name)?.is_some())
    }

    /// Send everything a phone says through a proxy, or end that. With `follow`
    /// it also lives where the proxy ends, see `Proxied`. This works from its
    /// next start on. Returns whether the phone is running.
    pub fn set_proxy(&self, name: &str, proxy: Option<Proxied>) -> Result<bool, CoreError> {
        self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let mut settings = self.store.settings(name)?;
        let known = settings.proxy.take().or(settings.spare_proxy.take());
        settings.proxy = proxy.map(|new| {
            let known = known.filter(|known| known.address == new.address);
            Proxied { exit: known.and_then(|known| known.exit), ..new }
        });
        self.store.set_settings(name, &settings)?;
        Ok(self.live(name)?.is_some())
    }

    /// Let a phone go without its proxy, or with the one it had. The proxy is
    /// remembered meanwhile. This works from its next start on. Returns whether
    /// the phone is running.
    pub fn use_proxy(&self, name: &str, on: bool) -> Result<bool, CoreError> {
        self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let mut settings = self.store.settings(name)?;
        let known = settings.proxy.take().or(settings.spare_proxy.take());
        if on && known.is_none() {
            return Err(CoreError::NoProxy);
        }
        let place = if on { &mut settings.proxy } else { &mut settings.spare_proxy };
        *place = known;
        self.store.set_settings(name, &settings)?;
        Ok(self.live(name)?.is_some())
    }

    /// Choose whether Google's apps may download through the proxy in the
    /// background. This works from the next start on. Returns whether the phone
    /// is running.
    pub fn save_traffic(&self, name: &str, on: bool) -> Result<bool, CoreError> {
        self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let mut settings = self.store.settings(name)?;
        let known = settings.proxy.as_mut().or(settings.spare_proxy.as_mut());
        known.ok_or(CoreError::NoProxy)?.saving = on;
        self.store.set_settings(name, &settings)?;
        Ok(self.live(name)?.is_some())
    }

    /// Go through a proxy and see where it ends.
    pub fn look(&self, proxy: &Proxy) -> Result<Exit, CoreError> {
        Ok(self.engine.look(proxy)?)
    }

    /// The same for the proxy of a phone, before the phone itself goes there.
    /// Without a proxy that works it does not start at all.
    fn look_ahead(&self, name: &str) -> Result<Option<Through>, CoreError> {
        let mut settings = self.store.settings(name)?;
        let Some(proxied) = &mut settings.proxy else { return Ok(None) };
        let exit = self.engine.look(&proxied.address)?;
        if proxied.follow && exit.place.as_ref().and_then(abroad::there).is_none() {
            return Err(CoreError::NoPlace);
        }
        let (proxy, dns) = (proxied.address.clone(), exit.dns.clone());
        let through = Through { proxy, dns, saving: proxied.saving };
        proxied.exit = Some(exit);
        self.store.set_settings(name, &settings)?;
        Ok(Some(through))
    }

    /// Let the battery live by itself again. The caller has to run `play`.
    pub fn free_battery(&self, name: &str) -> Result<bool, CoreError> {
        self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let settings = Settings { battery: None, ..self.store.settings(name)? };
        self.store.set_settings(name, &settings)?;
        let running = self.live(name)?;
        if let Some(run) = running {
            self.engine.adjust(run.port, &Change::Battery(battery::natural(name, now())))?;
        }
        Ok(running.is_some())
    }

    /// The caller has to run `play` if the phone should move.
    pub fn set_motion(&self, name: &str, motion: Motion) -> Result<bool, CoreError> {
        self.hold(name, |settings| settings.motion = motion)
    }

    pub fn set_turn(&self, name: &str, turn: Turn) -> Result<bool, CoreError> {
        self.hold(name, |settings| settings.turn = turn)
    }

    fn hold(&self, name: &str, edit: impl FnOnce(&mut Settings)) -> Result<bool, CoreError> {
        self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let mut settings = self.store.settings(name)?;
        edit(&mut settings);
        // Remembered first: a player reads it and must not turn the phone back.
        self.store.set_settings(name, &settings)?;
        let running = self.live(name)?;
        if let Some(run) = running {
            self.engine.adjust(run.port, &Change::Posture(settings.posture(0.0)))?;
        }
        Ok(running.is_some())
    }

    /// Follow a route from its beginning. The caller has to run `play`.
    pub fn set_route(&self, name: &str, route: &Route) -> Result<bool, CoreError> {
        self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let settings = self.store.settings(name)?;
        if settings.follows() {
            return Err(CoreError::Follows);
        }
        self.store.set_route(name, route)?;
        let settings = Settings { on_route: true, place: None, ..settings };
        self.store.set_settings(name, &settings)?;
        Ok(self.live(name)?.is_some())
    }

    /// Keep a phone moving and its battery living until it stops: not even one
    /// that lies on a table is quite still.
    /// Returns at once if somebody else already does it.
    pub fn play(&self, name: &str) -> Result<(), CoreError> {
        self.store.record(name)?;
        let Some(_player) = self.store.lock_player(name, self.limits.lock)? else {
            return Ok(());
        };
        let begun = Instant::now();
        let mut route: Option<(Route, u64, Instant)> = None;
        let mut next_place = begun;
        let mut charge = None;
        let (mut next_look, mut worked) = (begun, None);
        while let Some(run) = self.live(name)? {
            // Whatever goes wrong once is tried again: nobody else would.
            let Ok(settings) = self.store.settings(name).map(Settings::in_effect) else {
                thread::sleep(self.limits.place);
                continue;
            };
            // The phone may be closing right now; the loop notices.
            let posture = settings.posture(begun.elapsed().as_secs_f64());
            self.tell(name, run.port, &Change::Posture(posture));
            let now = settings.battery.is_none().then(|| battery::natural(name, now()));
            if now != charge {
                if let Some(battery) = now {
                    self.tell(name, run.port, &Change::Battery(battery));
                }
                charge = now;
            }
            if Instant::now() >= next_look {
                next_look = Instant::now() + self.limits.crowd;
                self.make_room(&run, &mut worked);
            }
            if settings.on_route && Instant::now() >= next_place {
                next_place = Instant::now() + self.limits.place;
                let stamp = self.store.route_stamp(name);
                if route.as_ref().is_none_or(|(_, known, _)| *known != stamp) {
                    let new = self.store.route(name).ok().flatten();
                    route = new.map(|route| (route, stamp, Instant::now()));
                }
                let place = route.as_ref().and_then(|(r, _, t)| r.at(t.elapsed().as_secs_f64()));
                match (place, &route) {
                    (Some(place), _) => {
                        self.tell(name, run.port, &Change::Place(place));
                    }
                    (None, Some((done, ..))) => {
                        // Somebody may be using the phone; then the next round
                        // tries again.
                        let _ = done.end().map(|place| self.change(name, Change::Place(place)));
                    }
                    (None, None) => {}
                }
            }
            let swings = settings.motion != Motion::Still;
            thread::sleep(if swings { self.limits.tick } else { self.limits.place });
        }
        Ok(())
    }

    /// Give memory of a phone back that it does not use, if others need it.
    /// `worked` is the time its processor had spent when this was called last.
    fn make_room(&self, run: &Run, worked: &mut Option<(ProcessRef, Instant, Duration)>) {
        let Some(usage) = self.engine.usage(&[run.process]).into_iter().flatten().next() else {
            return;
        };
        let last = worked.replace((run.process, Instant::now(), usage.cpu));
        let Some((_, at, cpu)) = last.filter(|(process, ..)| *process == run.process) else {
            return;
        };
        let cores = (usage.cpu.saturating_sub(cpu)).as_secs_f64() / at.elapsed().as_secs_f64();
        let (free, total) = (self.engine.free_ram_mb(), self.engine.total_ram_mb());
        let needed = free < total / FULL || free < total / CROWDED && cores < WORKING;
        if needed && usage.ram_mb > HELD_MB && has_settled(run) {
            self.engine.give_back(run.process);
        }
    }

    /// Free memory for one more phone, after asking the others if there is less
    /// than `need`.
    fn ram_for_one_more(&self, need: u64) -> Result<u64, CoreError> {
        let free = || Ok(self.engine.free_ram_mb().saturating_sub(self.unclaimed_ram()?));
        let now = free()?;
        if now >= need {
            return Ok(now);
        }
        for name in self.store.names()? {
            // One that still resumes needs all of it.
            let calm = |run: &Run| has_settled(run) && self.has_booted(*run);
            if let Some(run) = self.live(&name)?.filter(calm) {
                self.engine.give_back(run.process);
            }
        }
        // Windows takes a moment to find a use for it.
        self.wait(self.limits.port, || free().is_ok_and(|free: u64| free >= need));
        free()
    }

    /// For a player: keep silent while somebody closes the phone. It does not
    /// matter if a movement is lost.
    fn tell(&self, name: &str, port: u16, change: &Change) {
        if let Ok(Some(_sending)) = self.store.share_sending(name) {
            let _ = self.engine.adjust(port, change);
        }
    }

    /// Returns false if the phone was not running.
    pub fn stop(&self, name: &str, progress: &dyn Fn(&str)) -> Result<bool, CoreError> {
        self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        let running = self.live(name)?.is_some();
        let turn = || self.line_up(&self.stopping, "stop", "saving the state", progress);
        let _turn = running.then(turn).transpose()?;
        self.close(name)
    }

    /// Close a phone and start it again, so that all its settings work. A phone
    /// whose proxy does not work goes on as it is; one that is off just starts.
    pub fn restart(
        &self,
        name: &str,
        start: Start,
        progress: &dyn Fn(&str),
    ) -> Result<Started, CoreError> {
        self.store.record(name)?;
        let mut forced = None;
        if self.live(name)?.is_some() {
            {
                let _phone = self.store.lock_phone(name, self.limits.lock)?;
                self.look_ahead(name)?;
            }
            match self.stop(name, progress) {
                Err(error @ CoreError::Killed(_)) => forced = Some(error.to_string()),
                other => drop(other?),
            }
        }
        progress("starting");
        let mut started = self.start(name, start, progress)?;
        started.warnings.extend(forced);
        Ok(started)
    }

    fn close(&self, name: &str) -> Result<bool, CoreError> {
        let Some(run) = self.live(name)? else {
            let record = self.store.record(name)?;
            let saved = self.as_saved(name, record.clone())?;
            if (saved.way, saved.build) != (record.way, record.build) {
                self.store.set_record(name, &saved)?;
            }
            self.store.clear_run(name)?;
            return Ok(false);
        };
        // While it closes the engine waits for every command it was given, and a
        // movement or a touch waits for the engine: neither would ever end.
        let _silence = self.store.lock_sending(name, self.limits.lock)?;
        // If the phone cannot be asked, the wait below ends in a forced stop.
        let written = self.engine.request_stop(run.port).unwrap_or(true);
        let closed = self.wait(self.limits.stop, || !self.engine.is_alive(run.process));
        if !closed {
            self.kill(name, run)?;
        }
        self.store.clear_run(name)?;
        let record = self.store.record(name)?;
        let Run { way, build, .. } = run;
        let known = (record.unfit, record.way, record.build) == (!written, way, build);
        if closed && !known {
            self.store.set_record(name, &Record { unfit: !written, way, build, ..record })?;
        }
        if closed { Ok(true) } else { Err(CoreError::Killed(name.to_string())) }
    }

    pub fn install(&self, name: &str, apk: &Path) -> Result<(), CoreError> {
        let port = self.running_port(name)?;
        if !apk.is_file() {
            let source = io::Error::from(io::ErrorKind::NotFound);
            return Err(CoreError::File { path: apk.to_path_buf(), source });
        }
        Ok(self.engine.install(port, apk)?)
    }

    pub fn shell(&self, name: &str, command: &str) -> Result<Output, CoreError> {
        Ok(self.engine.shell(self.running_port(name)?, command)?)
    }

    /// See `Engine::watch`. The pictures are turned the way the phone is held:
    /// the engine guesses that from the sensors and gives up on a tilted phone.
    pub fn watch(
        &self,
        name: &str,
        side: u32,
        each: &mut dyn FnMut(Option<Frame>) -> bool,
    ) -> Result<(), CoreError> {
        let port = self.running_port(name)?;
        let mut rotation = self.store.settings(name)?.turn.rotation();
        let mut looked = Instant::now();
        let mut last: Option<Frame> = None;
        Ok(self.engine.watch(port, side, &mut |frame| {
            let before = rotation;
            if looked.elapsed() >= self.limits.tick {
                looked = Instant::now();
                // The file may be in the middle of a change; then next time.
                if let Ok(settings) = self.store.settings(name) {
                    rotation = settings.turn.rotation();
                }
            }
            // A still screen sends nothing new when the phone is turned.
            let again = || if rotation == before { None } else { last.take() };
            match frame.or_else(again) {
                Some(frame) => {
                    let frame = frame.turned_to(rotation);
                    last = Some(frame.clone());
                    each(Some(frame))
                }
                None => each(None),
            }
        })?)
    }

    /// The screen as a PNG file, turned the way the phone is held. Its longer
    /// side is at most `side` pixels, or as it is for 0.
    pub fn screenshot(&self, name: &str, side: u32) -> Result<Vec<u8>, CoreError> {
        let frame = self.engine.screenshot(self.running_port(name)?, side)?;
        let rotation = self.store.settings(name)?.turn.rotation();
        let png = frame.turned_to(rotation).to_png();
        png.map_err(|error| EngineError::Refused(format!("no picture: {error}")).into())
    }

    pub fn input(&self, name: &str, input: &Input) -> Result<(), CoreError> {
        let port = self.running_port(name)?;
        let closing = || CoreError::NotRunning(name.to_string());
        let _sending = self.store.share_sending(name)?.ok_or_else(closing)?;
        if let Input::Text(text) = input
            && text.contains(|letter: char| letter.is_ascii_alphabetic())
            && !self.store.settings(name)?.in_effect().writes_latin()
        {
            // The keyboard on the screen would take K for the key of another letter.
            return Ok(self.engine.input(port, &Input::Paste(text.clone()))?);
        }
        Ok(self.engine.input(port, input)?)
    }

    pub fn log_path(&self, name: &str) -> Result<PathBuf, CoreError> {
        self.store.record(name)?;
        Ok(self.store.log(name))
    }

    pub fn folder(&self, name: &str) -> Result<PathBuf, CoreError> {
        store::check_name(name)?;
        if self.store.exists(name) {
            Ok(self.store.folder(name))
        } else {
            Err(CoreError::Unknown(name.to_string()))
        }
    }

    /// Erase everything done on the phone and set it up again.
    /// Returns what the phone refused.
    pub fn reset(&self, name: &str, progress: &dyn Fn(&str)) -> Result<Vec<String>, CoreError> {
        let record = self.store.record(name)?;
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        self.end_abandoned(name)?;
        self.require_stopped(name)?;
        Image::find(&self.sdk, record.android)?;
        // Nobody expects an erased phone to show the address of this computer.
        let old = self.store.settings(name)?;
        // An erased phone is another one for every app and service.
        let identity = Some(Identity::random(&record.profile)?);
        let profile = self.up_to_date(&record.profile);
        let record =
            Record { ready: false, renewing: false, identity, profile, storage_gb: None, ..record };
        // Nothing is erased for a first start that could not even begin.
        self.look_ahead(name)?;
        {
            let _all = self.store.lock_all(self.limits.boot)?;
            self.check_ram(&record)?;
            let own = self.engine.used_disk_mb(&self.store.folder(name));
            self.check_disk(name, whole_phone(&record), own)?;
            self.store.set_record(name, &record)?;
        }
        self.store.clear_run(name)?;
        self.store.erase(name)?;
        self.set_up(name, record, old, progress)
    }

    pub fn delete(&self, name: &str) -> Result<(), CoreError> {
        store::check_name(name)?;
        if !self.store.exists(name) {
            return Err(CoreError::Unknown(name.to_string()));
        }
        let _phone = self.store.lock_phone(name, self.limits.lock)?;
        self.end_abandoned(name)?;
        self.require_stopped(name)?;
        self.store.remove(name)
    }

    /// Whoever starts or prepares a phone holds its lock, and so do we now. So
    /// one that runs without being ready was left behind, and so was an engine
    /// that is not written down. Nothing in either is worth saving.
    fn end_abandoned(&self, name: &str) -> Result<(), CoreError> {
        match (self.store.record(name), self.live(name)?) {
            (Ok(record), Some(run)) if !record.ready => self.kill(name, run),
            (_, None) => {
                self.engine.end_abandoned(&self.store.ramdisk(name));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Write everything about a phone that Android itself does not write.
    fn define(&self, name: &str, record: &Record) -> Result<(), CoreError> {
        let image = Image::find(&self.sdk, record.android)?;
        let screen = &record.profile.screen;
        let hardware = Hardware {
            width: screen.width,
            height: screen.height,
            dpi: screen.dpi.unwrap_or(screen.density),
            ram_mb: record.ram_mb,
            cores: record.cores,
            sysdir: image.sysdir(),
            tag: image.tag().to_string(),
            refresh_hz: screen.refresh_hz.unwrap_or(60),
            ramdisk_folder: self.store.folder(name),
            modem: image.modem_files(),
            sim: sim_of(record),
            model: model_of(record),
        };
        self.engine.define(&self.store.avd_home(name), name, &hardware)?;
        let files = dress::files(&hardware.model);
        let files = files.iter().map(|dress::File { path, data, is_link }| Entry {
            path,
            data,
            is_link: *is_link,
        });
        let ramdisk = image.ramdisk_for(&record.profile, files.collect(), &dress::LAID)?;
        store::write(&self.store.ramdisk(name), &ramdisk)
    }

    fn take_turn(&self, progress: &dyn Fn(&str)) -> Spot<'_> {
        self.preparing.enter(PREPARED_AT_ONCE, || progress(WAITING))
    }

    /// The same for a start or a stop, which other programs like a script or
    /// this one in another window may do as well. `work` is what comes then.
    fn line_up<'a>(
        &'a self,
        line: &'a Line,
        name: &str,
        work: &str,
        progress: &dyn Fn(&str),
    ) -> Result<(File, Spot<'a>), CoreError> {
        let at_once = self.limits.at_once;
        let waited = Cell::new(false);
        let wait = || {
            if !waited.replace(true) {
                progress(WAITING);
            }
        };
        let place = line.enter(at_once, wait);
        let turn = self.store.take_turn(name, at_once, &wait)?;
        if waited.get() {
            progress(work);
        }
        // Dropped in this order: the next one here finds the file free.
        Ok((turn, place))
    }

    fn set_up(
        &self,
        name: &str,
        record: Record,
        Settings { proxy, spare_proxy, .. }: Settings,
        progress: &dyn Fn(&str),
    ) -> Result<Vec<String>, CoreError> {
        let _turn = self.take_turn(progress);
        let settings = Settings { proxy, spare_proxy, ..Settings::default() };
        self.twice(name, progress, |again| {
            if again {
                self.store.erase(name)?;
            }
            self.first_boot(name, record.clone(), settings.clone(), progress)
        })
    }

    /// The driver of the graphics card ends an engine now and then, mostly soon
    /// after the first boot of a phone. The same then works the second time.
    fn twice<T>(
        &self,
        name: &str,
        progress: &dyn Fn(&str),
        mut work: impl FnMut(bool) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        match work(false) {
            Err(CoreError::Exited(_)) => {
                progress("the engine has closed by itself, once more");
                self.store.clear_run(name)?;
                self.store.keep_log(name);
                work(true)
            }
            other => other,
        }
    }

    /// Tell Android something that a new phone cannot do without.
    fn insist(&self, name: &str, run: Run, change: &Change) -> Result<(), CoreError> {
        self.engine.adjust(run.port, change).map_err(|error| {
            if self.engine.is_alive(run.process) {
                error.into()
            } else {
                CoreError::Exited(self.store.log(name))
            }
        })
    }

    fn first_boot(
        &self,
        name: &str,
        mut record: Record,
        Settings { proxy, spare_proxy, .. }: Settings,
        progress: &dyn Fn(&str),
    ) -> Result<Vec<String>, CoreError> {
        self.define(name, &record)?;
        // Without it the phone is as good, only with less storage.
        let storage_gb = record.profile.storage_gb();
        let furnished = self.engine.furnish(&self.files(name), storage_gb);
        if furnished.is_ok() {
            record.storage_gb = Some(storage_gb);
            self.store.set_record(name, &record)?;
        }
        // Sites see a phone then and not Windows. Without adapters it could only warn.
        let direct = !self.engine.adapters().is_empty();
        let new = Settings::from_profile(&record.profile);
        let settings = Settings { direct, proxy, spare_proxy, ..new };
        self.store.set_settings(name, &settings)?;
        let saving = settings.proxy.as_ref().is_some_and(|proxied| proxied.saving);

        progress("first start of Android, this takes one to three minutes");
        let run = self.launch(name, &record, AFRESH)?;
        self.wait_boot(name, run, self.limits.first_boot)?;
        // First, as the downloads begin at once. A phone that refuses is only heavier.
        let first = saving.then_some(Change::Sparing(true));
        let nfc = has_nfc(&record).then_some(Change::Nfc);
        let first = first.into_iter().chain([Change::Quiet]).chain(nfc);
        let refused: Vec<_> =
            first.filter_map(|change| self.engine.adjust(run.port, &change).err()).collect();
        self.insist(name, run, &Change::Look(look_of(&record)))?;
        if let Some(sim) = &record.profile.sim {
            self.insist(name, run, &Change::AccessPoint(sim.numeric.clone()))?;
        }
        let mut warnings = self.restore(name, &record, run, true)?.warnings;
        warnings.extend(refused.iter().map(EngineError::to_string));
        warnings.extend(furnished.err().map(|error| format!("the storage stays small: {error}")));
        self.save(name, run, progress)?;
        let record = self.store.record(name)?; // knows the port by now
        self.store.set_record(name, &Record { ready: true, ..record })?;
        Ok(warnings)
    }

    fn launch(&self, name: &str, record: &Record, start: Start) -> Result<Run, CoreError> {
        // Before anybody has to wait for us, as this may take a while.
        let through = self.look_ahead(name)?;
        // Two starts at once must not choose the same port or the same memory.
        let _all = self.store.lock_all(self.limits.boot)?;
        self.require_stopped(name)?;
        self.check_ram(record)?;
        let mut settings = self.store.settings(name)?;
        settings.direct = start.direct.unwrap_or(settings.direct);
        let asked = settings.network_print();
        let settings = settings.in_effect();
        let way = match &through {
            Some(_) => Way::Proxy,
            None if settings.direct => {
                match self.choose_adapter(name, record) {
                    Ok(number) => Way::Adapter(number),
                    // Nobody asked for it right now, so `restore` only warns.
                    Err(CoreError::NoAdapters | CoreError::NoFreeAdapter(_))
                        if start.direct.is_none() =>
                    {
                        Way::Engine
                    }
                    Err(error) => return Err(error),
                }
            }
            None => Way::Engine,
        };
        // A state saved with one kind of network cannot go on with another.
        let cold = start.cold || !way.is_like(record.way);
        let build = if cold { self.best() } else { record.build };
        let port = self.choose_port(name, record)?;
        let network = self.store.network(port);
        std::fs::create_dir_all(&network)
            .map_err(|source| CoreError::File { path: network.clone(), source })?;
        // What is known about the last run is forgotten now.
        let last = self.store.record(name)?;
        if record.port != Some(port) || (last.way, last.build) != (record.way, record.build) {
            self.store.set_record(name, &Record { port: Some(port), ..record.clone() })?;
        }
        let last = self.store.run(name)?;
        let launch = Launch {
            name: name.to_string(),
            avd_home: self.store.avd_home(name),
            port,
            ram_mb: record.ram_mb,
            ramdisk: self.store.ramdisk(name),
            headless: start.headless,
            cold,
            timezone: settings.timezone,
            serial: record.identity.as_ref().map(|identity| identity.serial.clone()),
            bootloader: record.profile.device.bootloader.clone(),
            density: record.profile.screen.density,
            nfc: has_nfc(record),
            network,
            way,
            through,
            build,
            log: self.store.log(name),
        };
        let process = self.engine.launch(&launch)?;
        self.known_boots().insert(process, false);
        let run = Run { process, port, started: now(), way, build, network: Some(asked) };
        // Without this record the phone could never be stopped by us.
        self.store.set_run(name, &run).inspect_err(|_| {
            let _ = self.engine.kill(process);
        })?;
        if let Err(error) = self.engine.connect(&launch, process) {
            // It would wait for its network for ever.
            self.kill(name, run)?;
            match last {
                Some(last) => self.store.set_run(name, &last)?,
                None => self.store.clear_run(name)?,
            }
            return Err(error.into());
        }
        Ok(run)
    }

    /// Whether the machine of a phone has done nothing for a while. One that is
    /// only slow works all the time, or its memory comes from a slow disk and
    /// grows. `pulse` remembers when it did one of both last.
    fn stands_still(&self, run: Run, pulse: &mut Option<(Instant, Usage)>) -> bool {
        let usage = self.engine.usage(&[run.process]).into_iter().next().flatten();
        let Some(now) = usage else { return false };
        match pulse {
            Some((at, last)) if !self.has_worked(at.elapsed(), last, &now) => {
                at.elapsed() >= self.limits.still
            }
            _ => {
                *pulse = Some((Instant::now(), now));
                false
            }
        }
    }

    /// Whether a machine has done more in this time than an idle one does.
    fn has_worked(&self, time: Duration, last: &Usage, now: &Usage) -> bool {
        // A question to a phone that hangs takes up to twenty seconds.
        let time = time.max(self.limits.still);
        // Windows takes memory away when it gets rare, and the phone reads it again.
        let moved_mb = now.ram_mb.abs_diff(last.ram_mb) as f64;
        now.cpu.saturating_sub(last.cpu) >= time.mul_f64(PULSE)
            || moved_mb >= time.as_secs_f64() * PULSE_MB
    }

    /// Wait for a fresh boot. A healthy phone answers within 11 s; one that says
    /// nothing at all is stuck, or its engine has fallen. Both happen rarely, and
    /// then there is one more try.
    fn boot(
        &self,
        name: &str,
        record: &Record,
        start: Start,
        mut run: Run,
    ) -> Result<Run, CoreError> {
        let mut online = false;
        self.wait(self.limits.silent, || {
            online = self.engine.is_online(run.port);
            online || !self.engine.is_alive(run.process)
        });
        if !online {
            // Somebody has closed its window, and gets no other one.
            if self.closed_run(name)?.is_some() {
                return Err(CoreError::Exited(self.store.log(name)));
            }
            self.kill(name, run)?;
            self.store.clear_run(name)?;
            self.store.keep_log(name);
            run = self.launch(name, record, Start { cold: true, ..start })?;
        }
        self.wait_boot(name, run, self.limits.boot)?;
        Ok(run)
    }

    fn wait_boot(&self, name: &str, run: Run, limit: Duration) -> Result<(), CoreError> {
        let alive = |process: ProcessRef| self.engine.is_alive(process);
        let mut booted = false;
        let finished = self.wait(limit, || {
            booted = self.engine.is_booted(run.port);
            booted || !alive(run.process)
        });
        if booted {
            self.known_boots().insert(run.process, true);
            return Ok(());
        }
        let log = self.store.log(name);
        self.kill(name, run)?;
        self.store.clear_run(name)?;
        if finished {
            Err(CoreError::Exited(log))
        } else {
            Err(CoreError::BootTimeout { seconds: limit.as_secs(), log })
        }
    }

    /// End the process and make sure it is gone before anyone forgets it.
    fn kill(&self, name: &str, run: Run) -> Result<(), CoreError> {
        self.engine.kill(run.process)?;
        if self.wait(self.limits.stop, || !self.engine.is_alive(run.process)) {
            Ok(())
        } else {
            Err(CoreError::StillAlive(name.to_string()))
        }
    }

    fn wait(&self, limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if done() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(self.limits.poll);
        }
    }

    fn free_disk_mb(&self) -> Result<u64, CoreError> {
        let path = self.store.root();
        let free = self.engine.free_disk_mb(path);
        free.map_err(|source| CoreError::File { path: path.to_path_buf(), source })
    }

    /// Whether a phone can take so much space, once it gives back its `own`.
    fn check_disk(&self, name: &str, more_mb: u64, own: u64) -> Result<(), CoreError> {
        let free = (self.free_disk_mb()? + own).saturating_sub(self.unclaimed_disk(name)?);
        let need = more_mb + DISK_RESERVE_MB;
        if free < need { Err(CoreError::LowDisk { need, free }) } else { Ok(()) }
    }

    fn check_start_disk(&self, record: &Record) -> Result<(), CoreError> {
        let (need, free) = (START_DISK_MB + u64::from(record.ram_mb), self.free_disk_mb()?);
        if free < need { Err(CoreError::LowDisk { need, free }) } else { Ok(()) }
    }

    fn check_ram(&self, record: &Record) -> Result<(), CoreError> {
        let need = host_ram(record) + self.engine.total_ram_mb() / RAM_RESERVE;
        let free = self.ram_for_one_more(need)?;
        if free < need { Err(CoreError::LowRam { need, free }) } else { Ok(()) }
    }

    /// How much the apps of this phone may fill: phones that are on share what
    /// the computer has, or together they would fill its disk. The others hear
    /// about their new share, too.
    fn share_disk(&self, name: &str) -> Result<u64, CoreError> {
        let others = self.store.names()?.into_iter().filter(|other| other != name);
        let sharing = others.filter_map(|other| {
            let record = self.store.record(&other).ok()?;
            let run = self.live(&other).ok()??;
            let shares = record.ready && record.storage_gb.is_some() && self.has_booted(run);
            shares.then_some((other, run))
        });
        let sharing: Vec<_> = sharing.collect();
        let free = self.free_disk_mb()?.saturating_sub(self.unclaimed_disk(name)?);
        let room = free.saturating_sub(DISK_RESERVE_MB) / (sharing.len() as u64 + 1);
        for (other, run) in sharing.into_iter().filter(|_| room < FOR_APPS_MB) {
            self.tell(&other, run.port, &Change::Storage(room));
        }
        Ok(room)
    }

    /// Memory promised to phones that started moments ago and not taken yet.
    fn unclaimed_ram(&self) -> Result<u64, CoreError> {
        let mut total = 0;
        for name in self.store.names()? {
            if let (Some(run), Ok(record)) =
                (self.live(&name)?.filter(|run| !has_settled(run)), self.store.record(&name))
            {
                let usage = self.engine.usage(&[run.process]).into_iter().flatten().next();
                let taken = usage.map_or(0, |usage| usage.ram_mb);
                total += host_ram(&record).saturating_sub(taken);
            }
        }
        Ok(total)
    }

    /// Disk space promised to other phones that are being prepared.
    fn unclaimed_disk(&self, name: &str) -> Result<u64, CoreError> {
        let others = self.store.names()?.into_iter().filter(|other| other != name);
        let records = others.filter_map(|n| self.store.record(&n).ok());
        Ok(records.filter(|record| !record.ready).map(|record| whole_phone(&record)).sum())
    }

    fn live(&self, name: &str) -> Result<Option<Run>, CoreError> {
        Ok(self.store.run(name)?.filter(|run| self.engine.is_alive(run.process)))
    }

    fn require_stopped(&self, name: &str) -> Result<(), CoreError> {
        match self.live(name)? {
            Some(run) => Err(CoreError::AlreadyRunning { name: name.to_string(), port: run.port }),
            None => Ok(()),
        }
    }

    fn running_port(&self, name: &str) -> Result<u16, CoreError> {
        self.store.record(name)?;
        self.live(name)?.map(|run| run.port).ok_or_else(|| CoreError::NotRunning(name.to_string()))
    }

    /// The phone's own port, else one no other phone calls its own, else any.
    fn choose_port(&self, name: &str, record: &Record) -> Result<u16, CoreError> {
        let (mut taken, mut owned) = (Vec::new(), Vec::new());
        for other in self.store.names()?.iter().filter(|other| *other != name) {
            taken.extend(self.live(other)?.map(|run| run.port));
            owned.extend(self.store.record(other).ok().and_then(|record| record.port));
        }
        let all = || PORTS.step_by(2);
        let unowned = all().filter(|port| !owned.contains(port));
        let free = |port: &u16| !taken.contains(port) && self.engine.port_is_free(*port);
        if let Some(own) = record.port.filter(|port| !taken.contains(port))
            && self.wait(self.limits.port, || free(&own))
        {
            return Ok(own);
        }
        unowned.chain(all()).find(free).ok_or(CoreError::NoPort)
    }

    /// The network adapter the phone had, else one no other phone had, else any.
    fn choose_adapter(&self, name: &str, record: &Record) -> Result<u8, CoreError> {
        let all = self.engine.adapters();
        if all.is_empty() {
            return Err(CoreError::NoAdapters);
        }
        let (mut taken, mut owned) = (Vec::new(), Vec::new());
        for other in self.store.names()?.iter().filter(|other| *other != name) {
            taken.extend(self.live(other)?.and_then(|run| run.way.adapter()));
            owned.extend(self.store.record(other).ok().and_then(|record| record.way.adapter()));
        }
        let own = record.way.adapter();
        let unowned = all.iter().filter(|number| !owned.contains(number)).copied();
        let order = own.into_iter().chain(unowned).chain(all.iter().copied());
        let order: Vec<u8> =
            order.filter(|number| all.contains(number) && !taken.contains(number)).collect();
        let mut found = None;
        // After a stop it takes a moment until an adapter is free.
        self.wait(self.limits.port, || {
            found = order.iter().copied().find(|number| self.engine.is_adapter_free(*number));
            found.is_some() || order.is_empty()
        });
        found.ok_or(CoreError::NoFreeAdapter(all.len()))
    }
}

/// Android 17 has a driver for the chip of the engine, and without the chip it
/// starts that again and again. Android 14 has none and does not promise NFC.
fn has_nfc(record: &Record) -> bool {
    record.android >= 17
}

fn look_of(record: &Record) -> Look {
    let screen = &record.profile.screen;
    Look { emulation: screen.emulation.clone(), cutout: screen.cutout.clone() }
}

fn model_of(record: &Record) -> dress::Model {
    let profile = &record.profile;
    let sensors = profile.sensors().into_iter();
    dress::Model {
        google: profile.device.brand.eq_ignore_ascii_case("google"),
        battery_mah: profile.battery_mah(),
        corner_radius: profile.screen.corner_radius.unwrap_or(0),
        large_heap_mb: profile.large_heap_mb(),
        cpu_mhz: profile.hardware.as_ref().and_then(|hardware| hardware.cpu_mhz),
        radio: profile.device.radio.clone(),
        sensors: sensors
            .map(|sensor| dress::Sensor {
                kind: sensor.kind,
                name: sensor.name,
                vendor: sensor.vendor,
                range: sensor.range,
                resolution: sensor.resolution,
                min_delay_us: sensor.min_delay_us,
            })
            .collect(),
    }
}

fn sim_of(record: &Record) -> Sim {
    let (sim, identity) = (record.profile.sim.as_ref(), record.identity.as_ref());
    Sim {
        operator: sim
            .map(|sim| Operator { name: sim.operator.clone(), numeric: sim.numeric.clone() }),
        number: identity
            .map(|identity| identity.number.clone())
            .or_else(|| sim.and_then(|sim| sim.number.clone())),
        iccid: identity.map(|identity| identity.iccid.clone()),
        subscriber: identity.map(|identity| identity.subscriber.clone()),
    }
}

/// Disk space for a new phone, its saved memory included.
fn whole_phone(record: &Record) -> u64 {
    u64::from(record.ram_mb) + PHONE_DISK_MB
}

/// Whether a phone has had the time to take the memory it needs.
fn has_settled(run: &Run) -> bool {
    now().saturating_sub(run.started) >= CLAIM_SECONDS
}

fn host_ram(record: &Record) -> u64 {
    u64::from(record.ram_mb) + ENGINE_RAM_MB
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}
