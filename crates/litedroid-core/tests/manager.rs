use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use litedroid_core::{
    Battery, Change, CoreError, Exit, Frame, Identity, Input, Limits, Manager, Motion, Network,
    NewPhone, Online, Place, Proxied, Proxy, ProxyError, Route, Settings, Site, Start, State, Turn,
};
use litedroid_engine::{
    Attached, Device, Engine, EngineError, Files, Hardware, Launch, Output, ProcessRef, Sim, Usage,
    Way,
};
use litedroid_profiles::{Profile, builtin, collect};

/// An engine that only remembers what it was asked to do.
struct Fake {
    launches: RefCell<Vec<Launch>>,
    /// Of every phone it was told about, in that order.
    cores: RefCell<Vec<u32>>,
    /// The card every phone was given last.
    cards: RefCell<HashMap<String, Sim>>,
    refuses_renewal: Cell<bool>,
    devices: RefCell<Vec<Device>>,
    answers: RefCell<String>,
    alive: RefCell<HashSet<u32>>,
    boots: Cell<bool>,
    dies_on_launch: Cell<bool>,
    /// So many of the next launches end by themselves at once.
    falls: Cell<u32>,
    ignores_stop: Cell<bool>,
    survives_kill: Cell<bool>,
    resume_hangs: Cell<bool>,
    /// So many of the next launches never say a word, and these are they.
    mute_launches: Cell<u32>,
    mute: RefCell<HashSet<u32>>,
    /// Android cannot finish what it writes.
    disk_hangs: Cell<bool>,
    /// Android answers after it was resumed, but not for long.
    freezes_soon: Cell<bool>,
    /// Such a phone still answers, only not that it has booted.
    hangs_online: Cell<bool>,
    kills: Cell<u32>,
    dies_while_settling: Cell<bool>,
    ram_mb: Cell<u64>,
    disk_mb: Cell<u64>,
    busy_port: Cell<u16>,
    /// So many of the next launches end when Android has booted and gets asked
    /// for something.
    falls_later: Cell<u32>,
    /// So many of the next engines fall while they save.
    saves_nothing: Cell<u32>,
    /// Whether the next engine that falls was closed by somebody, who let it save.
    falls_closed: Cell<bool>,
    /// The way to the network does not work, and what was written down by then.
    no_way: Cell<bool>,
    connected: RefCell<Vec<bool>>,
    /// The port of an engine nobody knows to run.
    abandoned: Cell<Option<u16>>,
    /// Network adapters in Windows, and those that other programs have open.
    adapters: RefCell<Vec<u8>>,
    /// Where every proxy ends; without it none works.
    exit: RefCell<Option<Exit>>,
    busy_adapters: RefCell<Vec<u8>>,
    /// When the last state was saved, in seconds since 1970.
    saved_at: Cell<u64>,
    /// Engines that are there, the best one first; `None` is the one of the SDK.
    builds: RefCell<Vec<Option<u32>>>,
    /// How many times that port is found busy before it gets free.
    busy_checks: Cell<u32>,
    refuses_quiet: Cell<bool>,
    refuses_storage: Cell<bool>,
    /// How many of the next commands for the end of a route are refused.
    refuses_places: Cell<u32>,
    /// The free space apps were last given, by port.
    rooms: RefCell<HashMap<u16, u64>>,
    changes: RefCell<Vec<Change>>,
    inputs: RefCell<Vec<Input>>,
    boot_questions: Cell<u32>,
    refuses: Cell<bool>,
    /// Refuse only what comes from the settings, not the look or the SIM.
    refuses_settings: Cell<bool>,
    /// Put the phone down after so many changes, as another program would.
    stills_after: Cell<usize>,
    data: PathBuf,
    /// Stop the phone after so many changes, to end a player.
    dies_after: Cell<usize>,
    /// The phone stops when a player has nothing more to do than to hold it.
    dies_at_rest: Cell<bool>,
    /// Whether each movement, and the last stop, had the phone to itself.
    apart: RefCell<Vec<bool>>,
    closed_apart: Cell<bool>,
    begun: Instant,
    /// Processor cores every phone keeps busy, and the memory it has taken.
    works_on: Cell<u32>,
    taken_mb: Cell<u64>,
    /// How long a phone that resumes takes to say whether it is ready.
    answers_in: Cell<Duration>,
    /// What a phone reads from a slow disk in every millisecond, or loses.
    reads_on: Cell<u64>,
    loses: Cell<u64>,
    /// Phones that were asked for memory they do not use, and what each gives.
    asked: RefCell<Vec<u32>>,
    gives_mb: Cell<u64>,
}

impl Fake {
    fn port_of(&self, port: u16) -> Option<u32> {
        let launches = self.launches.borrow();
        let index = launches.iter().rposition(|l| l.port == port)?;
        Some(index as u32 + 1).filter(|pid| self.alive.borrow().contains(pid))
    }
}

impl Fake {
    fn nobody_else_sends(&self) -> bool {
        let file = fs::File::open(self.data.join("phones/t1.send.lock"));
        file.is_ok_and(|file| file.try_lock().is_err())
    }
}

impl Engine for Fake {
    fn define(&self, avd_home: &Path, name: &str, wanted: &Hardware) -> Result<(), EngineError> {
        self.cards.borrow_mut().insert(name.to_string(), wanted.sim.clone());
        self.cores.borrow_mut().push(wanted.cores);
        fs::create_dir_all(avd_home.join(format!("{name}.avd"))).unwrap();
        Ok(())
    }
    fn furnish(&self, files: &Files, storage_gb: u32) -> Result<(), EngineError> {
        assert!(files.ramdisk.is_file() && storage_gb == 256);
        if self.refuses_storage.get() {
            return Err(EngineError::Refused("no storage".into()));
        }
        Ok(())
    }
    fn copy(&self, from: &Files, to: &Files) -> Result<(), EngineError> {
        if self.refuses.get() {
            return Err(EngineError::Refused("no".into()));
        }
        assert!([from, to].iter().all(|f| f.avd_home.join(format!("{}.avd", f.name)).is_dir()));
        assert!(from.ramdisk.is_file() && to.ramdisk.is_file());
        Ok(())
    }
    fn usage(&self, processes: &[ProcessRef]) -> Vec<Option<Usage>> {
        let read_mb = self.reads_on.get() * self.begun.elapsed().as_millis() as u64;
        let usage = Usage {
            // The engine itself is never quite still.
            cpu: self.works_on.get() * self.begun.elapsed() + self.begun.elapsed() / 20,
            ram_mb: (self.taken_mb.get() + read_mb)
                .saturating_sub(self.loses.get() * self.begun.elapsed().as_millis() as u64),
        };
        processes.iter().map(|process| self.is_alive(*process).then_some(usage)).collect()
    }
    fn launch(&self, launch: &Launch) -> Result<ProcessRef, EngineError> {
        self.launches.borrow_mut().push(launch.clone());
        let pid = self.launches.borrow().len() as u32;
        if let Some(left) = self.falls.get().checked_sub(1) {
            self.falls.set(left);
            if self.falls_closed.take() {
                self.saved_at.set(u64::MAX);
            }
        } else if !self.dies_on_launch.get() {
            self.alive.borrow_mut().insert(pid);
        }
        if let Some(left) = self.mute_launches.get().checked_sub(1) {
            self.mute_launches.set(left);
            self.mute.borrow_mut().insert(pid);
        }
        Ok(ProcessRef { pid, created: 7 })
    }
    fn connect(&self, launch: &Launch, process: ProcessRef) -> Result<(), EngineError> {
        let run = self.data.join("phones").join(&launch.name).join("run.json");
        let known = fs::read_to_string(run).is_ok_and(|run| run.contains(&process.pid.to_string()));
        self.connected.borrow_mut().push(known);
        if self.no_way.get() {
            return Err(EngineError::Refused("no way".into()));
        }
        Ok(())
    }
    fn is_alive(&self, process: ProcessRef) -> bool {
        process.created == 7 && self.alive.borrow().contains(&process.pid)
    }
    fn is_booted(&self, port: u16) -> bool {
        self.boot_questions.set(self.boot_questions.get() + 1);
        let Some(pid) = self.port_of(port) else { return false };
        let cold = self.launches.borrow()[pid as usize - 1].cold;
        if !cold {
            thread::sleep(self.answers_in.get());
        }
        self.boots.get() && (cold || !self.resume_hangs.get()) && !self.mute.borrow().contains(&pid)
    }
    fn is_online(&self, port: u16) -> bool {
        let Some(pid) = self.port_of(port) else { return false };
        let cold = self.launches.borrow()[pid as usize - 1].cold;
        let resumes = cold || !self.resume_hangs.get() || self.hangs_online.get();
        resumes && !self.mute.borrow().contains(&pid)
    }
    fn guest_load(&self, port: u16) -> Option<f64> {
        if self.dies_while_settling.get() {
            let pid = self.port_of(port)?;
            self.alive.borrow_mut().remove(&pid);
            return None;
        }
        Some(0.0)
    }
    fn install(&self, _: u16, _: &Path) -> Result<(), EngineError> {
        Ok(())
    }
    fn shell(&self, port: u16, command: &str) -> Result<Output, EngineError> {
        Ok(Output { code: 0, text: format!("{port}:{command}") })
    }
    fn adjust(&self, port: u16, change: &Change) -> Result<(), EngineError> {
        if self.refuses.get() {
            return Err(EngineError::Refused("no".into()));
        }
        if self.refuses_quiet.get() && *change == Change::Quiet {
            return Err(EngineError::Refused("no quiet".into()));
        }
        if self.refuses_renewal.get() && matches!(change, Change::Renew(_)) {
            return Err(EngineError::Refused("no renewal".into()));
        }
        if matches!(change, Change::Place(place) if place.latitude == 50.0001)
            && let Some(left) = self.refuses_places.get().checked_sub(1)
        {
            self.refuses_places.set(left);
            return Err(EngineError::Refused("no place".into()));
        }
        if let (Some(left), Some(pid)) = (self.falls_later.get().checked_sub(1), self.port_of(port))
        {
            self.falls_later.set(left);
            self.alive.borrow_mut().remove(&pid);
            return Err(EngineError::Refused("device offline".into()));
        }
        if self.freezes_soon.take() {
            self.resume_hangs.set(true);
            self.hangs_online.set(true);
        }
        if !self.is_booted(port) {
            return Err(EngineError::TimedOut { program: "adb".into(), seconds: 1 });
        }
        let prepares = matches!(
            change,
            Change::Quiet
                | Change::Nfc
                | Change::Sparing(_)
                | Change::Look(_)
                | Change::AccessPoint(_)
        );
        if self.refuses_settings.get() && !prepares {
            return Err(EngineError::Refused("no settings".into()));
        }
        if matches!(change, Change::Posture(_)) {
            self.apart.borrow_mut().push(self.nobody_else_sends());
        }
        self.changes.borrow_mut().push(change.clone());
        if let Change::Storage(room) = change {
            self.rooms.borrow_mut().insert(port, *room);
        }
        if self.changes.borrow().len() == self.stills_after.get() {
            let file = self.data.join("phones/t1/settings.json");
            let text = fs::read_to_string(&file).unwrap();
            fs::write(&file, text.replace("\"hand\"", "\"still\"")).unwrap();
        }
        let rests = |changes: &[Change]| {
            let last = changes.rchunks(20).next().unwrap_or_default();
            last.len() == 20 && last.iter().all(|change| matches!(change, Change::Posture(_)))
        };
        if self.changes.borrow().len() >= self.dies_after.get()
            || self.dies_at_rest.get() && rests(&self.changes.borrow())
        {
            self.request_stop(port)?;
        }
        Ok(())
    }
    fn watch(
        &self,
        port: u16,
        side: u32,
        each: &mut dyn FnMut(Option<Frame>) -> bool,
    ) -> Result<(), EngineError> {
        let pixels = vec![port as u8; side as usize * 3];
        let mut next = Some(Frame { width: side, height: 1, rotation: 0, pixels });
        while each(next.take()) {}
        Ok(())
    }
    fn screenshot(&self, _: u16, _: u32) -> Result<Frame, EngineError> {
        Ok(Frame { width: 1, height: 2, rotation: 0, pixels: vec![5; 6] })
    }
    fn input(&self, _: u16, input: &Input) -> Result<(), EngineError> {
        self.inputs.borrow_mut().push(input.clone());
        Ok(())
    }
    fn request_stop(&self, port: u16) -> Result<bool, EngineError> {
        self.closed_apart.set(self.nobody_else_sends());
        if let Some(pid) = self.port_of(port).filter(|_| !self.ignores_stop.get()) {
            self.alive.borrow_mut().remove(&pid);
            if let Some(left) = self.saves_nothing.get().checked_sub(1) {
                self.saves_nothing.set(left);
            } else {
                self.saved_at.set(self.saved_at.get().max(now()));
            }
        }
        Ok(!self.disk_hangs.get())
    }
    fn kill(&self, process: ProcessRef) -> Result<(), EngineError> {
        self.kills.set(self.kills.get() + 1);
        if !self.survives_kill.get() {
            self.alive.borrow_mut().remove(&process.pid);
        }
        Ok(())
    }
    fn end_abandoned(&self, ramdisk: &Path) {
        assert!(ramdisk.ends_with("ramdisk.img"), "{ramdisk:?}");
        self.abandoned.set(None);
    }
    fn port_is_free(&self, port: u16) -> bool {
        if port == self.busy_port.get() {
            let left = self.busy_checks.get();
            self.busy_checks.set(left.saturating_sub(1));
            return left == 0;
        }
        self.port_of(port).is_none() && self.abandoned.get() != Some(port)
    }
    fn builds(&self) -> Vec<Option<u32>> {
        self.builds.borrow().clone()
    }
    fn saved_at(&self, _: &Files) -> Option<u64> {
        Some(self.saved_at.get())
    }
    fn adapters(&self) -> Vec<u8> {
        self.adapters.borrow().clone()
    }
    fn is_adapter_free(&self, number: u8) -> bool {
        !self.busy_adapters.borrow().contains(&number)
    }
    fn look(&self, _: &Proxy) -> Result<Exit, ProxyError> {
        self.exit.borrow().clone().ok_or_else(|| ProxyError::Unreachable("refused".into()))
    }
    fn devices(&self) -> Result<Vec<Device>, EngineError> {
        Ok(self.devices.borrow().clone())
    }
    fn ask(&self, device: &str, script: &str) -> Result<String, EngineError> {
        assert_eq!((device, script), ("REAL1", collect::QUESTIONS));
        Ok(self.answers.borrow().clone())
    }
    fn give_back(&self, process: ProcessRef) {
        self.asked.borrow_mut().push(process.pid);
        self.ram_mb.set(self.ram_mb.get() + self.gives_mb.get());
    }
    fn free_ram_mb(&self) -> u64 {
        self.ram_mb.get()
    }
    fn total_ram_mb(&self) -> u64 {
        32_000
    }
    fn used_disk_mb(&self, _: &Path) -> u64 {
        2_300
    }
    fn free_disk_mb(&self, _: &Path) -> io::Result<u64> {
        Ok(self.disk_mb.get())
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

struct Lab {
    root: PathBuf,
    manager: Manager<Fake>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn lab() -> Lab {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("litedroid-core-{}-{id}", std::process::id()));
    let image = root.join("sdk/system-images/android-37.2/google_apis/x86_64");
    fs::create_dir_all(&image).unwrap();
    fs::write(image.join("system.img"), "").unwrap();
    fs::write(image.join("ramdisk.img"), "STOCK").unwrap();
    fs::write(image.join("build.prop"), "ro.system.build.fingerprint=a/b/c:17/X/1:user/k\n")
        .unwrap();
    let engine = Fake {
        launches: RefCell::default(),
        cores: RefCell::default(),
        cards: RefCell::default(),
        refuses_renewal: Cell::new(false),
        devices: RefCell::default(),
        answers: RefCell::default(),
        alive: RefCell::default(),
        boots: Cell::new(true),
        dies_on_launch: Cell::new(false),
        falls: Cell::new(0),
        falls_later: Cell::new(0),
        saves_nothing: Cell::new(0),
        falls_closed: Cell::new(false),
        no_way: Cell::new(false),
        connected: RefCell::default(),
        ignores_stop: Cell::new(false),
        survives_kill: Cell::new(false),
        resume_hangs: Cell::new(false),
        mute_launches: Cell::new(0),
        mute: RefCell::default(),
        freezes_soon: Cell::new(false),
        disk_hangs: Cell::new(false),
        hangs_online: Cell::new(false),
        kills: Cell::new(0),
        dies_while_settling: Cell::new(false),
        ram_mb: Cell::new(20_000),
        disk_mb: Cell::new(80_000),
        busy_port: Cell::new(0),
        abandoned: Cell::new(None),
        busy_checks: Cell::new(u32::MAX),
        adapters: RefCell::new(vec![1, 2]),
        exit: RefCell::new(Some(berlin())),
        busy_adapters: RefCell::default(),
        saved_at: Cell::new(0),
        builds: RefCell::new(vec![None]),
        refuses_quiet: Cell::new(false),
        refuses_storage: Cell::new(false),
        refuses_places: Cell::new(0),
        rooms: RefCell::default(),
        changes: RefCell::default(),
        inputs: RefCell::default(),
        boot_questions: Cell::new(0),
        refuses: Cell::new(false),
        refuses_settings: Cell::new(false),
        stills_after: Cell::new(usize::MAX),
        data: root.join("data"),
        dies_after: Cell::new(usize::MAX),
        dies_at_rest: Cell::new(false),
        apart: RefCell::default(),
        closed_apart: Cell::new(false),
        begun: Instant::now(),
        works_on: Cell::new(2),
        taken_mb: Cell::new(1500),
        answers_in: Cell::new(Duration::ZERO),
        reads_on: Cell::new(0),
        loses: Cell::new(0),
        asked: RefCell::default(),
        gives_mb: Cell::new(0),
    };
    let limits = Limits {
        first_boot: Duration::from_millis(60),
        boot: Duration::from_millis(60),
        stop: Duration::from_millis(60),
        settle: Duration::from_millis(60),
        lock: Duration::from_millis(30),
        port: Duration::from_millis(30),
        // Longer than all that is written to the disk meanwhile.
        resume: Duration::from_millis(1000),
        silent: Duration::from_millis(30),
        still: Duration::from_millis(100),
        poll: Duration::from_millis(5),
        tick: Duration::from_millis(1),
        place: Duration::from_millis(1),
        crowd: Duration::from_millis(3),
        sample: Duration::from_millis(20),
        at_once: 1,
    };
    let manager = Manager::new(engine, root.join("sdk"), root.join("data")).with_limits(limits);
    Lab { root, manager }
}

fn pixel(android: u32) -> NewPhone {
    let profile = builtin().into_iter().find(|p| p.device.id == "pixel8").unwrap();
    NewPhone { profile, android, ram_mb: 2048, cores: 2, proxy: None }
}

const HEADLESS: Start = Start { headless: true, cold: false, root: None, direct: None };

fn quiet(_: &str) {}

#[test]
fn create_boots_once_and_leaves_the_phone_stopped() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let launches = lab.manager.engine().launches.borrow();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].cold && launches[0].headless);
    assert!(fs::read(&launches[0].ramdisk).unwrap().starts_with(b"STOCK"));
    let phones = lab.manager.list().unwrap();
    assert_eq!((phones[0].name.as_str(), &phones[0].state), ("t1", &State::Stopped));
    assert_eq!(phones[0].model, "Pixel 8");
}

