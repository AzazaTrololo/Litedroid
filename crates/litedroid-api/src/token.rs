//! The secret that proves a request comes from this user.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

const BYTES: usize = 32;

pub fn path(data: &Path) -> PathBuf {
    data.join("api-token")
}

/// The token of this data folder, made at its first use.
pub fn load_or_create(data: &Path) -> io::Result<String> {
    fs::create_dir_all(data)?;
    let path = path(data);
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            let mut secret = [0u8; BYTES];
            getrandom::fill(&mut secret).map_err(|e| io::Error::other(e.to_string()))?;
            let token: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
            file.write_all(token.as_bytes())?;
            Ok(token)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // Another program may be writing it at this very moment.
            for _ in 0..20 {
                let token = fs::read_to_string(&path)?.trim().to_string();
                if token.len() == BYTES * 2 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Ok(token);
                }
                thread::sleep(Duration::from_millis(25));
            }
            let problem = format!("{} is damaged; delete it to get a new token", path.display());
            Err(io::Error::new(io::ErrorKind::InvalidData, problem))
        }
        Err(error) => Err(error),
    }
}

/// Takes the same time wherever the first difference is.
pub fn same(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given.bytes().zip(token.bytes()).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}
