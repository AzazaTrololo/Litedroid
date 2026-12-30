//! Phones on disk: `<data>/phones/<name>/`.

use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use litedroid_engine::{ProcessRef, Way, remove_folder};
use litedroid_profiles::Profile;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{CoreError, Identity, Route, Settings};

/// Device names Windows does not allow as folders.
pub fn reserved(name: &str) -> bool {
    let numbered = name.strip_prefix("com").or_else(|| name.strip_prefix("lpt"));
    matches!(name, "con" | "prn" | "aux" | "nul")
        || numbered.is_some_and(|n| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub android: u32,
    pub ram_mb: u32,
    #[serde(default = "two")]
    pub cores: u32,
    /// False until the first boot is done and its state is saved.
    #[serde(default = "yes")]
    pub ready: bool,
    /// The phone is on its way to the identity below, and may have parts of
    /// the one before.
    #[serde(default)]
    pub renewing: bool,
    /// The saved state must not be resumed: a request to the disk hung when it
    /// was saved, and would hang in it forever.
    #[serde(default)]
    pub unfit: bool,
    /// Where the phone was last seen, so that scripts find it there again.
    pub port: Option<u16>,
    /// Phones made by older versions have none and share theirs.
    #[serde(default)]
    pub identity: Option<Identity>,
    /// The network the phone had when its state was saved.
    #[serde(default, rename = "adapter")]
    pub way: Way,
    /// The engine that saved its state, one of `Engine::builds`. No other one
    /// can go on with it.
    #[serde(default)]
    pub build: Option<u32>,
    /// The size its storage is sold with, if its disk was made for that.
    #[serde(default)]
    pub storage_gb: Option<u32>,
    pub profile: Profile,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Run {
    pub process: ProcessRef,
    pub port: u16,
    /// Seconds since 1970.
    #[serde(default)]
    pub started: u64,
    #[serde(default, rename = "adapter")]
    pub way: Way,
    #[serde(default)]
    pub build: Option<u32>,
    /// `Settings::network_print` it was started with.
    #[serde(default)]
    pub network: Option<u64>,
}

impl Run {
    /// Of a phone that was on when the computer lost power, and took what was
    /// just written about it. No process is like this one.
    fn lost() -> Self {
        let process = ProcessRef { pid: 0, created: 0 };
        let (way, build) = (Way::Engine, None);
        Self { process, port: 0, started: u64::MAX, way, build, network: None }
    }
}

fn yes() -> bool {
    true
}

/// All phones had as many before this could be chosen.
fn two() -> u32 {
    2
}

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(data: PathBuf) -> Self {
        Self { root: data.join("phones") }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn folder(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub fn avd_home(&self, name: &str) -> PathBuf {
        self.folder(name).join("avd")
    }

    pub fn ramdisk(&self, name: &str) -> PathBuf {
        self.folder(name).join("ramdisk.img")
    }

    pub fn log(&self, name: &str) -> PathBuf {
        self.folder(name).join("emulator.log")
    }

    /// Every start writes a new log, but one that went wrong is worth a look.
    pub fn keep_log(&self, name: &str) {
        let _ = fs::rename(self.log(name), self.folder(name).join("emulator-failed.log"));
    }

    /// For whatever runs on this port. Kept apart from the phones, as it is
    /// still in use for some seconds after a phone has closed.
    pub fn network(&self, port: u16) -> PathBuf {
        self.root.with_file_name("network").join(port.to_string())
    }

    fn record_path(&self, name: &str) -> PathBuf {
        self.folder(name).join("phone.json")
    }

    fn run_path(&self, name: &str) -> PathBuf {
        self.folder(name).join("run.json")
    }

    pub fn settings(&self, name: &str) -> Result<Settings, CoreError> {
        Ok(read_json(&self.folder(name).join("settings.json"))?.unwrap_or_default())
    }

    pub fn set_settings(&self, name: &str, settings: &Settings) -> Result<(), CoreError> {
        write_json(&self.folder(name).join("settings.json"), settings)
    }

    fn route_path(&self, name: &str) -> PathBuf {
        self.folder(name).join("route.json")
    }

    pub fn route(&self, name: &str) -> Result<Option<Route>, CoreError> {
        read_json(&self.route_path(name))
    }

    pub fn set_route(&self, name: &str, route: &Route) -> Result<(), CoreError> {
        write_json(&self.route_path(name), route)
    }

    /// Changes whenever a new route is saved.
    pub fn route_stamp(&self, name: &str) -> u64 {
        let changed = fs::metadata(self.route_path(name)).and_then(|m| m.modified());
        let since = changed.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        since.map_or(0, |t| t.as_millis() as u64)
    }

    /// Copy a camera picture into the phone under a name not used before.
    pub fn keep_picture(&self, name: &str, file: &Path) -> Result<PathBuf, CoreError> {
        let folder = self.folder(name).join("camera");
        fs::create_dir_all(&folder).map_err(at(&folder))?;
        let extension = file.extension().unwrap_or_default().to_ascii_lowercase();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis());
        let copy = folder.join(now.to_string()).with_extension(extension);
        fs::copy(file, &copy).map_err(at(file))?;
        Ok(copy)
    }

    pub fn drop_old_pictures(&self, name: &str, current: Option<&Path>) {
        let Ok(files) = fs::read_dir(self.folder(name).join("camera")) else { return };
        for file in files.flatten().map(|file| file.path()) {
            if Some(file.as_path()) != current {
                // The engine may still read it; the next change tries again.
                let _ = fs::remove_file(file);
            }
        }
    }

    pub fn prepare(&self) -> Result<(), CoreError> {
        fs::create_dir_all(&self.root).map_err(at(&self.root))
    }

    pub fn add(&self, name: &str, record: &Record) -> Result<(), CoreError> {
        let folder = self.folder(name);
        fs::create_dir(&folder).map_err(|source| match source.kind() {
            ErrorKind::AlreadyExists => CoreError::Exists(name.to_string()),
            _ => CoreError::File { path: folder.clone(), source },
        })?;
        self.set_record(name, record).inspect_err(|_| {
            // Without a description the folder would only block the name.
            let _ = fs::remove_dir(&folder);
        })
    }

    pub fn set_record(&self, name: &str, record: &Record) -> Result<(), CoreError> {
        write_json(&self.record_path(name), record)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.folder(name).is_dir()
    }

    pub fn record(&self, name: &str) -> Result<Record, CoreError> {
        check_name(name)?;
        read_json(&self.record_path(name))?.ok_or_else(|| CoreError::Unknown(name.to_string()))
    }

    pub fn names(&self) -> Result<Vec<String>, CoreError> {
        let entries = match fs::read_dir(&self.root) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            other => other.map_err(at(&self.root))?,
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry.map_err(at(&self.root))?.file_name().to_string_lossy().into_owned();
            if check_name(&name).is_ok() && self.exists(&name) {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn run(&self, name: &str) -> Result<Option<Run>, CoreError> {
        let run = read_json(&self.run_path(name));
        run.or_else(|error| if is_damage(&error) { Ok(Some(Run::lost())) } else { Err(error) })
    }

    pub fn set_run(&self, name: &str, run: &Run) -> Result<(), CoreError> {
        write_json(&self.run_path(name), run)
    }

    pub fn clear_run(&self, name: &str) -> Result<(), CoreError> {
        let path = self.run_path(name);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(at(&path)(e)),
            _ => Ok(()),
        }
    }

    /// Remove Android's data but keep the phone itself.
    pub fn erase(&self, name: &str) -> Result<(), CoreError> {
        let folder = self.avd_home(name);
        remove_folder(&folder).map_err(at(&folder))
    }

    pub fn remove(&self, name: &str) -> Result<(), CoreError> {
        let folder = self.folder(name);
        remove_folder(&folder).map_err(at(&folder))
    }

    /// One command at a time per phone. Held until the file is dropped,
    /// which Windows also does when the program ends in any way.
    pub fn lock_phone(&self, name: &str, limit: Duration) -> Result<File, CoreError> {
        self.lock(name, limit)?.ok_or_else(|| CoreError::Busy(name.to_string()))
    }

    /// Several may read a phone at once, while nobody changes it.
    pub fn share_phone(&self, name: &str, limit: Duration) -> Result<File, CoreError> {
        let lock = self.wait_for(name, limit, File::try_lock_shared)?;
        lock.ok_or_else(|| CoreError::Busy(name.to_string()))
    }

    /// Short lock for choosing ports and counting memory and disk space.
    pub fn lock_all(&self, limit: Duration) -> Result<File, CoreError> {
        // "_" cannot be part of a phone name.
        self.lock("_all", limit)?.ok_or_else(|| CoreError::Busy("(all phones)".to_string()))
    }

    /// One of the `places` for work that only so many programs may do at once.
    /// `wait` is called whenever all of them are taken.
    pub fn take_turn(&self, work: &str, places: usize, wait: &dyn Fn()) -> Result<File, CoreError> {
        loop {
            for place in 1..=places {
                if let Some(turn) = self.lock(&format!("_{work}-{place}"), Duration::ZERO)? {
                    return Ok(turn);
                }
            }
            wait();
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// `None` if another process already moves this phone.
    pub fn lock_player(&self, name: &str, limit: Duration) -> Result<Option<File>, CoreError> {
        self.lock(&format!("{name}.play"), limit)
    }

    /// For those who move or touch a phone, several at once. `None` while it is
    /// closing and must not be told anything.
    pub fn share_sending(&self, name: &str) -> Result<Option<File>, CoreError> {
        self.wait_for(&sending(name), Duration::ZERO, File::try_lock_shared)
    }

    /// For the one who closes a phone. `None` if somebody does not come to an end.
    pub fn lock_sending(&self, name: &str, limit: Duration) -> Result<Option<File>, CoreError> {
        self.lock(&sending(name), limit)
    }

    fn lock(&self, name: &str, limit: Duration) -> Result<Option<File>, CoreError> {
        self.wait_for(name, limit, File::try_lock)
    }

    fn wait_for(
        &self,
        name: &str,
        limit: Duration,
        lock: fn(&File) -> Result<(), TryLockError>,
    ) -> Result<Option<File>, CoreError> {
        // Next to the folders, so that a phone can be deleted while locked.
        let path = self.root.join(format!("{name}.lock"));
        let file = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(at(&path))?;
        let deadline = Instant::now() + limit;
        loop {
            match lock(&file) {
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::Error(source)) => return Err(at(&path)(source)),
                Err(TryLockError::WouldBlock) if Instant::now() >= deadline => return Ok(None),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

pub fn check_name(name: &str) -> Result<(), CoreError> {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let good = (1..=31).contains(&name.len())
        && name.chars().all(allowed)
        && !name.starts_with('-')
        && !reserved(name);
    if good { Ok(()) } else { Err(CoreError::BadName(name.to_string())) }
}

pub fn write(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    fs::write(path, bytes).map_err(at(path))
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), CoreError> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| at(path)(e.into()))?;
    replace(path, &bytes)
}

/// Replace a file in one step so a reader never sees half of it, not even after
/// the computer has lost power.
pub fn replace(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    let draft = path.with_extension("tmp");
    let written = File::create(&draft).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    written.map_err(at(&draft))?;
    fs::rename(&draft, path).map_err(at(path))
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, CoreError> {
    let mut read = fs::read(path);
    // Windows says so for a moment while another process replaces the file.
    for _ in 0..5 {
        if !read.as_ref().is_err_and(|e| e.kind() == ErrorKind::PermissionDenied) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
        read = fs::read(path);
    }
    match read {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(at(path)(e)),
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| at(path)(e.into())),
    }
}

/// The file is there, but not what should be in it.
fn is_damage(error: &CoreError) -> bool {
    let CoreError::File { source, .. } = error else { return false };
    matches!(source.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof)
}

fn sending(name: &str) -> String {
    format!("{name}.send")
}

pub fn at(path: &Path) -> impl FnOnce(io::Error) -> CoreError {
    let path = path.to_path_buf();
    move |source| CoreError::File { path, source }
}