#[test]
fn create_refuses_bad_requests_before_touching_the_disk() {
    let lab = lab();
    for name in ["", "../x", "A", "a b", "-a", "con", "com1"] {
        let result = lab.manager.create(name, &pixel(17), &quiet);
        assert!(matches!(result, Err(CoreError::BadName(_))), "{name:?}");
    }
    let mut old = pixel(17);
    old.profile.device.android = vec![18];
    assert!(matches!(
        lab.manager.create("t1", &old, &quiet),
        Err(CoreError::NotForThisPhone { .. })
    ));
    let tiny = NewPhone { ram_mb: 512, ..pixel(17) };
    assert!(matches!(lab.manager.create("t1", &tiny, &quiet), Err(CoreError::BadRam(512))));
    for cores in [0, 1, 9] {
        let new = NewPhone { cores, ..pixel(17) };
        let result = lab.manager.create("t1", &new, &quiet);
        assert!(matches!(result, Err(CoreError::BadCores(_))), "{cores}");
    }
    lab.manager.engine().disk_mb.set(11_000);
    let error = lab.manager.create("t1", &pixel(17), &quiet).unwrap_err();
    assert!(error.to_string().contains("11000"), "{error}");
    assert!(lab.manager.list().unwrap().is_empty());
}

#[test]
fn a_failed_create_cleans_up_and_an_existing_phone_is_kept() {
    let lab = lab();
    lab.manager.engine().boots.set(false);
    assert!(lab.manager.create("t1", &pixel(17), &quiet).is_err());
    assert!(lab.manager.list().unwrap().is_empty());
    assert!(lab.manager.engine().alive.borrow().is_empty());

    lab.manager.engine().boots.set(true);
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    assert!(matches!(lab.manager.create("t1", &pixel(17), &quiet), Err(CoreError::Exists(_))));
    assert_eq!(lab.manager.list().unwrap().len(), 1);
}

#[test]
fn phones_run_side_by_side_on_their_own_ports() {
    let lab = lab();
    lab.manager.engine().busy_port.set(5558);
    for name in ["a", "b", "c"] {
        lab.manager.create(name, &pixel(17), &quiet).unwrap();
    }
    let ports: Vec<u16> = ["a", "b", "c"]
        .iter()
        .map(|n| lab.manager.start(n, HEADLESS, &quiet).unwrap().port)
        .collect();
    assert_eq!(ports, [5556, 5560, 5562]);
    assert_eq!(lab.manager.shell("b", "id").unwrap().text, "5560:id");
    assert!(matches!(
        lab.manager.start("a", HEADLESS, &quiet),
        Err(CoreError::AlreadyRunning { .. })
    ));
    assert!(lab.manager.stop("b", &quiet).unwrap());
    let states: Vec<_> = lab.manager.list().unwrap().into_iter().map(|p| p.state).collect();
    assert_eq!(
        states,
        [State::Running { port: 5556 }, State::Stopped, State::Running { port: 5562 }]
    );
    assert!(!lab.manager.stop("b", &quiet).unwrap(), "stopping twice is not an error");
}

#[test]
fn a_phone_keeps_its_port_and_moves_only_if_it_must() {
    let lab = lab();
    for name in ["a", "b"] {
        lab.manager.create(name, &pixel(17), &quiet).unwrap();
    }
    assert_eq!(lab.manager.start("b", HEADLESS, &quiet).unwrap().port, 5558);
    assert_eq!(lab.manager.start("a", HEADLESS, &quiet).unwrap().port, 5556);
    lab.manager.stop("a", &quiet).unwrap();

    lab.manager.engine().busy_port.set(5556);
    let started = lab.manager.start("a", HEADLESS, &quiet).unwrap();
    assert_eq!((started.port, started.warnings.len()), (5560, 0));
    lab.manager.stop("a", &quiet).unwrap();
    assert_eq!(lab.manager.start("a", HEADLESS, &quiet).unwrap().port, 5560, "it lives there now");
    let launches = lab.manager.engine().launches.borrow();
    assert!(launches[2..].iter().all(|launch| !launch.cold), "its state is good for any port");
}

/// On a common network a resumed phone may have the address of another one.
#[test]
fn running_phones_have_networks_of_their_own() {
    let lab = lab();
    for name in ["a", "b"] {
        lab.manager.create(name, &pixel(17), &quiet).unwrap();
        lab.manager.start(name, HEADLESS, &quiet).unwrap();
    }
    let launches = lab.manager.engine().launches.borrow();
    let (first, second) = (&launches[1].network, &launches[3].network);
    assert!(first != second && first.is_dir() && second.is_dir(), "{first:?} {second:?}");
    // It stays in use for a while after the phone, which may be deleted at once.
    assert!(!first.starts_with(lab.manager.folder("a").unwrap()));
}

#[test]
fn a_twin_goes_on_exactly_like_the_original() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    let photo = lab.root.join("photo.png");
    fs::write(&photo, "one").unwrap();
    lab.manager.change("a", Change::Picture(Some(photo))).unwrap();
    lab.manager.set_turn("a", Turn::Landscape).unwrap();
    let engine = lab.manager.engine();
    let boots = engine.launches.borrow().len();

    assert!(lab.manager.copy("a", "b", true, &quiet).unwrap().is_empty());
    assert_eq!(engine.launches.borrow().len(), boots, "nothing has to boot for it");
    assert_eq!(engine.cards.borrow()["a"], engine.cards.borrow()["b"]);
    let phones = lab.manager.list().unwrap();
    assert_eq!(phones[0].identity, phones[1].identity);
    assert_eq!((phones[1].name.as_str(), &phones[1].state), ("b", &State::Stopped));
    let (first, second) = (&phones[0].settings, &phones[1].settings);
    assert_eq!(second.turn, Turn::Landscape);
    let picture = second.picture.clone().unwrap();
    assert!(picture.starts_with(lab.root.join("data/phones/b")), "{picture:?}");
    assert!(picture.is_file() && first.picture.as_ref() != Some(&picture));

    let started = lab.manager.start("b", HEADLESS, &quiet).unwrap();
    assert_eq!((started.port, started.warnings.len()), (5558, 0));
    assert!(!engine.launches.borrow().last().unwrap().cold, "it goes on like the original");
    lab.manager.delete("a").unwrap();
    assert!(picture.is_file());
}

#[test]
fn only_a_stopped_and_finished_phone_can_be_copied() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    assert!(matches!(lab.manager.copy("ghost", "b", true, &quiet), Err(CoreError::Unknown(_))));
    assert!(matches!(lab.manager.copy("a", "B", true, &quiet), Err(CoreError::BadName(_))));
    assert!(matches!(lab.manager.copy("a", "a", true, &quiet), Err(CoreError::Exists(_))));
    lab.manager.start("a", HEADLESS, &quiet).unwrap();
    assert!(matches!(
        lab.manager.copy("a", "b", true, &quiet),
        Err(CoreError::AlreadyRunning { .. })
    ));
    lab.manager.stop("a", &quiet).unwrap();
    let engine = lab.manager.engine();
    engine.disk_mb.set(11_000);
    assert!(matches!(lab.manager.copy("a", "b", true, &quiet), Err(CoreError::LowDisk { .. })));
    engine.disk_mb.set(80_000);
    engine.refuses.set(true);
    lab.manager.copy("a", "b", true, &quiet).unwrap_err();
    assert_eq!(lab.manager.list().unwrap().len(), 1, "half a copy is of no use");
}

#[test]
fn the_host_tells_what_every_phone_costs() {
    let lab = lab();
    for name in ["a", "b"] {
        lab.manager.create(name, &pixel(17), &quiet).unwrap();
    }
    lab.manager.start("a", HEADLESS, &quiet).unwrap();
    let host = lab.manager.host().unwrap();
    assert_eq!((host.free_ram_mb, host.total_ram_mb, host.free_disk_mb), (20_000, 32_000, 80_000));
    assert_eq!((host.phones["a"].cores, host.phones["a"].ram_mb), (None, Some(1500)));
    assert_eq!((host.phones["b"].cores, host.phones["b"].ram_mb), (None, None));
    assert_eq!(host.phones["b"].disk_mb, 2_300);
    std::thread::sleep(Duration::from_millis(30));
    let cores = lab.manager.host().unwrap().phones["a"].cores.unwrap();
    assert!((1.9..2.1).contains(&cores), "{cores}");
    // Somebody else asking a moment later must not get a meaningless number.
    assert_eq!(lab.manager.host().unwrap().phones["a"].cores, Some(cores));
}

#[test]
fn a_phone_waits_a_moment_for_its_own_port() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    lab.manager.engine().busy_port.set(5556);
    lab.manager.engine().busy_checks.set(2);
    let started = lab.manager.start("a", HEADLESS, &quiet).unwrap();
    assert_eq!((started.port, started.warnings.len()), (5556, 0));
}

#[test]
fn a_phone_that_keeps_its_helpers_is_only_heavier() {
    let lab = lab();
    lab.manager.engine().refuses_quiet.set(true);
    assert_eq!(lab.manager.create("a", &pixel(17), &quiet).unwrap(), ["no quiet"]);
    lab.manager.start("a", HEADLESS, &quiet).unwrap();
}

#[test]
fn start_reports_low_memory_crash_and_timeout() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let engine = lab.manager.engine();

    engine.ram_mb.set(2100);
    assert!(matches!(lab.manager.start("t1", HEADLESS, &quiet), Err(CoreError::LowRam { .. })));
    engine.ram_mb.set(20_000);

    engine.dies_on_launch.set(true);
    assert!(matches!(lab.manager.start("t1", HEADLESS, &quiet), Err(CoreError::Exited { .. })));
    engine.dies_on_launch.set(false);

    engine.boots.set(false);
    assert!(matches!(
        lab.manager.start("t1", HEADLESS, &quiet),
        Err(CoreError::BootTimeout { .. })
    ));
    assert!(engine.alive.borrow().is_empty(), "a phone that never booted must not stay");
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Stopped);
}

#[test]
fn a_vanished_process_is_noticed_and_can_be_started_again() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().alive.borrow_mut().clear();
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Exited);
    assert!(matches!(lab.manager.shell("t1", "id"), Err(CoreError::NotRunning(_))));
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
}

#[test]
fn a_phone_that_ignores_stop_is_killed_and_reported() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().ignores_stop.set(true);
    assert!(matches!(lab.manager.stop("t1", &quiet), Err(CoreError::Killed(_))));
    assert!(lab.manager.engine().alive.borrow().is_empty());
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Stopped);
}

#[test]
fn reset_and_delete_need_a_stopped_phone() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let avd = lab.manager.folder("t1").unwrap().join("avd");
    fs::write(avd.join("app-data"), "x").unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(matches!(lab.manager.reset("t1", &quiet), Err(CoreError::AlreadyRunning { .. })));
    assert!(matches!(lab.manager.delete("t1"), Err(CoreError::AlreadyRunning { .. })));
    lab.manager.stop("t1", &quiet).unwrap();

    lab.manager.reset("t1", &quiet).unwrap();
    assert!(!avd.join("app-data").exists());
    assert_eq!(lab.manager.list().unwrap()[0].model, "Pixel 8");

    lab.manager.delete("t1").unwrap();
    assert!(lab.manager.list().unwrap().is_empty());
    assert!(matches!(lab.manager.delete("t1"), Err(CoreError::Unknown(_))));
}

