//! What the engine leaves behind when it closes, played by a console that waits.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use litedroid_engine::{Engine, GoogleEngine, watchman};

struct Lab(PathBuf);

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn system(program: &str) -> PathBuf {
    PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32").join(program)
}

/// Runs for a minute unless somebody ends it.
fn engine() -> Child {
    let mut ping = Command::new(system("ping.exe"));
    ping.args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap()
}

/// A console that goes on until its input ends.
fn wait(program: &Path, rest: &str) -> Child {
    let mut console = Command::new(program);
    console.args(["/k", "rem"]).args(rest.split(' '));
    console.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

fn ends(child: &mut Child) -> bool {
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(2) {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn a_watchman_goes_when_nobody_is_left_to_watch() {
    let lab = Lab(env::temp_dir().join(format!("litedroid-watchman-{}", std::process::id())));
    fs::create_dir_all(&lab.0).unwrap();
    let program = lab.0.join("emulator.exe");
    fs::copy(system("cmd.exe"), &program).unwrap();

    let mut watched = engine();
    let mut watchman = wait(&program, &format!("-kill {} -sleep 20", watched.id()));
    let mut other = wait(&program, "-avd work -port 5554");
    watchman::dismiss();
    assert!(!ends(&mut watchman), "the engine may still need it");
    watched.kill().unwrap();
    watched.wait().unwrap();
    watchman::dismiss();
    assert!(ends(&mut watchman), "the next process with this number would be ended");
    assert!(other.try_wait().unwrap().is_none(), "this one is a phone");
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn only_the_family_of_an_engine_ends_with_it() {
    // Number, number of the parent, start.
    let all = [(7, 1, 100), (8, 7, 101), (9, 8, 102), (10, 7, 50), (11, 2, 103), (12, 11, 104)];
    // 10 was started by somebody who had the number 7 before.
    assert_eq!(litedroid_engine::family((7, 100), &all), [(7, 100), (8, 101), (9, 102)]);
}

#[test]
fn an_engine_nobody_knows_is_ended_by_its_ramdisk() {
    let lab = Lab(env::temp_dir().join(format!("litedroid-abandoned-{}", std::process::id())));
    fs::create_dir_all(&lab.0).unwrap();
    let program = lab.0.join("emulator.exe");
    fs::copy(system("cmd.exe"), &program).unwrap();
    let ramdisk = |phone: &str| lab.0.join(phone).join("ramdisk.img");
    let start = |phone: &str| {
        // The same path in other letters.
        let path = ramdisk(phone).display().to_string().replace("litedroid", "LiteDroid");
        wait(&program, &format!("-ramdisk {path}"))
    };

    let (mut lost, mut other) = (start("work"), start("work-2"));
    GoogleEngine::new(PathBuf::from("no-sdk")).end_abandoned(&ramdisk("work"));
    assert!(ends(&mut lost));
    assert!(other.try_wait().unwrap().is_none(), "another phone");
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn a_watchman_never_waits_for_somebody_younger() {
    assert!(watchman::is_idle(100, None), "the engine has ended");
    assert!(!watchman::is_idle(100, Some(50)));
    assert!(watchman::is_idle(100, Some(150)), "a stranger with the number of the engine");
}
