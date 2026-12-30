//! The watchman of an engine that closes.
//!
//! The engine starts one, `emulator -kill <process id> -sleep 20`, in case it
//! hangs. The watchman does not look whom it ends: when the time is over it
//! takes whoever has this id by then, be it another phone or any other program.
//! Windows gives an id to somebody else after some seconds. Both emulator
//! 37.3.10 and 37.4.5 do this.

use crate::win;

const PROGRAM: &str = "emulator.exe";

/// All watchmen among these processes, each with the process it watches.
pub(crate) fn of(all: &[(u32, u32, String)]) -> impl Iterator<Item = (u32, u32)> {
    let engines = all.iter().filter(|(_, _, program)| program.eq_ignore_ascii_case(PROGRAM));
    engines.filter_map(|(pid, ..)| Some((*pid, watched(&win::command_line(*pid)?)?)))
}

/// Send every watchman home whose engine is gone.
pub fn dismiss() {
    for (pid, watched) in of(&win::processes()) {
        let Some(created) = win::running_since(pid) else { continue };
        if is_idle(created, win::running_since(watched)) {
            win::end(pid, created);
        }
    }
}

/// Whether a watchman has nobody to wait for. An engine starts its watchman
/// itself, so whoever is younger than that only has the id of the engine.
pub fn is_idle(created: u64, watched: Option<u64>) -> bool {
    watched.is_none_or(|since| since > created)
}

fn watched(command_line: &str) -> Option<u32> {
    let (_, rest) = command_line.rsplit_once(" -kill ")?;
    rest.split_whitespace().next()?.parse().ok()
}