/// What another `litedroid` working on the same phone looks like from here.
fn occupy(lab: &Lab, name: &str) -> fs::File {
    let path = lab.root.join("data/phones").join(format!("{name}.lock"));
    let file = fs::File::options().create(true).write(true).truncate(false).open(path).unwrap();
    file.lock().unwrap();
    file
}

#[test]
fn a_phone_used_by_another_command_is_left_alone() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let other = occupy(&lab, "t1");
    let busy = |result: Result<(), CoreError>| assert!(matches!(result, Err(CoreError::Busy(_))));
    busy(lab.manager.start("t1", HEADLESS, &quiet).map(|_| ()));
    busy(lab.manager.stop("t1", &quiet).map(|_| ()));
    busy(lab.manager.reset("t1", &quiet).map(|_| ()));
    busy(lab.manager.delete("t1"));
    busy(lab.manager.copy("t1", "t2", true, &quiet).map(|_| ()));
    drop(other);
    let other = occupy(&lab, "t2");
    busy(lab.manager.create("t2", &pixel(17), &quiet).map(|_| ()));
    busy(lab.manager.copy("t1", "t2", true, &quiet).map(|_| ()));
    drop(other);
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Stopped);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
}

#[test]
fn a_phone_that_cannot_be_killed_stays_known() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let port = lab.manager.start("t1", HEADLESS, &quiet).unwrap().port;
    lab.manager.engine().ignores_stop.set(true);
    lab.manager.engine().survives_kill.set(true);
    assert!(matches!(lab.manager.stop("t1", &quiet), Err(CoreError::StillAlive(_))));
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Running { port });
}

#[test]
fn a_crash_while_settling_is_not_reported_as_ready() {
    let lab = lab();
    lab.manager.engine().dies_while_settling.set(true);
    let result = lab.manager.create("t1", &pixel(17), &quiet);
    assert!(matches!(result, Err(CoreError::Exited(_))));
    assert!(lab.manager.list().unwrap().is_empty());
}

#[test]
fn phones_that_are_still_starting_count_against_memory() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    lab.manager.create("b", &pixel(17), &quiet).unwrap();
    lab.manager.engine().ram_mb.set(5000);
    lab.manager.start("a", HEADLESS, &quiet).unwrap();
    assert!(matches!(lab.manager.start("b", HEADLESS, &quiet), Err(CoreError::LowRam { .. })));
}

#[test]
fn memory_a_phone_has_taken_already_is_not_counted_again() {
    let lab = lab();
    for name in ["a", "b"] {
        lab.manager.create(name, &pixel(17), &quiet).unwrap();
        lab.manager.start(name, HEADLESS, &quiet).unwrap();
    }
    lab.manager.create("c", &pixel(17), &quiet).unwrap();
    // Two of 2948 MB took 1500 MB each, so 2896 MB of the free ones are theirs.
    // The third needs 2948 MB, and a twentieth of 32000 MB stays for Windows.
    lab.manager.engine().ram_mb.set(2896 + 2948 + 1600 - 1);
    let error = lab.manager.start("c", HEADLESS, &quiet).unwrap_err();
    assert!(matches!(error, CoreError::LowRam { need: 4548, free: 4547 }), "{error}");
    assert!(error.to_string().starts_with("not enough resources"), "{error}");
    lab.manager.engine().ram_mb.set(2896 + 2948 + 1600);
    lab.manager.start("c", HEADLESS, &quiet).unwrap();
}

/// As if the phone had been started a minute earlier.
fn age(lab: &Lab, name: &str) {
    let file = lab.root.join(format!("data/phones/{name}/run.json"));
    let mut run: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    run["started"] = (run["started"].as_u64().unwrap() - 60).into();
    fs::write(&file, run.to_string()).unwrap();
}

#[test]
fn a_start_takes_memory_that_other_phones_do_not_use() {
    let lab = lab();
    for name in ["a", "b", "c"] {
        lab.manager.create(name, &pixel(17), &quiet).unwrap();
    }
    lab.manager.start("a", HEADLESS, &quiet).unwrap();
    lab.manager.start("b", HEADLESS, &quiet).unwrap();
    let engine = lab.manager.engine();
    assert!(engine.asked.borrow().is_empty(), "there is enough for everybody");
    age(&lab, "a");
    // "b" is still taking what it needs. 1448 MB are promised to it.
    engine.ram_mb.set(1448 + 4548 - 1000);
    engine.gives_mb.set(999);
    let error = lab.manager.start("c", HEADLESS, &quiet).unwrap_err();
    assert!(matches!(error, CoreError::LowRam { need: 4548, free: 4547 }), "{error}");
    assert_eq!(engine.asked.borrow().len(), 1);
    lab.manager.start("c", HEADLESS, &quiet).unwrap();
    assert_eq!(engine.asked.borrow().len(), 2);
}

#[test]
fn a_phone_gives_unused_memory_back_when_the_computer_gets_crowded() {
    // Free memory of 32000 MB, cores and memory of the phone.
    let gives = |free: u64, cores: u32, taken: u64| {
        let lab = fixed_lab();
        let engine = lab.manager.engine();
        lab.manager.start("t1", HEADLESS, &quiet).unwrap();
        age(&lab, "t1");
        engine.ram_mb.set(free);
        engine.works_on.set(cores);
        engine.taken_mb.set(taken);
        engine.changes.borrow_mut().clear();
        engine.dies_after.set(60);
        lab.manager.play("t1").unwrap();
        !engine.asked.borrow().is_empty()
    };
    assert!(gives(9_000, 0, 1_500));
    assert!(!gives(20_000, 0, 1_500), "there is enough");
    assert!(!gives(9_000, 2, 1_500), "it works right now");
    assert!(!gives(9_000, 0, 400), "it has little to give");
    assert!(gives(3_000, 2, 1_500), "the computer would begin to swap");
}

#[test]
fn starts_and_stops_of_other_programs_come_first() {
    let lab = ready_lab();
    let steps = RefCell::new(Vec::new());
    let say = |step: &str| steps.borrow_mut().push(step.to_string());
    // Another program holds this file while it starts or stops a phone.
    let other = |work: &str| {
        let path = lab.root.join(format!("data/phones/_{work}-1.lock"));
        let file = std::fs::File::create(path).unwrap();
        file.lock().unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(file);
        })
    };
    let starting = other("start");
    lab.manager.start("t1", HEADLESS, &say).unwrap();
    assert_eq!(steps.take(), ["waiting for its turn", "starting"]);
    let stopping = other("stop");
    lab.manager.stop("t1", &say).unwrap();
    assert_eq!(steps.take(), ["waiting for its turn", "saving the state"]);
    // Without others there is nothing to tell, and nothing to wait for if it is off.
    let stopping_again = other("stop");
    assert!(!lab.manager.stop("t1", &say).unwrap());
    lab.manager.start("t1", HEADLESS, &say).unwrap();
    assert!(steps.take().is_empty());
    for thread in [starting, stopping, stopping_again] {
        thread.join().unwrap();
    }
}

#[test]
fn a_phone_does_not_start_on_a_full_disk() {
    let lab = ready_lab();
    // Its 2048 MB of memory are written when it stops.
    lab.manager.engine().disk_mb.set(4_047);
    let error = lab.manager.start("t1", HEADLESS, &quiet).unwrap_err();
    assert!(matches!(error, CoreError::LowDisk { need: 4_048, free: 4_047 }), "{error}");
    lab.manager.engine().disk_mb.set(4_048);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
}

#[test]
fn a_reset_that_could_not_go_on_erases_nothing() {
    let lab = ready_lab();
    let engine = lab.manager.engine();
    let data = lab.manager.folder("t1").unwrap().join("avd/t1.avd/userdata");
    fs::write(&data, "mine").unwrap();
    lab.manager.set_proxy("t1", proxied(true)).unwrap();
    let exit = engine.exit.take();
    assert!(matches!(lab.manager.reset("t1", &quiet), Err(CoreError::Proxy(_))));
    engine.exit.replace(exit);
    engine.ram_mb.set(1_000);
    assert!(matches!(lab.manager.reset("t1", &quiet), Err(CoreError::LowRam { .. })));
    engine.ram_mb.set(20_000);
    assert_eq!(fs::read_to_string(&data).unwrap(), "mine");
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
}

/// What a power cut may leave of a file that was just written.
#[test]
fn an_empty_file_about_a_running_phone_disturbs_nobody() {
    let lab = ready_lab();
    lab.manager.create("t2", &pixel(17), &quiet).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().alive.borrow_mut().clear();
    let run = lab.manager.folder("t1").unwrap().join("run.json");
    fs::write(&run, "").unwrap();
    let states: Vec<_> = lab.manager.list().unwrap().into_iter().map(|p| p.state).collect();
    assert_eq!(states, [State::Exited, State::Stopped]);
    lab.manager.start("t2", HEADLESS, &quiet).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.stop("t1", &quiet).unwrap();
    fs::write(&run, "{\"process\"").unwrap();
    lab.manager.delete("t1").unwrap();
}

#[test]
fn a_phone_keeps_the_cores_it_was_made_with() {
    let lab = lab();
    let engine = lab.manager.engine();
    lab.manager.create("t1", &NewPhone { cores: 4, ..pixel(17) }, &quiet).unwrap();
    lab.manager.copy("t1", "t2", false, &quiet).unwrap();
    lab.manager.renew("t1", &quiet).unwrap();
    lab.manager.reset("t1", &quiet).unwrap();
    assert!(engine.cores.borrow().len() >= 4 && engine.cores.borrow().iter().all(|n| *n == 4));
    assert!(lab.manager.list().unwrap().iter().all(|phone| phone.cores == 4));
    // Phones from before this could be chosen have two.
    let file = lab.manager.folder("t1").unwrap().join("phone.json");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("\"cores\": 4,", "")).unwrap();
    assert_eq!(lab.manager.list().unwrap()[0].cores, 2);
}

#[test]
fn phones_share_the_free_space_of_the_computer() {
    let lab = ready_lab();
    lab.manager.create("t2", &pixel(17), &quiet).unwrap();
    let engine = lab.manager.engine();
    engine.disk_mb.set(50_000);
    let rooms = || engine.rooms.borrow().values().copied().collect::<Vec<_>>();
    engine.rooms.borrow_mut().clear();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(rooms(), [40_000], "10 GB stay free");
    lab.manager.start("t2", HEADLESS, &quiet).unwrap();
    assert_eq!(rooms(), [20_000, 20_000], "the first one has to share");
    lab.manager.stop("t1", &quiet).unwrap();
    engine.rooms.borrow_mut().clear();
    engine.disk_mb.set(200_000);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(rooms(), [95_000], "there is enough for everybody");
}

#[test]
fn a_failed_reset_leaves_a_phone_that_asks_for_another_reset() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let image = lab.root.join("sdk/system-images/android-37.2/google_apis/x86_64/system.img");
    let data = lab.manager.folder("t1").unwrap().join("avd");
    fs::remove_file(&image).unwrap();
    assert!(lab.manager.reset("t1", &quiet).is_err());
    assert!(data.exists(), "nothing may be erased when the image is missing");
    fs::write(&image, "").unwrap();

    lab.manager.engine().boots.set(false);
    assert!(lab.manager.reset("t1", &quiet).is_err());
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Unready);
    assert!(matches!(lab.manager.start("t1", HEADLESS, &quiet), Err(CoreError::Unready(_))));
    lab.manager.engine().boots.set(true);
    lab.manager.reset("t1", &quiet).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
}

#[test]
fn a_reset_without_enough_space_erases_nothing() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let data = lab.manager.folder("t1").unwrap().join("avd");
    // The phone itself takes 2300 MB, and they come back.
    lab.manager.engine().disk_mb.set(12_000);
    let error = lab.manager.reset("t1", &quiet).unwrap_err();
    assert!(matches!(error, CoreError::LowDisk { free: 14_300, .. }), "{error}");
    assert!(data.exists());
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.stop("t1", &quiet).unwrap();

    lab.manager.engine().disk_mb.set(13_000);
    lab.manager.reset("t1", &quiet).unwrap();
    // Also when an earlier one failed: nobody else was promised that space.
    lab.manager.engine().boots.set(false);
    lab.manager.reset("t1", &quiet).unwrap_err();
    lab.manager.engine().boots.set(true);
    lab.manager.reset("t1", &quiet).unwrap();
}

#[test]
fn a_damaged_phone_does_not_hide_the_others() {
    let lab = lab();
    lab.manager.create("good", &pixel(17), &quiet).unwrap();
    lab.manager.create("bad", &pixel(17), &quiet).unwrap();
    fs::write(lab.manager.folder("bad").unwrap().join("phone.json"), "{").unwrap();
    let states: Vec<_> = lab.manager.list().unwrap().into_iter().map(|p| p.state).collect();
    assert_eq!(states, [State::Damaged, State::Stopped]);
    lab.manager.delete("bad").unwrap();
    assert_eq!(lab.manager.list().unwrap().len(), 1);
}

#[test]
fn a_phone_that_does_not_resume_is_booted_from_scratch() {
    // Seen on a real Android 17: the snapshot loads, but adb stays offline.
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    assert!(!lab.manager.start("t1", HEADLESS, &quiet).unwrap().recovered);
    lab.manager.stop("t1", &quiet).unwrap();

    lab.manager.engine().resume_hangs.set(true);
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(started.recovered);
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Running { port: started.port });
    assert_eq!(lab.manager.engine().alive.borrow().len(), 1, "the stuck emulator must be gone");
}

#[test]
fn a_phone_that_freezes_after_its_first_answer_is_booted_too() {
    // Seen on a real Android 14: it said it was ready and stopped a second later.
    let lab = ready_lab();
    lab.manager.change("t1", Change::Battery(BATTERY)).unwrap();
    lab.manager.engine().freezes_soon.set(true);
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(started.recovered && started.warnings.is_empty(), "{started:?}");
    assert!(lab.manager.engine().changes.borrow().contains(&Change::Battery(BATTERY)));
    assert_eq!(lab.manager.engine().alive.borrow().len(), 1, "the frozen emulator must be gone");
}

#[test]
fn a_state_saved_while_the_disk_hangs_is_never_resumed() {
    // Seen on a real Android 17: the disk hung forever in every later start.
    let lab = ready_lab();
    let engine = lab.manager.engine();
    let start = |name: &str| {
        let recovered = lab.manager.start(name, HEADLESS, &quiet).unwrap().recovered;
        let cold = engine.launches.borrow().last().unwrap().cold;
        assert_eq!(recovered, cold, "a cold boot nobody asked for is told");
        cold
    };
    assert!(!start("t1"));
    engine.disk_hangs.set(true);
    lab.manager.stop("t1", &quiet).unwrap();
    engine.disk_hangs.set(false);
    lab.manager.copy("t1", "t2", true, &quiet).unwrap();
    assert!(start("t2"), "a copy has the same state");
    assert!(start("t1"));
    engine.alive.borrow_mut().clear();
    assert!(start("t1"), "nothing better was saved since");
    lab.manager.stop("t1", &quiet).unwrap();
    assert!(!start("t1"));
}

