//! What `su` is asked for. Different makers of `su` agreed on most of it.

use std::ffi::{OsStr, OsString};

pub const SHELL: &str = "/system/bin/sh";
pub const SHELL_UID: u32 = 2000;

/// What an app wants to run.
#[derive(Debug, Default, PartialEq)]
pub struct Wish {
    pub uid: u32,
    /// The program and its arguments; the shell if there is none.
    pub command: Vec<OsString>,
}

/// `su [options] [user] [options] [command...]`, as in Magisk and in Android.
pub fn understand(args: impl Iterator<Item = OsString>) -> Result<Wish, String> {
    let mut args = args.peekable();
    let (mut user, mut shell) = (None, OsString::from(SHELL));
    let mut text: Option<OsString> = None;
    while let Some(arg) = args.next() {
        let option = arg.to_string_lossy().into_owned();
        match option.as_str() {
            "-c" | "--command" => {
                // The rest belongs to the command, without quotes around it.
                let words: Vec<OsString> = args.by_ref().collect();
                text = Some(words.join(OsStr::new(" ")));
            }
            "-s" | "--shell" => shell = args.next().ok_or("-s needs a shell")?,
            // Other groups, contexts and mounts mean nothing here.
            "-g" | "--group" | "-G" | "--supp-group" | "-t" | "--target" | "-z" | "-Z"
            | "--context" | "-cn" => {
                args.next();
            }
            _ if option.starts_with('-') => {}
            _ if user.is_none() => user = Some(uid_of(&option)?),
            _ => {
                let command = std::iter::once(arg).chain(args.by_ref()).collect();
                return Ok(Wish { uid: user.unwrap_or(0), command });
            }
        }
    }
    let mut command = vec![shell];
    if let Some(text) = text {
        command.extend(["-c".into(), text]);
    }
    Ok(Wish { uid: user.unwrap_or(0), command })
}

fn uid_of(user: &str) -> Result<u32, String> {
    match user {
        "root" => Ok(0),
        "system" => Ok(1000),
        "shell" => Ok(SHELL_UID),
        _ => user.parse().map_err(|_| format!("unknown user {user}")),
    }
}

/// Whether Android's own `su` can do this. It knows no options, neither before
/// the user nor behind it.
pub fn for_stock(args: &[OsString]) -> bool {
    !args.iter().take(2).any(|arg| arg.to_string_lossy().starts_with('-'))
}
