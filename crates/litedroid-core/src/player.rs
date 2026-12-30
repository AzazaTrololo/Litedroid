//! Movement needs somebody who goes on sending it after a command has ended.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::{env, io};

/// Run `litedroid play <name>` on its own. It ends by itself with the phone,
/// and does nothing if another one is at work already.
pub fn spawn_player(name: &str) -> io::Result<()> {
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    Command::new(env::current_exe()?)
        .args(["play", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map(|_| ())
}