#[test]
fn a_fresh_boot_that_says_nothing_is_tried_once_more() {
    // Seen on a real Android 17: a restart did not finish within 180 s, the next 22 did.
    let lab = ready_lab();
    let engine = lab.manager.engine();
    let cold = Start { cold: true, ..HEADLESS };
    let port = lab.manager.start("t1", HEADLESS, &quiet).unwrap().port;
    engine.mute_launches.set(1);
    let started = lab.manager.restart("t1", cold, &quiet).unwrap();
    assert!(!started.recovered && started.warnings.is_empty(), "{started:?}");
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Running { port: started.port });
    assert_eq!(started.port, port);
    assert_eq!(engine.alive.borrow().len(), 1, "the stuck emulator must be gone");
    lab.manager.stop("t1", &quiet).unwrap();

    engine.mute_launches.set(2);
    let error = lab.manager.start("t1", cold, &quiet).unwrap_err();
    assert!(matches!(error, CoreError::BootTimeout { .. }), "once more, not for ever: {error}");
    assert!(engine.alive.borrow().is_empty());
}

#[test]
fn a_silent_phone_is_given_up_sooner_than_a_slow_one() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let engine = lab.manager.engine();
    engine.resume_hangs.set(true);
    let start = || {
        let (begun, kills) = (Instant::now(), engine.kills.get());
        assert!(lab.manager.start("t1", HEADLESS, &quiet).unwrap().recovered);
        lab.manager.stop("t1", &quiet).unwrap();
        (begun.elapsed() >= Duration::from_millis(1000), engine.kills.get() - kills)
    };
    assert_eq!(start(), (false, 1), "frozen: there is nothing to save");
    engine.hangs_online.set(true);
    assert_eq!(start(), (true, 0), "slow: it gets its time and is closed properly");
    engine.works_on.set(0);
    assert_eq!(start(), (false, 1), "its processor stands still: this is no better");
    engine.answers_in.set(Duration::from_millis(250));
    assert_eq!(start().1, 1, "questions that take long do not make it look busy");
    engine.answers_in.set(Duration::ZERO);
    engine.reads_on.set(1);
    assert_eq!(start(), (true, 0), "its memory comes from a slow disk");
}

#[test]
fn windows_may_take_memory_from_a_phone_that_reads_it_from_a_slow_disk() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let engine = lab.manager.engine();
    engine.resume_hangs.set(true);
    engine.hangs_online.set(true);
    engine.works_on.set(0);
    engine.taken_mb.set(1_000_000);
    engine.loses.set(1);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(engine.kills.get(), 0, "it was closed properly, so it got its time");
}

#[test]
fn a_phone_that_still_resumes_is_not_asked_for_memory() {
    let lab = ready_lab();
    let engine = lab.manager.engine();
    lab.manager.copy("t1", "t2", true, &quiet).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    age(&lab, "t1");
    // Started by another program, and it has not answered yet.
    let file = lab.root.join("data/phones/t1/run.json");
    let mut run: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    run["process"]["pid"] = 99.into();
    fs::write(&file, run.to_string()).unwrap();
    *engine.alive.borrow_mut() = [99].into();
    engine.ram_mb.set(100);
    assert!(matches!(lab.manager.start("t2", HEADLESS, &quiet), Err(CoreError::LowRam { .. })));
    assert!(engine.asked.borrow().is_empty());
}

#[test]
fn a_phone_is_known_before_it_has_its_network() {
    // Whoever ends `litedroid start` then leaves a phone that can be stopped.
    let lab = ready_lab();
    let engine = lab.manager.engine();
    engine.connected.borrow_mut().clear();
    lab.manager.start("t1", Start { direct: Some(true), ..HEADLESS }, &quiet).unwrap();
    assert_eq!(engine.connected.take(), [true]);
    // Closed by its window, so that its state is not written down.
    engine.alive.borrow_mut().clear();
    engine.saved_at.set(u64::MAX);
    engine.no_way.set(true);
    assert!(lab.manager.start("t1", HEADLESS, &quiet).is_err());
    assert!(engine.alive.borrow().is_empty(), "it would wait for its network for ever");
    engine.no_way.set(false);
    engine.launches.borrow_mut().clear();
    lab.manager.renew("t1", &quiet).unwrap();
    let cold: Vec<_> = engine.launches.borrow().iter().map(|launch| launch.cold).collect();
    assert_eq!(cold, [false, true], "nobody has forgotten that");
}

#[test]
fn an_engine_that_falls_while_it_prepares_a_phone_begins_anew() {
    // The driver of the graphics card ends it, in one of eight first boots.
    let lab = lab();
    let engine = lab.manager.engine();
    let seen = Cell::new(0);
    let launches = || {
        let all = engine.launches.borrow().len();
        all - seen.replace(all)
    };
    engine.falls_later.set(1);
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    assert_eq!(launches(), 2);
    engine.falls_later.set(1);
    lab.manager.copy("t1", "t2", false, &quiet).unwrap();
    assert_eq!(launches(), 2);
    engine.falls_later.set(1);
    lab.manager.renew("t1", &quiet).unwrap();
    assert_eq!(launches(), 2);
    engine.falls_later.set(1);
    lab.manager.reset("t1", &quiet).unwrap();
    assert_eq!(launches(), 2);
    for name in ["t1", "t2"] {
        assert!(!lab.manager.start(name, HEADLESS, &quiet).unwrap().recovered);
    }
    launches();
    engine.saves_nothing.set(1);
    engine.saved_at.set(0);
    lab.manager.create("t4", &pixel(17), &quiet).unwrap();
    assert_eq!(launches(), 2, "it had nothing to go on with");
    engine.falls_later.set(2);
    let error = lab.manager.create("t3", &pixel(17), &quiet).unwrap_err();
    assert!(matches!(error, CoreError::Exited(_)), "not for ever: {error}");
    assert_eq!(launches(), 2);
}

#[test]
fn a_phone_closed_while_it_starts_stays_closed() {
    let lab = ready_lab();
    let engine = lab.manager.engine();
    for cold in [false, true] {
        engine.saved_at.set(0);
        engine.falls.set(1);
        engine.falls_closed.set(true);
        engine.launches.borrow_mut().clear();
        let error = lab.manager.start("t1", Start { cold, ..HEADLESS }, &quiet).unwrap_err();
        assert!(matches!(error, CoreError::Exited(_)), "{error}");
        assert_eq!(engine.launches.borrow().len(), 1);
    }
    assert!(!lab.manager.start("t1", HEADLESS, &quiet).unwrap().recovered);
}

#[test]
fn an_engine_without_a_master_makes_way_for_the_next_start() {
    // Whoever ends `litedroid start` in its first moments leaves such a one.
    let lab = ready_lab();
    let engine = lab.manager.engine();
    engine.abandoned.set(Some(5556));
    assert_eq!(lab.manager.start("t1", HEADLESS, &quiet).unwrap().port, 5556);
    engine.abandoned.set(Some(5570));
    assert!(matches!(lab.manager.delete("t1"), Err(CoreError::AlreadyRunning { .. })));
    assert_eq!(engine.abandoned.get(), Some(5570), "the phone runs, so this is no stranger");
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.delete("t1").unwrap();
    assert_eq!(engine.abandoned.get(), None);
}

#[test]
fn an_engine_that_falls_while_it_resumes_gets_a_fresh_start() {
    // Seen with emulator 37.4.5: one of about sixty ended itself after two seconds.
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.stop("t1", &quiet).unwrap();
    let engine = lab.manager.engine();
    engine.launches.borrow_mut().clear();
    engine.falls.set(1);
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(started.recovered, "{started:?}");
    lab.manager.stop("t1", &quiet).unwrap();
    assert_eq!(launched(&lab), [(false, None), (true, None)]);

    engine.falls.set(1);
    let cold = Start { cold: true, ..HEADLESS };
    assert!(!lab.manager.start("t1", cold, &quiet).unwrap().recovered);
    lab.manager.stop("t1", &quiet).unwrap();
    assert_eq!(launched(&lab), [(true, None), (true, None)], "a fresh boot as well");

    engine.falls.set(3);
    let error = lab.manager.start("t1", HEADLESS, &quiet).unwrap_err();
    assert!(matches!(error, CoreError::Exited(_)), "not for ever: {error}");
}

const BATTERY: Battery = Battery { level: 42, charging: false };

fn kyiv() -> Place {
    Place { latitude: 50.45, longitude: 30.52, altitude: 150.0, speed: 0.0, bearing: 0.0 }
}

/// A phone that is created, with the changes made during creation forgotten.
fn ready_lab() -> Lab {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    lab.manager.engine().changes.borrow_mut().clear();
    lab
}

/// The same with a battery that does not live by itself, so that a player tells
/// nothing about it.
fn fixed_lab() -> Lab {
    let lab = ready_lab();
    lab.manager.change("t1", Change::Battery(BATTERY)).unwrap();
    lab
}

/// Its phone was made before there were adapters, so Windows opens the connections.
fn old_lab() -> Lab {
    let lab = lab();
    let adapters = lab.manager.engine().adapters.take();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    lab.manager.engine().adapters.replace(adapters);
    lab.manager.engine().changes.borrow_mut().clear();
    lab
}

#[test]
fn a_new_phone_gets_the_look_and_state_of_its_profile() {
    let lab = lab();
    lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    let changes = lab.manager.engine().changes.borrow();
    // Before anything else, as the downloads begin at once.
    assert_eq!(changes[0], Change::Quiet);
    let looks =
        |c: &Change| matches!(c, Change::Look(l) if l.emulation.as_deref() == Some("pixel_8"));
    assert!(changes.iter().any(looks));
    let natural = |change: &Change| matches!(change, Change::Battery(b) if b.level >= 25);
    assert!(changes.iter().any(natural));
}

#[test]
fn android_17_has_nfc_and_a_new_phone_has_it_on() {
    let lab = lab();
    let folder =
        |version| lab.root.join("sdk/system-images").join(version).join("google_apis/x86_64");
    let [from, to] = ["android-37.2", "android-34"].map(folder);
    fs::create_dir_all(&to).unwrap();
    for file in ["system.img", "ramdisk.img", "build.prop"] {
        fs::copy(from.join(file), to.join(file)).unwrap();
    }
    let engine = lab.manager.engine();
    for (name, android) in [("new", 17), ("old", 14)] {
        engine.changes.borrow_mut().clear();
        lab.manager.create(name, &pixel(android), &quiet).unwrap();
        lab.manager.start(name, HEADLESS, &quiet).unwrap();
        // Once, and not at the start: whoever switched it off wants it off.
        let times = engine.changes.borrow().iter().filter(|c| **c == Change::Nfc).count();
        assert_eq!(times, usize::from(android == 17), "Android {android}");
        let launches = engine.launches.borrow();
        assert!(launches.iter().filter(|l| l.name == name).all(|l| l.nfc == (android == 17)));
    }
}

#[test]
fn a_profile_may_fix_the_battery() {
    let lab = lab();
    let mut new = pixel(17);
    new.profile.battery.as_mut().unwrap().level = Some(76);
    lab.manager.create("t1", &new, &quiet).unwrap();
    let fixed = Battery { level: 76, charging: false };
    assert!(lab.manager.engine().changes.borrow().contains(&Change::Battery(fixed)));
    assert_eq!(lab.manager.settings("t1").unwrap().battery, Some(fixed));
}

#[test]
fn latin_letters_are_pasted_where_the_keyboard_has_others() {
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    let typed = |language: &str, text: &str| {
        lab.manager.change("t1", Change::Language(language.into())).unwrap();
        lab.manager.input("t1", &Input::Text(text.into())).unwrap();
        lab.manager.engine().inputs.borrow().last().unwrap().clone()
    };
    let (keys, paste) =
        (|text: &str| Input::Text(text.into()), |text: &str| Input::Paste(text.into()));
    assert_eq!(typed("en-US", "Key"), keys("Key"));
    assert_eq!(typed("uk-UA", "Key"), paste("Key"));
    assert_eq!(typed("uk-UA", "42"), keys("42"));
    assert_eq!(typed("sr-Latn-RS", "Key"), keys("Key"));
}

#[test]
fn a_battery_lives_until_somebody_sets_it() {
    let lab = ready_lab();
    let engine = lab.manager.engine();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    let told = || {
        let changes = engine.changes.borrow();
        changes.iter().filter(|change| matches!(change, Change::Battery(_))).count()
    };
    let now = lab.manager.list().unwrap()[0].online.unwrap().battery;
    assert_eq!((told(), (25..=95).contains(&now.level)), (1, true));

    lab.manager.change("t1", Change::Battery(BATTERY)).unwrap();
    assert_eq!(lab.manager.list().unwrap()[0].online.unwrap().battery, BATTERY);
    engine.changes.borrow_mut().clear();
    engine.dies_after.set(5);
    lab.manager.play("t1").unwrap();
    assert_eq!((told(), engine.changes.borrow().len()), (0, 5));

    engine.dies_after.set(usize::MAX);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(lab.manager.free_battery("t1").unwrap());
    // It tells the battery once and then only when it changes; the other
    // commands are for a phone that is never quite still.
    engine.changes.borrow_mut().clear();
    engine.dies_after.set(5);
    lab.manager.play("t1").unwrap();
    assert_eq!((told(), engine.changes.borrow().len()), (1, 5));
}

#[test]
fn a_new_phone_has_the_storage_of_the_real_one_and_no_more_than_there_is() {
    let room = |lab: &Lab| {
        let changes = lab.manager.engine().changes.borrow();
        changes.iter().find_map(|change| match change {
            Change::Storage(room) => Some(*room),
            _ => None,
        })
    };
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(room(&lab), Some(70_000), "80 GB are free, and 10 GB stay so");
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.engine().changes.borrow_mut().clear();
    lab.manager.engine().disk_mb.set(6_000);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(room(&lab), Some(0));

    let lab = self::lab();
    lab.manager.engine().refuses_storage.set(true);
    let warnings = lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    assert!(warnings.iter().any(|text| text.contains("storage stays small")), "{warnings:?}");
    assert_eq!(room(&lab), None);
}

#[test]
fn changes_apply_at_once_and_again_after_every_start() {
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(lab.manager.change("t1", Change::Battery(BATTERY)).unwrap());
    assert!(lab.manager.change("t1", Change::Place(kyiv())).unwrap());
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.engine().changes.borrow_mut().clear();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    let expected = [Change::Battery(BATTERY), Change::Place(kyiv())];
    assert_eq!(lab.manager.engine().changes.borrow()[2..4], expected);
}

#[test]
fn root_stays_until_it_is_switched_off() {
    let lab = ready_lab();
    let told = |root: bool| {
        let engine = lab.manager.engine();
        engine.changes.borrow_mut().clear();
        lab.manager.start("t1", HEADLESS, &quiet).unwrap();
        lab.manager.stop("t1", &quiet).unwrap();
        engine.changes.borrow().contains(&Change::Root(root))
    };
    assert!(!told(true) && !told(false), "a phone nobody asked about is left alone");
    assert!(!lab.manager.change("t1", Change::Root(true)).unwrap());
    assert!(told(true) && lab.manager.settings("t1").unwrap().root == Some(true));
    // The saved state still has it, so this has to be told as well.
    lab.manager.change("t1", Change::Root(false)).unwrap();
    assert!(told(false));
    // A start may ask for it as well, and later ones keep to it.
    lab.manager.start("t1", Start { root: Some(true), ..HEADLESS }, &quiet).unwrap();
    assert!(lab.manager.engine().changes.borrow().contains(&Change::Root(true)));
    let again = lab.manager.start("t1", Start { root: Some(false), ..HEADLESS }, &quiet);
    assert!(again.is_err(), "it runs already");
    lab.manager.stop("t1", &quiet).unwrap();
    assert!(told(true), "a refused start changes nothing");
    lab.manager.reset("t1", &quiet).unwrap();
    assert_eq!(lab.manager.settings("t1").unwrap().root, None, "an erased phone is a new one");
}

