//! An engine of our own, next to the one of the Android SDK.
//!
//! In emulator 37.3.10 every opened app leaves hidden windows of the graphics
//! driver behind, and after a quarter of an hour of work a phone opens apps
//! twice as slowly. Google has corrected this in 37.4.5, which is only a preview
//! yet. The SDK stays as it is: other programs use its engine as well.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, process};

use ring::digest::{Context, SHA256};

use crate::files::{self, remove_folder};
use crate::{EngineError, command, win};

/// How Google counts them, and the name everybody else uses.
pub const BUILD: u32 = 17_302_827;
pub const VERSION: &str = "37.4.5";

const ADDRESS: &str = "https://dl.google.com/android/repository/emulator-windows_x64-17302827.zip";
const SHA256_SUM: &str = "a9e9711dfd631e32f88043b0b4f9df11daf4c091a8c0358e9363123f019a4472";
/// What the archive and the engine need together, and what stays free.
const DISK_MB: u64 = 1_600 + 10_000;
const DOWNLOAD: Duration = Duration::from_secs(60 * 60);
const UNPACK: Duration = Duration::from_secs(5 * 60);

/// The licence for previews, and the mark `sdkmanager` leaves when somebody has
/// accepted this text of it.
const LICENCE: &str = "licenses/android-sdk-preview-license";
const ACCEPTED: &str = "84831b9409646a918e30573bab4c9c91346d8abd";

/// Archives and engines that are not complete, with the process working on them.
const PART: &str = "part-";

pub fn is_licensed(sdk: &Path) -> bool {
    fs::read_to_string(sdk.join(LICENCE))
        .is_ok_and(|text| text.lines().any(|line| line.trim() == ACCEPTED))
}

pub(crate) fn is_there(engines: &Path) -> bool {
    engines.join(BUILD.to_string()).join("emulator.exe").is_file()
}

/// Fetch the engine from Google, unless it is there.
pub fn install(sdk: &Path, engines: &Path, progress: &dyn Fn(&str)) -> Result<(), EngineError> {
    if is_there(engines) {
        return Ok(());
    }
    if !is_licensed(sdk) {
        return Err(EngineError::Refused(
            "Google's licence for preview versions is not accepted yet; \
             read and accept it with `sdkmanager --licenses`"
                .into(),
        ));
    }
    clean(engines);
    let part = part(engines)?;
    let result = fetch(&part, progress).and_then(|archive| {
        progress("unpacking it");
        place(&archive, SHA256_SUM, engines)
    });
    let _ = remove_folder(&part);
    result
}

fn fetch(part: &Path, progress: &dyn Fn(&str)) -> Result<PathBuf, EngineError> {
    let free = win::free_disk_mb(part).map_err(|e| write_error(part, e))?;
    if free < DISK_MB {
        return Err(EngineError::Refused(format!(
            "not enough space on the disk: {free} MB are free, {DISK_MB} MB are needed"
        )));
    }
    progress("downloading 432 MB from Google");
    let archive = part.join("engine.zip");
    let mut curl = Command::new(system("curl.exe"));
    curl.args(["--fail", "--silent", "--show-error", "--location", "--proto", "=https"]);
    curl.args(["--retry", "3", "--output"]).arg(&archive).arg(ADDRESS);
    must(curl, DOWNLOAD, "cannot download the engine")?;
    Ok(archive)
}

/// Put the engine from an archive where phones find it.
pub fn place(archive: &Path, sum: &str, engines: &Path) -> Result<(), EngineError> {
    if sum_of(archive).map_err(|e| write_error(archive, e))? != sum {
        return Err(EngineError::Refused("the downloaded engine is damaged; try again".into()));
    }
    let part = part(engines)?;
    let result = unpack(archive, &part, &engines.join(BUILD.to_string()));
    let _ = remove_folder(&part);
    if is_there(engines) { Ok(()) } else { result }
}

fn unpack(archive: &Path, part: &Path, target: &Path) -> Result<(), EngineError> {
    let mut tar = Command::new(system("tar.exe"));
    tar.arg("-x").arg("-f").arg(archive).arg("-C").arg(part);
    must(tar, UNPACK, "cannot unpack the engine")?;
    // All at once, so that nobody ever starts half an engine.
    files::rename(&part.join("emulator"), target).map_err(|e| write_error(target, e))
}

/// Phones go on with the engine of the SDK then, each from scratch once.
pub fn remove(engines: &Path) -> Result<(), EngineError> {
    let folder = engines.join(BUILD.to_string());
    if !folder.exists() {
        return Ok(());
    }
    let part = part(engines)?;
    // Windows refuses this as long as one file in there is open.
    let moved = fs::rename(&folder, part.join("emulator"));
    let result = remove_folder(&part).map_err(|e| write_error(&part, e));
    moved.map_err(|_| {
        EngineError::Refused("the engine is in use; stop the phones first".to_string())
    })?;
    result
}

/// The SHA-256 of a file, in small letters.
pub fn sum_of(file: &Path) -> io::Result<String> {
    let (mut file, mut sum) = (File::open(file)?, Context::new(&SHA256));
    let mut bytes = vec![0; 1 << 20];
    loop {
        match file.read(&mut bytes)? {
            0 => break,
            count => sum.update(&bytes[..count]),
        }
    }
    Ok(sum.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn part(engines: &Path) -> Result<PathBuf, EngineError> {
    let mut number = 0;
    loop {
        let part = engines.join(format!("{PART}{}-{number}", process::id()));
        fs::create_dir_all(engines).map_err(|e| write_error(engines, e))?;
        match fs::create_dir(&part) {
            Ok(()) => return Ok(part),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => number += 1,
            Err(e) => return Err(write_error(&part, e)),
        }
    }
}

/// Throw away what a process that was ended has left.
fn clean(engines: &Path) {
    for entry in fs::read_dir(engines).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let owner = name.strip_prefix(PART).and_then(|rest| rest.split('-').next()?.parse().ok());
        if owner.is_some_and(|pid: u32| win::look_at(pid).is_none()) {
            let _ = remove_folder(&entry.path());
        }
    }
}

/// A program of Windows itself, not one of that name from somewhere else.
fn system(program: &str) -> PathBuf {
    let windows = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(windows).join("System32").join(program)
}

fn must(program: Command, limit: Duration, what: &str) -> Result<(), EngineError> {
    let out = command::run(program, limit)?;
    if out.code == 0 {
        return Ok(());
    }
    Err(EngineError::Refused(format!("{what}: {}", out.text.trim())))
}

fn write_error(path: &Path, source: io::Error) -> EngineError {
    EngineError::Write { path: path.to_path_buf(), source }
}
