//! Run a short-lived program with a hard time limit.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::{CREATE_NO_WINDOW, EngineError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    /// Standard output followed by standard error.
    pub text: String,
}

pub fn run(mut command: Command, limit: Duration) -> Result<Output, EngineError> {
    let program = command.get_program().to_string_lossy().into_owned();
    let run_error = |source| EngineError::Run { program: program.clone(), source };
    let timed_out = || EngineError::TimedOut { program: program.clone(), seconds: limit.as_secs() };
    let deadline = Instant::now() + limit;

    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Our own window has no console, and each of these would open one.
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(run_error)?;
    let output = collect(child.stdout.take());
    let errors = collect(child.stderr.take());
    let status = loop {
        if let Some(status) = child.try_wait().map_err(run_error)? {
            break status;
        }
        if Instant::now() >= deadline {
            // Both may fail if it exits right now, which is fine.
            let _ = child.kill();
            let _ = child.wait();
            return Err(timed_out());
        }
        thread::sleep(Duration::from_millis(15));
    };
    // A grandchild may keep a pipe open, so this wait is limited too.
    let mut text = String::new();
    for part in [output, errors] {
        let left = deadline.saturating_duration_since(Instant::now());
        text += &part.recv_timeout(left).map_err(|_| timed_out())?;
    }
    Ok(Output { code: status.code().unwrap_or(-1), text })
}

fn collect(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = send.send(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"));
    });
    receive
}