/// How the last phone was launched: its network, and whether Android booted.
fn last_launch(lab: &Lab) -> (Option<u8>, bool) {
    let launches = lab.manager.engine().launches.borrow();
    let last = launches.last().unwrap();
    (last.way.into(), last.cold)
}

#[test]
fn a_new_phone_opens_its_connections_itself() {
    let lab = lab();
    let warnings = lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    assert!(warnings.iter().all(|warning| !warning.contains("adapter")), "{warnings:?}");
    assert_eq!(last_launch(&lab), (Some(1), true));
    assert!(lab.manager.settings("t1").unwrap().direct);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (Some(1), false), "the first start is a quick one, too");
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.set_direct("t1", false).unwrap();
    lab.manager.reset("t1", &quiet).unwrap();
    assert!(lab.manager.settings("t1").unwrap().direct, "an erased phone is a new one");
}

#[test]
fn a_new_phone_does_not_ask_for_adapters_windows_does_not_have() {
    let lab = lab();
    lab.manager.engine().adapters.borrow_mut().clear();
    let warnings = lab.manager.create("t1", &pixel(17), &quiet).unwrap();
    assert!(warnings.iter().all(|warning| !warning.contains("adapter")), "{warnings:?}");
    assert_eq!(last_launch(&lab), (None, true));
    assert!(!lab.manager.settings("t1").unwrap().direct);
}

#[test]
fn a_phone_starts_even_if_no_adapter_is_free() {
    let lab = lab();
    let warned = |warnings: &[String]| warnings.iter().any(|w| w.contains("no network adapter"));
    let busy = |numbers: &[u8]| {
        *lab.manager.engine().busy_adapters.borrow_mut() = numbers.to_vec();
    };
    busy(&[1, 2]);
    assert!(warned(&lab.manager.create("t1", &pixel(17), &quiet).unwrap()));
    assert!(lab.manager.settings("t1").unwrap().direct, "it only has to wait");
    let run = || {
        let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
        assert!(!started.recovered, "nothing was broken");
        lab.manager.stop("t1", &quiet).unwrap();
        (last_launch(&lab), warned(&started.warnings))
    };
    assert_eq!(run(), ((None, false), true));
    busy(&[]);
    assert_eq!(run(), ((Some(1), true), false));
    assert_eq!(run(), ((Some(1), false), false));
    // A state saved with an adapter cannot go on without one.
    busy(&[1, 2]);
    assert_eq!(run(), ((None, true), true));
    // Whoever asks for it now wants to know.
    let asked = lab.manager.start("t1", Start { direct: Some(true), ..HEADLESS }, &quiet);
    assert!(matches!(asked, Err(CoreError::NoFreeAdapter(2))));
    // The same if the adapters were removed from Windows.
    lab.manager.engine().adapters.borrow_mut().clear();
    assert_eq!(run(), ((None, false), true));
}

#[test]
fn a_change_of_the_way_to_the_network_boots_android_once() {
    let lab = old_lab();
    let told = |change: Change| lab.manager.engine().changes.borrow().contains(&change);
    let run = |direct| {
        lab.manager.engine().changes.borrow_mut().clear();
        let started = lab.manager.start("t1", Start { direct, ..HEADLESS }, &quiet).unwrap();
        assert!(!started.recovered, "nothing was broken");
        lab.manager.stop("t1", &quiet).unwrap();
        last_launch(&lab)
    };
    assert_eq!(run(None), (None, false));
    assert!(told(Change::Mend));
    assert_eq!(run(Some(true)), (Some(1), true));
    assert!(!told(Change::Mend), "only the engine's own network needs it");
    assert!(lab.manager.settings("t1").unwrap().direct);
    assert_eq!(run(None), (Some(1), false));
    assert!(!lab.manager.set_direct("t1", false).unwrap());
    assert_eq!(run(None), (None, true));
    assert_eq!(run(None), (None, false));
}

#[test]
fn a_phone_that_crashed_goes_on_from_the_state_before() {
    let lab = old_lab();
    lab.manager.set_direct("t1", true).unwrap();
    for _ in 0..2 {
        lab.manager.start("t1", HEADLESS, &quiet).unwrap();
        assert_eq!(last_launch(&lab), (Some(1), true));
        lab.manager.engine().alive.borrow_mut().clear();
    }
    lab.manager.set_direct("t1", false).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (None, false));
}

#[test]
fn a_phone_closed_by_its_window_goes_on_in_the_network_it_was_in() {
    // Such a phone saves its state, but nobody tells us.
    let closed_by_window = |lab: &Lab| {
        lab.manager.engine().alive.borrow_mut().clear();
        lab.manager.engine().saved_at.set(u64::MAX);
    };
    let lab = ready_lab();
    lab.manager.start("t1", Start { direct: Some(true), ..HEADLESS }, &quiet).unwrap();
    closed_by_window(&lab);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (Some(1), false));
    closed_by_window(&lab);
    // Whoever asks next must not lose that.
    assert!(!lab.manager.stop("t1", &quiet).unwrap());
    lab.manager.set_direct("t1", false).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (None, true));
}

#[test]
fn a_copy_knows_the_adapter_of_its_original() {
    let lab = ready_lab();
    lab.manager.start("t1", Start { direct: Some(true), ..HEADLESS }, &quiet).unwrap();
    lab.manager.engine().alive.borrow_mut().clear();
    lab.manager.engine().saved_at.set(u64::MAX);
    lab.manager.copy("t1", "t2", true, &quiet).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().changes.borrow_mut().clear();
    lab.manager.start("t2", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (Some(2), false));
}

#[test]
fn new_identifiers_do_not_change_the_network() {
    let lab = old_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().alive.borrow_mut().clear();
    lab.manager.engine().saved_at.set(u64::MAX);
    lab.manager.set_direct("t1", true).unwrap();
    lab.manager.engine().launches.borrow_mut().clear();
    lab.manager.renew("t1", &quiet).unwrap();
    let launches = lab.manager.engine().launches.borrow().clone();
    // First the old state writes its files down, then Android boots.
    assert_eq!((launches[0].way, launches[0].cold), (Way::Engine, false));
    assert_eq!((launches[1].way, launches[1].cold), (Way::Adapter(1), true));
    assert!(lab.manager.settings("t1").unwrap().direct);
}

/// The engine of which build each launch since the last look used, and whether
/// Android booted from scratch there.
fn launched(lab: &Lab) -> Vec<(bool, Option<u32>)> {
    lab.manager.engine().launches.take().iter().map(|last| (last.cold, last.build)).collect()
}

/// Another engine is there now, and it is better than those before.
fn bring(lab: &Lab, builds: &[Option<u32>]) {
    lab.manager.engine().launches.borrow_mut().clear();
    *lab.manager.engine().builds.borrow_mut() = builds.to_vec();
}

#[test]
fn a_state_of_another_engine_is_given_up_once() {
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.copy("t1", "t2", true, &quiet).unwrap();
    bring(&lab, &[Some(7), None]);
    lab.manager.copy("t1", "t3", true, &quiet).unwrap();
    for name in ["t1", "t2", "t3"] {
        let started = lab.manager.start(name, HEADLESS, &quiet).unwrap();
        assert!(!started.recovered && started.warnings.len() == 1, "{started:?}");
        assert!(started.warnings[0].contains("another engine"), "{started:?}");
        lab.manager.stop(name, &quiet).unwrap();
        let started = lab.manager.start(name, HEADLESS, &quiet).unwrap();
        assert!(started.warnings.is_empty(), "{started:?}");
        lab.manager.stop(name, &quiet).unwrap();
        assert_eq!(launched(&lab), [(true, Some(7)), (false, Some(7))]);
    }
    // And back again, when somebody has removed it.
    bring(&lab, &[None]);
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(started.warnings[0].contains("another engine"), "{started:?}");
    assert_eq!(launched(&lab), [(true, None)]);
}

#[test]
fn a_new_phone_uses_the_best_engine_from_the_beginning() {
    let lab = ready_lab();
    bring(&lab, &[Some(7), None]);
    lab.manager.create("t9", &pixel(17), &quiet).unwrap();
    let started = lab.manager.start("t9", HEADLESS, &quiet).unwrap();
    assert!(started.warnings.is_empty(), "{started:?}");
    let launches = launched(&lab);
    assert!(launches.iter().all(|(_, build)| *build == Some(7)), "{launches:?}");
    assert_eq!(launches.last(), Some(&(false, Some(7))));
}

#[test]
fn a_state_nobody_wrote_down_does_that_in_its_own_engine_first() {
    let lab = ready_lab();
    let close_window = || lab.manager.engine().alive.borrow_mut().clear();
    lab.manager.engine().saved_at.set(u64::MAX);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    close_window();
    bring(&lab, &[Some(7), None]);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    // No other engine could go on with it.
    assert_eq!(launched(&lab), [(false, None), (true, Some(7))]);

    close_window();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(launched(&lab), [(false, Some(7))]);
    close_window();
    bring(&lab, &[Some(8), Some(7), None]);
    lab.manager.renew("t1", &quiet).unwrap();
    assert_eq!(launched(&lab), [(false, Some(7)), (true, Some(8))]);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    close_window();
    bring(&lab, &[Some(9), Some(8)]);
    let cold = Start { cold: true, ..HEADLESS };
    lab.manager.start("t1", cold, &quiet).unwrap();
    assert_eq!(launched(&lab), [(true, Some(9))], "somebody wanted exactly this");

    close_window();
    bring(&lab, &[None]);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(launched(&lab), [(true, None)], "its own engine is gone");
}

#[test]
fn an_engine_that_fell_has_nothing_to_write_down() {
    let lab = ready_lab();
    let fall = || lab.manager.engine().alive.borrow_mut().clear();
    bring(&lab, &[Some(7), None]);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    fall();
    // What was saved is older than the files, and from an engine before this one.
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(launched(&lab), [(true, Some(7)), (true, Some(7))]);
    // Closed by its window, and then it falls.
    fall();
    lab.manager.engine().saved_at.set(u64::MAX);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    fall();
    lab.manager.engine().saved_at.set(0);
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(started.warnings.is_empty(), "{started:?}");
    assert_eq!(launched(&lab), [(false, Some(7)), (false, Some(7))]);
}

#[test]
fn what_nobody_can_write_down_is_told() {
    let lab = ready_lab();
    bring(&lab, &[Some(7), None]);
    lab.manager.create("t9", &pixel(17), &quiet).unwrap();
    lab.manager.start("t9", HEADLESS, &quiet).unwrap();
    lab.manager.engine().alive.borrow_mut().clear();
    lab.manager.engine().saved_at.set(u64::MAX);
    bring(&lab, &[None]);
    let started = lab.manager.start("t9", HEADLESS, &quiet).unwrap();
    assert!(started.warnings.iter().any(|w| w.contains("last changes")), "{started:?}");
}

#[test]
fn a_state_that_cannot_be_written_down_leaves_the_settings_alone() {
    let lab = ready_lab();
    lab.manager.start("t1", Start { direct: Some(true), ..HEADLESS }, &quiet).unwrap();
    lab.manager.engine().alive.borrow_mut().clear();
    lab.manager.engine().saved_at.set(u64::MAX);
    lab.manager.set_direct("t1", false).unwrap();
    lab.manager.engine().boots.set(false);
    assert!(lab.manager.renew("t1", &quiet).is_err());
    assert!(!lab.manager.settings("t1").unwrap().direct);
}

#[test]
fn every_running_phone_has_its_own_adapter() {
    let lab = old_lab();
    lab.manager.copy("t1", "t2", false, &quiet).unwrap();
    lab.manager.copy("t1", "t3", false, &quiet).unwrap();
    let direct = Start { direct: Some(true), ..HEADLESS };
    lab.manager.start("t1", direct, &quiet).unwrap();
    lab.manager.start("t2", direct, &quiet).unwrap();
    assert_eq!(last_launch(&lab).0, Some(2));
    let refused = lab.manager.start("t3", direct, &quiet).unwrap_err();
    assert!(matches!(refused, CoreError::NoFreeAdapter(2)), "{refused}");
    assert!(!lab.manager.settings("t3").unwrap().direct);
    // One that is free but belongs to another phone is taken last.
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.engine().adapters.borrow_mut().push(3);
    lab.manager.start("t3", direct, &quiet).unwrap();
    assert_eq!(last_launch(&lab).0, Some(3));
}

#[test]
fn a_phone_goes_on_at_once_with_another_adapter() {
    // The router lets it stay in the network it knows. To connect anew took
    // Android ten seconds to a minute.
    let lab = ready_lab();
    lab.manager.start("t1", Start { direct: Some(true), ..HEADLESS }, &quiet).unwrap();
    lab.manager.stop("t1", &quiet).unwrap();
    let engine = lab.manager.engine();
    engine.changes.borrow_mut().clear();
    engine.busy_adapters.borrow_mut().push(1);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (Some(2), false));
    let changes = engine.changes.borrow();
    assert!(!changes.iter().any(|change| matches!(change, Change::Network(_))), "{changes:?}");
}

#[test]
fn without_adapters_there_is_no_direct_network() {
    let lab = ready_lab();
    lab.manager.engine().adapters.borrow_mut().clear();
    assert!(matches!(lab.manager.set_direct("t1", true), Err(CoreError::NoAdapters)));
    let start = lab.manager.start("t1", Start { direct: Some(true), ..HEADLESS }, &quiet);
    assert!(matches!(start, Err(CoreError::NoAdapters)));
    assert_eq!(lab.manager.host().unwrap().adapters, 0);
    assert!(!lab.manager.set_direct("t1", false).unwrap());
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
}

fn berlin() -> Exit {
    let place = Some(Site {
        country: "DE".into(),
        city: "Berlin".into(),
        timezone: "Europe/Berlin".into(),
        latitude: 52.5,
        longitude: 13.4,
    });
    let dns = "https://dns.google/dns-query".into();
    Exit { ip: "203.0.113.7".parse().unwrap(), changing: false, place, dns }
}

fn proxied(follow: bool) -> Option<Proxied> {
    let address = "socks5://user:secret@proxy.example:1080".parse().unwrap();
    Some(Proxied { address, follow, saving: true, exit: None })
}

/// `Way::Proxy` as `last_launch` tells it.
const PROXY: Option<u8> = Some(0);

/// Language, time zone and place the phone was told last.
fn told(lab: &Lab) -> (Option<String>, Option<String>, Option<f64>) {
    let changes = lab.manager.engine().changes.borrow();
    let (mut language, mut zone, mut latitude) = (None, None, None);
    for change in changes.iter() {
        match change {
            Change::Language(tag) => language = Some(tag.clone()),
            Change::Timezone(name) => zone = Some(name.clone()),
            Change::Place(place) => latitude = Some(place.latitude),
            _ => {}
        }
    }
    (language, zone, latitude)
}

