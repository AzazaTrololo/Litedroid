//! Files the engine has just used.

use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, thread};

/// How long files may stay in use after the program that used them has ended.
const RELEASE: Duration = Duration::from_secs(5);

/// Move a file or folder. A virus scanner still reads what was written just now.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let deadline = Instant::now() + RELEASE;
    loop {
        match fs::rename(from, to) {
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
}

/// Remove a folder that may not exist. An engine that was ended by force holds
/// its files a moment longer, and half a folder would be left behind.
pub fn remove_folder(path: &Path) -> io::Result<()> {
    let deadline = Instant::now() + RELEASE;
    loop {
        match fs::remove_dir_all(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
}