#[test]
fn a_phone_lives_where_its_proxy_ends() {
    let lab = ready_lab();
    lab.manager.change("t1", Change::Language("uk-UA".into())).unwrap();
    lab.manager.change("t1", Change::Timezone("Europe/Kyiv".into())).unwrap();
    assert!(!lab.manager.set_proxy("t1", proxied(true)).unwrap());
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!((last_launch(&lab), started.exit), ((PROXY, true), Some(berlin())));
    assert_eq!(told(&lab), (Some("de-DE".into()), Some("Europe/Berlin".into()), Some(52.5)));
    let launch = lab.manager.engine().launches.borrow().last().unwrap().clone();
    assert_eq!(launch.timezone.as_deref(), Some("Europe/Berlin"));
    assert_eq!(launch.through.unwrap().dns, berlin().dns);
    for change in [Change::Language("en-US".into()), Change::Timezone("Asia/Tokyo".into())] {
        assert!(matches!(lab.manager.change("t1", change), Err(CoreError::Follows)));
    }
    lab.manager.stop("t1", &quiet).unwrap();
    // The same proxy ends somewhere else now, and the saved state goes on.
    let mut paris = berlin();
    let site = paris.place.as_mut().unwrap();
    (site.country, site.timezone) = ("FR".into(), "Europe/Paris".into());
    *lab.manager.engine().exit.borrow_mut() = Some(paris);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (PROXY, false));
    assert_eq!(told(&lab), (Some("fr-FR".into()), Some("Europe/Paris".into()), Some(52.5)));
    lab.manager.stop("t1", &quiet).unwrap();
    // What was chosen by hand comes back.
    lab.manager.set_proxy("t1", None).unwrap();
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!((last_launch(&lab), started.exit), ((Some(1), true), None));
    let (language, zone, _) = told(&lab);
    assert_eq!((language, zone), (Some("uk-UA".into()), Some("Europe/Kyiv".into())));
}

#[test]
fn a_phone_goes_without_its_proxy_and_with_it_again() {
    let lab = ready_lab();
    assert!(matches!(lab.manager.use_proxy("t1", true), Err(CoreError::NoProxy)));
    assert!(!lab.manager.use_proxy("t1", false).unwrap(), "it has none anyway");
    lab.manager.set_proxy("t1", proxied(false)).unwrap();
    lab.manager.use_proxy("t1", false).unwrap();
    let settings = || lab.manager.settings("t1").unwrap();
    assert_eq!((settings().proxy, settings().spare_proxy), (None, proxied(false)));
    // Doing it twice loses nothing.
    lab.manager.use_proxy("t1", false).unwrap();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab).0, Some(1));
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.reset("t1", &quiet).unwrap();
    assert_eq!(settings().spare_proxy, proxied(false), "nobody has to type it again");
    lab.manager.use_proxy("t1", true).unwrap();
    assert_eq!((settings().proxy, settings().spare_proxy), (proxied(false), None));
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab).0, PROXY);
    lab.manager.use_proxy("t1", false).unwrap();
    // Another one takes its place, and none at all forgets it.
    let address = "http://other.example:8080".parse().unwrap();
    let other = Some(Proxied { address, follow: true, saving: true, exit: None });
    lab.manager.set_proxy("t1", other.clone()).unwrap();
    assert_eq!((settings().proxy, settings().spare_proxy), (other, None));
    lab.manager.use_proxy("t1", false).unwrap();
    lab.manager.set_proxy("t1", None).unwrap();
    assert_eq!((settings().proxy, settings().spare_proxy), (None, None));
}

#[test]
fn a_running_phone_tells_how_it_is_connected() {
    let lab = old_lab();
    let online = || lab.manager.list().unwrap()[0].online;
    let now = |way, outdated| {
        let battery = lab.manager.list().unwrap()[0].online?.battery;
        Some(Online { way, outdated, battery })
    };
    assert_eq!(online(), None);
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(online(), now(Way::Engine, false));
    lab.manager.set_direct("t1", true).unwrap();
    assert_eq!(online(), now(Way::Engine, true));
    lab.manager.set_direct("t1", false).unwrap();
    assert_eq!(online(), now(Way::Engine, false), "changed back");
    lab.manager.set_proxy("t1", proxied(false)).unwrap();
    assert_eq!(online(), now(Way::Engine, true));
    lab.manager.restart("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(online(), now(Way::Proxy, false));
    lab.manager.set_direct("t1", true).unwrap();
    assert_eq!(online(), now(Way::Proxy, false), "the proxy goes before it");
    lab.manager.set_proxy("t1", proxied(true)).unwrap();
    assert_eq!(online(), now(Way::Proxy, true), "it does not live there yet");
    lab.manager.use_proxy("t1", false).unwrap();
    // No adapter is free: this is how it is, and a restart would not help.
    *lab.manager.engine().busy_adapters.borrow_mut() = vec![1, 2];
    lab.manager.restart("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(online(), now(Way::Engine, false));
}

#[test]
fn a_restart_ends_only_a_phone_that_can_start_again() {
    let lab = ready_lab();
    let launches = || lab.manager.engine().launches.borrow().len();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.set_proxy("t1", proxied(true)).unwrap();
    let before = launches();
    *lab.manager.engine().exit.borrow_mut() = None;
    let refused = lab.manager.restart("t1", HEADLESS, &quiet);
    assert!(matches!(refused, Err(CoreError::Proxy(_))));
    assert!(matches!(lab.manager.list().unwrap()[0].state, State::Running { .. }));
    assert_eq!(launches(), before);
    *lab.manager.engine().exit.borrow_mut() = Some(berlin());
    let started = lab.manager.restart("t1", HEADLESS, &quiet).unwrap();
    assert_eq!((last_launch(&lab), started.exit), ((PROXY, true), Some(berlin())));
    // The state is kept unless Android itself should start anew.
    lab.manager.restart("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (PROXY, false));
    lab.manager.restart("t1", Start { cold: true, ..HEADLESS }, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (PROXY, true));
    // One that is off just starts.
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.restart("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(last_launch(&lab), (PROXY, false));
    // One that had to be ended by force starts, too.
    lab.manager.engine().ignores_stop.set(true);
    let started = lab.manager.restart("t1", HEADLESS, &quiet).unwrap();
    assert!(started.warnings.iter().any(|w| w.contains("ended by force")), "{started:?}");
}

#[test]
fn the_language_comes_before_the_look() {
    // Android 14 starts anew for a language and drops the cutout.
    let lab = lab();
    let mut new = pixel(17);
    new.profile.screen.cutout = Some("M 0,0 h 10".into());
    lab.manager.create("t1", &new, &quiet).unwrap();
    lab.manager.change("t1", Change::Language("uk-UA".into())).unwrap();
    let engine = lab.manager.engine();
    let order = || {
        let changes = engine.changes.borrow();
        let at = |is: fn(&Change) -> bool| changes.iter().rposition(is).unwrap();
        at(|c| matches!(c, Change::Language(_))) < at(|c| matches!(c, Change::Look(_)))
    };
    engine.changes.borrow_mut().clear();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(order());
    engine.changes.borrow_mut().clear();
    lab.manager.change("t1", Change::Language("de-DE".into())).unwrap();
    assert!(order());
}

#[test]
fn a_phone_never_starts_without_the_proxy_it_should_have() {
    let lab = ready_lab();
    lab.manager.set_proxy("t1", proxied(true)).unwrap();
    let launches = || lab.manager.engine().launches.borrow().len();
    let before = launches();
    *lab.manager.engine().exit.borrow_mut() = None;
    let direct = Start { direct: Some(true), ..HEADLESS };
    for start in [HEADLESS, direct] {
        let refused = lab.manager.start("t1", start, &quiet).unwrap_err();
        assert!(matches!(refused, CoreError::Proxy(_)), "{refused}");
    }
    *lab.manager.engine().exit.borrow_mut() = Some(Exit { place: None, ..berlin() });
    let lost = lab.manager.start("t1", HEADLESS, &quiet);
    assert!(matches!(lost, Err(CoreError::NoPlace)));
    assert_eq!(launches(), before);
    // Whoever does not follow it needs no place.
    lab.manager.set_proxy("t1", proxied(false)).unwrap();
    lab.manager.change("t1", Change::Timezone("Asia/Tokyo".into())).unwrap();
    lab.manager.start("t1", direct, &quiet).unwrap();
    assert_eq!(last_launch(&lab).0, PROXY, "it goes before the direct network");
    assert_eq!(told(&lab).1.as_deref(), Some("Asia/Tokyo"));
}

#[test]
fn a_phone_with_a_proxy_has_it_from_its_first_start() {
    let lab = lab();
    let new = NewPhone { proxy: proxied(true), ..pixel(17) };
    lab.manager.create("t1", &new, &quiet).unwrap();
    assert_eq!(told(&lab).0.as_deref(), Some("de-DE"));
    lab.manager.copy("t1", "t2", false, &quiet).unwrap();
    lab.manager.renew("t1", &quiet).unwrap();
    lab.manager.reset("t1", &quiet).unwrap();
    let launches = lab.manager.engine().launches.borrow().clone();
    assert!(launches.len() >= 4 && launches.iter().all(|launch| launch.way == Way::Proxy));
    drop(launches);
    *lab.manager.engine().exit.borrow_mut() = None;
    assert!(matches!(lab.manager.create("t3", &new, &quiet), Err(CoreError::Proxy(_))));
    assert_eq!(lab.manager.list().unwrap().len(), 2, "nothing is left of it");
}

#[test]
fn a_phone_spares_the_traffic_of_its_proxy() {
    let lab = lab();
    let new = NewPhone { proxy: proxied(true), ..pixel(17) };
    let engine = lab.manager.engine();
    lab.manager.create("t1", &new, &quiet).unwrap();
    // Before anything else, as the downloads begin at once.
    assert_eq!(engine.changes.borrow()[0], Change::Sparing(true));
    let sparing = |start: Start| {
        engine.changes.borrow_mut().clear();
        lab.manager.start("t1", start, &quiet).unwrap();
        lab.manager.stop("t1", &quiet).unwrap();
        let changes = engine.changes.borrow();
        let told = changes.iter().filter(|change| matches!(change, Change::Sparing(_)));
        told.cloned().collect::<Vec<_>>()
    };
    assert_eq!(sparing(HEADLESS), [Change::Sparing(true)]);
    lab.manager.set_proxy("t1", None).unwrap();
    assert_eq!(sparing(HEADLESS), [Change::Sparing(false)]);
    assert_eq!(sparing(HEADLESS), [], "Android remembers it");
    lab.manager.set_proxy("t1", proxied(true)).unwrap();
    assert_eq!(sparing(HEADLESS), [Change::Sparing(true)]);
    lab.manager.save_traffic("t1", false).unwrap();
    assert_eq!(sparing(HEADLESS), [Change::Sparing(false)]);
}

#[test]
fn everything_goes_through_the_proxy_if_nothing_is_to_be_saved() {
    let lab = lab();
    let full = proxied(true).map(|proxied| Proxied { saving: false, ..proxied });
    let new = NewPhone { proxy: full, ..pixel(17) };
    lab.manager.create("t1", &new, &quiet).unwrap();
    let engine = lab.manager.engine();
    assert!(!engine.changes.borrow().contains(&Change::Sparing(true)));
    let saves = || engine.launches.borrow().last().unwrap().through.clone().unwrap().saving;
    assert!(!saves());
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(!lab.manager.list().unwrap()[0].online.as_ref().unwrap().outdated);
    assert!(lab.manager.save_traffic("t1", true).unwrap());
    assert!(lab.manager.list().unwrap()[0].online.as_ref().unwrap().outdated);
    lab.manager.restart("t1", HEADLESS, &quiet).unwrap();
    assert!(saves());
    lab.manager.set_proxy("t1", None).unwrap();
    assert!(matches!(lab.manager.save_traffic("t1", true), Err(CoreError::NoProxy)));
}

#[test]
fn a_state_from_before_the_proxy_never_wakes_up() {
    // Closed by its window: the state is saved, but its files are not written.
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().alive.borrow_mut().clear();
    lab.manager.engine().saved_at.set(u64::MAX);
    lab.manager.set_proxy("t1", proxied(true)).unwrap();
    lab.manager.engine().launches.borrow_mut().clear();
    lab.manager.renew("t1", &quiet).unwrap();
    let launches = lab.manager.engine().launches.borrow().clone();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].cold && launches[0].way == Way::Proxy);
}

#[test]
fn a_proxy_that_changes_its_address_is_told_about() {
    let lab = ready_lab();
    lab.manager.set_proxy("t1", proxied(true)).unwrap();
    *lab.manager.engine().exit.borrow_mut() = Some(Exit { changing: true, ..berlin() });
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(started.warnings.iter().any(|text| text.contains("203.0.113.7")));
    assert!(!format!("{:?}", lab.manager.settings("t1").unwrap()).contains("secret"));
}

#[test]
fn a_phone_stays_turned_however_it_moves() {
    let lab = ready_lab();
    let roll = |change: &Change| match change {
        // Not even a phone at rest is quite still.
        Change::Posture(posture) => (posture.roll * 10.0).round() / 10.0,
        other => panic!("{other:?}"),
    };
    assert!(!lab.manager.set_turn("t1", Turn::Landscape).unwrap());
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert_eq!(roll(&lab.manager.engine().changes.borrow()[1]), 90.0);
    assert!(lab.manager.set_motion("t1", Motion::Hand).unwrap());
    assert!((80.0..100.0).contains(&roll(lab.manager.engine().changes.borrow().last().unwrap())));
    lab.manager.set_motion("t1", Motion::Still).unwrap();
    assert!(lab.manager.set_turn("t1", Turn::Portrait).unwrap());
    assert_eq!(roll(lab.manager.engine().changes.borrow().last().unwrap()), 0.0);
}

#[test]
fn screen_and_input_need_a_running_phone() {
    let lab = ready_lab();
    let key = Input::Key("GoHome".into());
    assert!(matches!(lab.manager.input("t1", &key), Err(CoreError::NotRunning(_))));
    assert!(matches!(lab.manager.screenshot("t1", 0), Err(CoreError::NotRunning(_))));
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.input("t1", &key).unwrap();
    assert_eq!(*lab.manager.engine().inputs.borrow(), [key]);
    assert!(lab.manager.screenshot("t1", 0).unwrap().starts_with(b"\x89PNG"));
}

#[test]
fn the_picture_is_turned_even_on_a_still_screen() {
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    let mut seen = Vec::new();
    let mut look = |frame: Option<Frame>| {
        let Some(frame) = frame else { return true };
        seen.push((frame.width, frame.height, frame.rotation));
        lab.manager.set_turn("t1", Turn::ReverseLandscape).unwrap();
        seen.len() < 2
    };
    lab.manager.watch("t1", 4, &mut look).unwrap();
    assert_eq!(seen, [(4, 1, 0), (1, 4, 3)]);
}

#[test]
fn a_running_phone_is_asked_only_once_whether_it_booted() {
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.list().unwrap();
    let asked = lab.manager.engine().boot_questions.get();
    let phones = lab.manager.list().unwrap();
    assert!(matches!(phones[0].state, State::Running { .. }));
    assert_eq!((phones[0].width, phones[0].height), (1080, 2400));
    assert_eq!(lab.manager.engine().boot_questions.get(), asked);
}

#[test]
fn a_cold_start_waits_for_the_network() {
    let lab = ready_lab();
    lab.manager.start("t1", Start { cold: true, ..HEADLESS }, &quiet).unwrap();
    let wifi = Change::Network(Network::Wifi);
    assert_eq!(lab.manager.engine().changes.borrow().last(), Some(&wifi));
    assert_eq!(lab.manager.settings("t1").unwrap().network, None);
    lab.manager.stop("t1", &quiet).unwrap();
    lab.manager.engine().changes.borrow_mut().clear();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(!lab.manager.engine().changes.borrow().contains(&wifi));
}

#[test]
fn a_cutout_android_forgets_is_restored_at_every_start() {
    let lab = lab();
    let mut new = pixel(17);
    new.profile.screen.emulation = None;
    new.profile.screen.cutout = Some("M 0,0 h -40 v 80 h 80 v -80 Z @left".into());
    lab.manager.create("t1", &new, &quiet).unwrap();
    for start in [HEADLESS, Start { cold: true, ..HEADLESS }] {
        lab.manager.engine().changes.borrow_mut().clear();
        lab.manager.start("t1", start, &quiet).unwrap();
        let changes = lab.manager.engine().changes.borrow().clone();
        assert!(matches!(&changes[0], Change::Look(l) if l.cutout.is_some()), "{changes:?}");
        lab.manager.stop("t1", &quiet).unwrap();
    }
}

#[test]
fn a_phone_from_an_older_version_learns_its_hardware_when_it_becomes_another() {
    let known = |lab: &Lab| {
        let text = fs::read_to_string(lab.root.join("data/phones/t1/phone.json")).unwrap();
        let record: serde_json::Value = serde_json::from_str(&text).unwrap();
        let profile = &record["profile"];
        let capacity = profile["battery"]["capacity_mah"].as_u64();
        (profile["sensors"].as_array().unwrap().len(), capacity)
    };
    for erase in [false, true] {
        let lab = lab();
        let mut old = pixel(17);
        (old.profile.sensors, old.profile.battery) = (Vec::new(), None);
        lab.manager.create("t1", &old, &quiet).unwrap();
        assert_eq!(known(&lab), (0, None));
        if erase { lab.manager.reset("t1", &quiet) } else { lab.manager.renew("t1", &quiet) }
            .unwrap();
        let (sensors, capacity) = known(&lab);
        assert!(sensors > 5 && capacity.is_some(), "{sensors} {capacity:?}");
    }
}

#[test]
fn every_start_names_the_graphics_card_and_mends_the_engine() {
    let lab = lab();
    let mut old = pixel(17);
    let gpu = old.profile.gpu.take().unwrap();
    lab.manager.engine().adapters.borrow_mut().clear();
    lab.manager.create("t1", &old, &quiet).unwrap();
    for cold in [false, true] {
        lab.manager.engine().changes.borrow_mut().clear();
        lab.manager.start("t1", Start { cold, ..HEADLESS }, &quiet).unwrap();
        let changes = lab.manager.engine().changes.borrow().clone();
        // Phones made before profiles had one get it, too.
        let named = |c: &Change| matches!(c, Change::Gpu(g) if g.renderer == gpu.renderer);
        assert!(changes.iter().any(named) && changes.contains(&Change::Mend), "{changes:?}");
        lab.manager.stop("t1", &quiet).unwrap();
    }
}

#[test]
fn a_stopped_phone_remembers_changes_for_later() {
    let lab = ready_lab();
    assert!(!lab.manager.change("t1", Change::Timezone("Europe/Kyiv".into())).unwrap());
    assert!(lab.manager.engine().changes.borrow().is_empty());
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    let launches = lab.manager.engine().launches.borrow();
    assert_eq!(launches.last().unwrap().timezone.as_deref(), Some("Europe/Kyiv"));
}

#[test]
fn a_refused_change_is_not_remembered() {
    let lab = ready_lab();
    let too_much = Change::Battery(Battery { level: 101, charging: false });
    assert!(lab.manager.change("t1", too_much).is_err());
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().refuses.set(true);
    assert!(lab.manager.change("t1", Change::Battery(BATTERY)).is_err());
    assert_eq!(lab.manager.settings("t1").unwrap().battery, None);
}

#[test]
fn a_phone_that_refuses_a_setting_still_starts() {
    let lab = ready_lab();
    lab.manager.engine().refuses.set(true);
    let started = lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    assert!(started.warnings.contains(&"no".to_string()));
}

#[test]
fn reset_returns_to_the_state_of_the_profile() {
    let lab = ready_lab();
    lab.manager.change("t1", Change::Place(kyiv())).unwrap();
    lab.manager.reset("t1", &quiet).unwrap();
    assert_eq!(lab.manager.settings("t1").unwrap().place, None);
}

#[test]
fn camera_pictures_are_copied_and_replaced() {
    let lab = ready_lab();
    let original = lab.root.join("photo.PNG");
    fs::write(&original, "one").unwrap();
    lab.manager.change("t1", Change::Picture(Some(original.clone()))).unwrap();
    let first = lab.manager.settings("t1").unwrap().picture.unwrap();
    assert_ne!(first, original);
    std::thread::sleep(Duration::from_millis(3));
    fs::write(&original, "two").unwrap();
    lab.manager.change("t1", Change::Picture(Some(original.clone()))).unwrap();
    let second = lab.manager.settings("t1").unwrap().picture.unwrap();
    assert_eq!(fs::read_to_string(&second).unwrap(), "two");
    assert!(first != second && !first.exists());
    let missing = Change::Picture(Some(lab.root.join("none.png")));
    assert!(matches!(lab.manager.change("t1", missing), Err(CoreError::File { .. })));
}

#[test]
fn a_phone_left_running_by_a_broken_creation_can_be_removed() {
    for reset in [false, true] {
        let lab = lab();
        lab.manager.engine().survives_kill.set(true);
        lab.manager.engine().boots.set(false);
        assert!(lab.manager.create("t1", &pixel(17), &quiet).is_err());
        lab.manager.engine().survives_kill.set(false);
        lab.manager.engine().boots.set(true);
        assert_eq!(lab.manager.list().unwrap()[0].state, State::Unready);
        assert_eq!(lab.manager.engine().alive.borrow().len(), 1);
        if reset {
            lab.manager.reset("t1", &quiet).unwrap();
            assert_eq!(lab.manager.list().unwrap()[0].state, State::Stopped);
        } else {
            lab.manager.delete("t1").unwrap();
            assert!(lab.manager.list().unwrap().is_empty());
        }
        assert!(lab.manager.engine().alive.borrow().is_empty());
    }
}

#[test]
fn creation_tells_what_the_phone_refused() {
    let lab = lab();
    lab.manager.engine().refuses_settings.set(true);
    assert_eq!(lab.manager.create("t1", &pixel(17), &quiet).unwrap()[0], "no settings");
    assert_eq!(lab.manager.reset("t1", &quiet).unwrap()[0], "no settings");
}

#[test]
fn a_phone_being_started_is_not_asked_by_the_list() {
    let lab = ready_lab();
    lab.manager.engine().boots.set(false);
    lab.manager.engine().survives_kill.set(true);
    assert!(lab.manager.start("t1", HEADLESS, &quiet).is_err());
    let asked = lab.manager.engine().boot_questions.get();
    assert!(matches!(lab.manager.list().unwrap()[0].state, State::Starting { .. }));
    assert_eq!(lab.manager.engine().boot_questions.get(), asked);
}

#[test]
fn a_player_leaves_the_phone_lying_still() {
    let lab = fixed_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.set_motion("t1", Motion::Still).unwrap();
    let pitch = |change: &Change| match change {
        Change::Posture(posture) => posture.pitch,
        other => panic!("{other:?}"),
    };
    let still = pitch(lab.manager.engine().changes.borrow().last().unwrap());
    let lies = |change: &Change| (pitch(change) - still).abs() < 0.1;
    lab.manager.set_motion("t1", Motion::Hand).unwrap();
    lab.manager.engine().stills_after.set(20);
    lab.manager.engine().dies_after.set(22);
    lab.manager.play("t1").unwrap();
    let changes = lab.manager.engine().changes.borrow();
    assert!(!lies(&changes[19]) && lies(&changes[20]) && lies(&changes[21]));
    assert_ne!(changes[20], changes[21], "no real phone is quite still");
}

#[test]
fn a_held_phone_is_moved_until_it_stops() {
    let lab = fixed_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.set_motion("t1", Motion::Hand).unwrap();
    lab.manager.engine().changes.borrow_mut().clear();
    lab.manager.engine().dies_after.set(20);
    lab.manager.play("t1").unwrap();
    let changes = lab.manager.engine().changes.borrow();
    assert_eq!(changes.len(), 20);
    assert!(changes.iter().all(|c| matches!(c, Change::Posture(_))) && changes[0] != changes[19]);
}

/// The engine never ends if somebody tells it something while it closes.
#[test]
fn nobody_moves_a_phone_that_is_closing() {
    let lab = fixed_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.stop("t1", &quiet).unwrap();
    assert!(lab.manager.engine().closed_apart.get());

    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().apart.borrow_mut().clear();
    lab.manager.engine().changes.borrow_mut().clear();
    lab.manager.engine().dies_after.set(3);
    lab.manager.play("t1").unwrap();
    assert_eq!(*lab.manager.engine().apart.borrow(), [true; 3]);
}

#[test]
fn nobody_touches_a_phone_that_is_closing() {
    let lab = ready_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    let key = Input::Key("Home".into());
    let (one, two) = [(); 2].map(|()| lock_file(&lab)).into();
    // Several may tell it something at once.
    one.lock_shared().unwrap();
    lab.manager.input("t1", &key).unwrap();
    one.unlock().unwrap();
    two.lock().unwrap();
    assert!(matches!(lab.manager.input("t1", &key), Err(CoreError::NotRunning(_))));
    assert_eq!(lab.manager.engine().inputs.borrow().len(), 1);
}

fn lock_file(lab: &Lab) -> fs::File {
    let path = lab.manager.engine().data.join("phones/t1.send.lock");
    fs::File::options().create(true).truncate(false).write(true).open(path).unwrap()
}

/// One refusal at the end of a route must not end all movement of the phone.
#[test]
fn a_player_goes_on_after_a_refusal() {
    let lab = fixed_lab();
    let engine = lab.manager.engine();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    let gpx = r#"<gpx><trkpt lat="50.0" lon="30.0"/><trkpt lat="50.0001" lon="30.0"/></gpx>"#;
    lab.manager.set_route("t1", &Route::from_gpx(gpx, Some(300.0), false).unwrap()).unwrap();
    engine.changes.borrow_mut().clear();
    engine.refuses_places.set(3);
    engine.dies_at_rest.set(true);
    lab.manager.play("t1").unwrap();
    assert_eq!(engine.refuses_places.get(), 0);
    let Settings { place, on_route, .. } = lab.manager.settings("t1").unwrap();
    assert_eq!((place.unwrap().latitude, on_route), (50.0001, false));
}

#[test]
fn a_route_is_followed_to_its_end() {
    let lab = fixed_lab();
    lab.manager.start("t1", HEADLESS, &quiet).unwrap();
    lab.manager.engine().changes.borrow_mut().clear();
    // 11 m at 300 km/h take 133 ms.
    let gpx = r#"<gpx><trkpt lat="50.0" lon="30.0"/><trkpt lat="50.0001" lon="30.0"/></gpx>"#;
    let route = Route::from_gpx(gpx, Some(300.0), false).unwrap();
    lab.manager.set_route("t1", &route).unwrap();
    lab.manager.engine().dies_at_rest.set(true);
    lab.manager.play("t1").unwrap();
    let Settings { place, on_route, .. } = lab.manager.settings("t1").unwrap();
    assert_eq!((place.unwrap().latitude, on_route), (50.0001, false));
    let changes = lab.manager.engine().changes.borrow();
    let places = changes.iter().filter_map(|c| match c {
        Change::Place(place) => Some(place.latitude),
        _ => None,
    });
    assert!(changes.len() > 3 && places.is_sorted(), "{changes:?}");
}

fn identity(lab: &Lab, name: &str) -> Identity {
    let phones = lab.manager.list().unwrap();
    phones.into_iter().find(|phone| phone.name == name).unwrap().identity.unwrap()
}

#[test]
fn every_phone_has_identifiers_of_its_own() {
    let lab = lab();
    for name in ["a", "b"] {
        lab.manager.create(name, &pixel(17), &quiet).unwrap();
    }
    let (a, b) = (identity(&lab, "a"), identity(&lab, "b"));
    assert!(a.serial != b.serial && a.iccid != b.iccid, "{a:?} {b:?}");
    assert!(a.subscriber != b.subscriber && a.number != b.number, "{a:?} {b:?}");
    // Nobody can have a number that begins like this.
    assert!(a.number.starts_with("+1555") && a.number.len() == 12, "{a:?}");
    assert!(a.iccid.starts_with("89") && a.iccid.len() == 19, "{a:?}");
    let check: u32 = a.iccid.bytes().rev().enumerate().fold(0, |sum, (at, digit)| {
        let value = u32::from(digit - b'0') * if at % 2 == 1 { 2 } else { 1 };
        sum + value / 10 + value % 10
    });
    assert_eq!(check % 10, 0, "the last digit of a card number checks the others");

    let engine = lab.manager.engine();
    let card = engine.cards.borrow()["a"].clone();
    assert_eq!((card.iccid, card.subscriber), (Some(a.iccid.clone()), Some(a.subscriber.clone())));
    assert_eq!((card.number, card.operator), (Some(a.number.clone()), None));
    lab.manager.start("a", HEADLESS, &quiet).unwrap();
    assert_eq!(engine.launches.borrow().last().unwrap().serial, Some(a.serial.clone()));
    lab.manager.stop("a", &quiet).unwrap();
    lab.manager.reset("a", &quiet).unwrap();
    assert_ne!(identity(&lab, "a").serial, a.serial, "an erased phone is another phone");
}

#[test]
fn the_number_of_the_profile_is_respected() {
    let lab = lab();
    let mut new = pixel(17);
    new.profile = Profile::parse(&format!(
        "{}\n[sim]\noperator = \"Kyivstar\"\nnumeric = \"25503\"\nnumber = \"+380441234567\"\n",
        include_str!("../../../profiles/pixel8.toml")
    ))
    .unwrap();
    lab.manager.create("a", &new, &quiet).unwrap();
    assert_eq!(identity(&lab, "a").number, "+380441234567");
    let card = lab.manager.engine().cards.borrow()["a"].clone();
    assert_eq!(card.operator.unwrap().numeric, "25503");
}

#[test]
fn a_number_given_at_creation_stays() {
    let lab = lab();
    let mut new = pixel(17);
    new.profile = new.profile.with_number("+380671234567").unwrap();
    lab.manager.create("a", &new, &quiet).unwrap();
    assert_eq!(identity(&lab, "a").number, "+380671234567");
    let before = identity(&lab, "a").serial;
    lab.manager.reset("a", &quiet).unwrap();
    assert_eq!(identity(&lab, "a").number, "+380671234567");
    assert_ne!(identity(&lab, "a").serial, before);
}

#[test]
fn a_copy_becomes_a_phone_of_its_own() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    lab.manager.set_turn("a", Turn::Landscape).unwrap();
    let engine = lab.manager.engine();
    engine.changes.borrow_mut().clear();
    let first_word = Cell::new(false);
    let watched = |_: &str| {
        // The original is only needed until its files are copied.
        if !first_word.replace(true) {
            lab.manager.start("a", HEADLESS, &quiet).unwrap();
            lab.manager.stop("a", &quiet).unwrap();
        }
    };
    assert!(lab.manager.copy("a", "b", false, &watched).unwrap().is_empty());
    assert!(first_word.get());
    let (a, b) = (identity(&lab, "a"), identity(&lab, "b"));
    assert!(a.serial != b.serial && a.number != b.number, "{a:?} {b:?}");
    let last = engine.launches.borrow().last().unwrap().clone();
    assert!(last.name == "b" && last.cold && last.headless && last.serial == Some(b.serial));
    let renewed = |change: &Change| matches!(change, Change::Renew(_));
    let changes = engine.changes.borrow();
    let at = changes.iter().position(renewed).expect("Android has to forget the old ones");
    assert!(changes[at..].contains(&Change::Network(Network::Wifi)), "and to connect again");
    let phones = lab.manager.list().unwrap();
    assert_eq!((&phones[1].state, phones[1].settings.turn), (&State::Stopped, Turn::Landscape));
    drop(changes);
    lab.manager.start("b", HEADLESS, &quiet).unwrap();
    assert!(!engine.launches.borrow().last().unwrap().cold);
}

#[test]
fn a_copy_that_could_not_be_told_apart_is_not_kept() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    let engine = lab.manager.engine();
    engine.refuses_renewal.set(true);
    let error = lab.manager.copy("a", "b", false, &quiet).unwrap_err();
    assert!(error.to_string().contains("no renewal"), "{error}");
    assert_eq!(lab.manager.list().unwrap().len(), 1);
    assert!(engine.alive.borrow().is_empty(), "nothing may go on running");
}

#[test]
fn a_phone_made_before_can_get_identifiers_and_keeps_its_data() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    let file = lab.root.join("data/phones/a/phone.json");
    let mut record: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    record.as_object_mut().unwrap().remove("identity");
    fs::write(&file, record.to_string()).unwrap();
    assert_eq!(lab.manager.list().unwrap()[0].identity, None);
    lab.manager.start("a", HEADLESS, &quiet).unwrap();
    let engine = lab.manager.engine();
    assert_eq!(engine.launches.borrow().last().unwrap().serial, None);
    assert!(matches!(lab.manager.renew("a", &quiet), Err(CoreError::AlreadyRunning { .. })));
    lab.manager.stop("a", &quiet).unwrap();
    assert!(matches!(lab.manager.renew("ghost", &quiet), Err(CoreError::Unknown(_))));

    let data = lab.root.join("data/phones/a/avd/a.avd/userdata");
    fs::write(&data, "mine").unwrap();
    lab.manager.renew("a", &quiet).unwrap();
    let first = identity(&lab, "a");
    assert_eq!(engine.launches.borrow().last().unwrap().serial, Some(first.serial.clone()));
    assert_eq!(fs::read_to_string(&data).unwrap(), "mine");
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Stopped);

    // Refused before anything has changed inside: all is as it was.
    engine.ram_mb.set(100);
    assert!(matches!(lab.manager.renew("a", &quiet), Err(CoreError::LowRam { .. })));
    engine.ram_mb.set(20_000);
    engine.disk_mb.set(11_000);
    assert!(matches!(lab.manager.renew("a", &quiet), Err(CoreError::LowDisk { .. })));
    engine.disk_mb.set(80_000);
    assert_eq!(identity(&lab, "a"), first);
    assert_eq!(engine.cards.borrow()["a"].iccid, Some(first.iccid));
    assert!(lab.manager.start("a", HEADLESS, &quiet).unwrap().warnings.is_empty());
    lab.manager.stop("a", &quiet).unwrap();
}

/// Its disk may have new identifiers already, so nothing brings the old ones back.
#[test]
fn a_renewal_that_broke_off_is_told_until_it_is_done_again() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    let engine = lab.manager.engine();
    let data = lab.root.join("data/phones/a/avd/a.avd/userdata");
    fs::write(&data, "mine").unwrap();
    let unfinished = || {
        assert!(engine.alive.borrow().is_empty(), "nothing may go on running");
        let warnings = lab.manager.start("a", HEADLESS, &quiet).unwrap().warnings;
        lab.manager.stop("a", &quiet).unwrap();
        warnings.iter().any(|warning| warning.contains("litedroid renew a"))
    };
    assert!(!unfinished());
    for broken in [&engine.refuses_renewal, &engine.dies_while_settling, &engine.dies_on_launch] {
        let before = identity(&lab, "a");
        broken.set(true);
        lab.manager.renew("a", &quiet).unwrap_err();
        broken.set(false);
        assert_ne!(identity(&lab, "a"), before);
        assert!(unfinished() && unfinished());
        lab.manager.renew("a", &quiet).unwrap();
        assert!(!unfinished());
    }

    // litedroid itself was closed in the middle.
    let cut = |text: &str| assert!(!text.contains("calm down"), "closed");
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lab.manager.renew("a", &cut)));
    result.unwrap_err();
    lab.manager.stop("a", &quiet).unwrap();
    assert!(unfinished());
    // An exact copy is no better than the original, another phone is.
    lab.manager.copy("a", "twin", true, &quiet).unwrap();
    lab.manager.copy("a", "other", false, &quiet).unwrap();
    assert!(lab.manager.start("twin", HEADLESS, &quiet).unwrap().warnings.len() == 1);
    assert!(lab.manager.start("other", HEADLESS, &quiet).unwrap().warnings.is_empty());
    engine.alive.borrow_mut().clear();
    lab.manager.reset("a", &quiet).unwrap();
    assert!(!unfinished());
    assert_eq!(fs::read_dir(data.parent().unwrap()).unwrap().count(), 0, "a reset erases");
}

/// What Android has not written to the disk is only in the saved state, and
/// a cold start would lose it.
#[test]
fn a_phone_closed_by_somebody_else_first_writes_everything_down() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    let engine = lab.manager.engine();
    let started = |from: usize| -> Vec<(String, bool)> {
        let launches = engine.launches.borrow();
        launches[from..].iter().map(|launch| (launch.name.clone(), launch.cold)).collect()
    };
    let word = |name: &str, cold| (name.to_string(), cold);
    lab.manager.start("a", HEADLESS, &quiet).unwrap();
    engine.alive.borrow_mut().clear();
    engine.saved_at.set(u64::MAX);
    assert_eq!(lab.manager.list().unwrap()[0].state, State::Exited);
    let before = engine.launches.borrow().len();
    lab.manager.copy("a", "b", false, &quiet).unwrap();
    assert_eq!(started(before), [word("b", false), word("b", true)]);
    let serial = engine.launches.borrow().last().unwrap().serial.clone();
    assert_eq!(serial, Some(identity(&lab, "b").serial));
    lab.manager.renew("a", &quiet).unwrap();
    assert_eq!(started(before + 2), [word("a", false), word("a", true)]);
    let serial = engine.launches.borrow().last().unwrap().serial.clone();
    assert_eq!(serial, Some(identity(&lab, "a").serial));
    // Closed properly this time.
    lab.manager.renew("a", &quiet).unwrap();
    assert_eq!(started(before + 4), [word("a", true)]);
}

#[test]
fn a_version_the_phone_never_had_is_only_worth_a_word() {
    let lab = lab();
    let mut old = pixel(17);
    old.profile.device.android = vec![14, 15];
    let warnings = lab.manager.create("a", &old, &quiet).unwrap();
    assert!(warnings.len() == 1 && warnings[0].contains("never had Android 17"), "{warnings:?}");
}

#[test]
fn own_profiles_stand_next_to_the_builtin_ones() {
    let lab = lab();
    let shelf = lab.manager.shelf();
    let count = shelf.list().unwrap().len();
    assert_eq!(count, builtin().len());
    let text = include_str!("../../../profiles/pixel8.toml");
    assert!(matches!(shelf.keep(text), Err(CoreError::BuiltinProfile(_))));
    let mine = text.replace("id = \"pixel8\"", "id = \"my-phone\"");
    assert_eq!(shelf.keep(&mine).unwrap().device.id, "my-phone");
    shelf.keep(&mine.replace("\"Pixel 8\"", "\"Pixel X\"")).unwrap();
    let known = shelf.list().unwrap();
    assert_eq!(known.len(), count + 1, "the same id is replaced");
    let last = known.last().unwrap();
    assert!(last.own && last.profile.device.model == "Pixel X" && !known[0].own);
    assert!(shelf.text("my-phone").unwrap().contains("# Cutout"), "remarks are kept");
    assert!(shelf.text("pixel8").unwrap().contains("shiba"));
    assert_eq!(shelf.find("my-phone").unwrap().device.model, "Pixel X");

    fs::write(lab.root.join("data/profiles/broken.toml"), "?").unwrap();
    assert_eq!(shelf.list().unwrap().len(), count + 1, "one bad file does not hide the others");
    assert!(matches!(shelf.find("broken"), Err(CoreError::Profile(_))));
    assert!(matches!(shelf.keep("?"), Err(CoreError::Profile(_))));
    for bad in ["con", &"a".repeat(65)] {
        let text = mine.replace("my-phone", bad);
        assert!(matches!(shelf.keep(&text), Err(CoreError::BadProfileId(_))), "{bad}");
    }

    assert!(matches!(shelf.remove("pixel8"), Err(CoreError::BuiltinProfile(_))));
    for unknown in ["ghost", "../phones/a", ""] {
        assert!(matches!(shelf.remove(unknown), Err(CoreError::UnknownProfile(_))), "{unknown}");
        assert!(matches!(shelf.find(unknown), Err(CoreError::UnknownProfile(_))), "{unknown}");
    }
    shelf.remove("my-phone").unwrap();
    shelf.remove("broken").unwrap();
    assert_eq!(shelf.list().unwrap().len(), count);
}

#[test]
fn a_real_phone_is_read_only_when_it_agrees() {
    let lab = lab();
    let engine = lab.manager.engine();
    let device = |state| Device { serial: "REAL1".into(), model: "X".into(), state };
    assert!(matches!(lab.manager.collect("REAL1"), Err(CoreError::UnknownDevice(_))));
    *engine.devices.borrow_mut() = vec![device(Attached::Unauthorized)];
    let error = lab.manager.collect("REAL1").unwrap_err();
    assert!(error.to_string().contains("allow USB debugging"), "{error}");
    *engine.devices.borrow_mut() = vec![device(Attached::Ready)];
    let answers = "ro.product.manufacturer=Google\nro.product.brand=google\n\
        ro.product.model=Pixel 8\nro.product.name=shiba\nro.product.device=shiba\n\
        ro.build.version.sdk=36\nPhysical size: 1080x2400\nPhysical density: 420\n";
    *engine.answers.borrow_mut() = answers.into();
    let profile = lab.manager.collect("REAL1").unwrap();
    assert_eq!(
        (profile.device.id.as_str(), &profile.device.android[..]),
        ("google-pixel-8", &[16][..])
    );
    assert_eq!(lab.manager.shelf().find("google-pixel-8").unwrap(), profile);

    // A model that litedroid brings along does not stand in the way.
    *engine.answers.borrow_mut() =
        answers.replace("=google", "=pixel8").replace("Pixel 8", "Pixel8");
    assert_eq!(lab.manager.collect("REAL1").unwrap().device.id, "pixel8-own");

    // Another model under the same name gets a place of its own.
    let renamed = |model: &str| {
        let shop = "ro.product.marketname=Note 15\nro.product.model=";
        *engine.answers.borrow_mut() =
            answers.replace("ro.product.model=Pixel 8", &format!("{shop}{model}"));
        lab.manager.collect("REAL1").unwrap().device.id
    };
    assert_eq!(renamed("25098RA98G"), "google-note-15");
    assert_eq!(renamed("25098RA98I"), "google-note-15-25098ra98i");
    assert_eq!(renamed("25098RA98G"), "google-note-15", "the same model is read again");
    assert_eq!(renamed("25098RA98I"), "google-note-15-25098ra98i");
}

/// What Chek VM says about a phone, as far as litedroid needs it.
fn report(model: &str, device: &str) -> String {
    let fact =
        |(id, value): (&str, serde_json::Value)| serde_json::json!({ "id": id, "value": value });
    let signals: Vec<_> = [
        ("build_identity.brand", "google".into()),
        ("build_identity.manufacturer", "Google".into()),
        ("build_identity.model", model.into()),
        ("build_identity.product", device.into()),
        ("build_identity.device", device.into()),
        ("build_identity.sdk_int", 37.into()),
        ("display.size", "1080x2400".into()),
        ("display.density", serde_json::json!({ "dpi": 420, "xdpi": 428.6, "ydpi": 427.4 })),
        (
            "sensors.list",
            serde_json::json!([{ "type": 1, "name": "A1", "vendor": "STM", "maxRange": 78.5,
                "resolution": 0.5, "minDelay": 8000 }]),
        ),
    ]
    .into_iter()
    .map(fact)
    .collect();
    serde_json::json!({ "schemaVersion": 1, "signals": signals }).to_string()
}

#[test]
fn a_report_of_an_app_adds_a_model_or_completes_one() {
    let lab = lab();
    let manager = &lab.manager;
    let added = manager.add_profile(&report("GX1", "gx")).unwrap();
    assert_eq!((&*added.device.id, added.screen.dpi), ("google-gx1", Some(428)));
    assert_eq!(manager.shelf().find("google-gx1").unwrap(), added);

    // Read with a cable: the same sensor without its numbers, but more about the screen.
    let engine = manager.engine();
    let ready = Device { serial: "REAL1".into(), model: "X".into(), state: Attached::Ready };
    *engine.devices.borrow_mut() = vec![ready];
    *engine.answers.borrow_mut() = "ro.product.manufacturer=Google\nro.product.brand=google\n\
        ro.product.model=GX2\nro.product.name=gx2\nro.product.device=gx2\n\
        ro.product.marketname=Shop\nro.build.version.sdk=37\nPhysical size: 1080x2400\n\
        Physical density: 420\nposition=TopLeft, radius=99\n\
        0x01) A1 | STM | ver: 1 | type: android.sensor.accelerometer(1) | perm: n/a\n"
        .into();
    let read = manager.collect("REAL1").unwrap();
    assert_eq!((&*read.device.id, read.sensors[0].range), ("google-shop", None));
    let count = manager.shelf().list().unwrap().len();
    let done = manager.add_profile(&report("GX2", "gx2")).unwrap();
    assert_eq!((&*done.device.id, done.screen.corner_radius), ("google-shop", Some(99)));
    assert_eq!((done.screen.dpi, done.sensors[0].range), (Some(428), Some(78.5)));
    assert_eq!(manager.shelf().list().unwrap().len(), count, "it is the same model");
    // Reading it with the cable again does not lose what only the app knew.
    assert_eq!(manager.collect("REAL1").unwrap(), done);

    // A model that litedroid brings along stays as it is; one's own is made from it.
    let own = manager.add_profile(&report("Pixel 8", "shiba")).unwrap();
    assert_eq!((&*own.device.id, own.device.android.len()), ("pixel8-own", 4));
    assert_eq!(manager.add_profile(&report("Pixel 8", "shiba")).unwrap(), own);

    let text = include_str!("../../../profiles/pixel8.toml").replace("\"pixel8\"", "\"mine\"");
    assert_eq!(manager.add_profile(&text).unwrap().device.id, "mine");
    assert!(matches!(manager.add_profile("{}"), Err(CoreError::Profile(_))));
}

/// The engine's own child holds the disks a moment longer than the engine.
#[test]
fn files_still_in_use_are_deleted_a_moment_later() {
    let lab = lab();
    lab.manager.create("a", &pixel(17), &quiet).unwrap();
    let disk = lab.root.join("data/phones/a/avd/a.avd/disk");
    fs::write(&disk, "").unwrap();
    // 0: nobody else may even delete it.
    let held = fs::File::options().read(true).share_mode(0).open(&disk).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(held);
    });
    lab.manager.delete("a").unwrap();
    release.join().unwrap();
    assert!(!lab.root.join("data/phones/a").exists());
}
