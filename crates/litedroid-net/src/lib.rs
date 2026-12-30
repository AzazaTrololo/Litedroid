//! The network of a phone, taken out of the engine.
//!
//! With `run` Android itself opens the connections. Normally the engine does that for the phone, and then every server sees
//! Windows. Here the frames of the phone's Wi-Fi go to a network adapter of
//! Windows, which passes them on as they are.
//!
//! With `run_proxied` they end here, and everything goes on through a proxy.

mod card;
mod downloads;
pub mod proxy;
mod router;
mod stack;
mod win;

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use card::{Card, Way};
use proxy::{Names, Proxy};
pub use router::{Router, To};
use serde::{Deserialize, Serialize};
use win::Tap;

/// Longer than any frame of the adapter.
const LONGEST: usize = 2048;
/// Asked for names if the computer does it in a way a phone cannot.
const PUBLIC_DNS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
/// How often to look whether the computer is in another network now.
const LOOK: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_millis(100);
/// How long another program may keep the adapter: a phone that has just closed.
const PATIENCE: Duration = Duration::from_secs(5);

/// Numbers of the installed adapters, in order.
pub fn adapters() -> Vec<u8> {
    let mut numbers: Vec<u8> = installed().into_iter().map(|(number, _)| number).collect();
    numbers.sort_unstable();
    numbers
}

/// Whether a phone could take this adapter now.
pub fn is_free(number: u8) -> bool {
    open(number).is_ok()
}

/// Whether somebody has it open; one that is switched off is not free either.
pub fn is_busy(number: u8) -> bool {
    open(number).is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
}

fn installed() -> Vec<(u8, String)> {
    let number = |name: &str| name.strip_prefix("litedroid ")?.parse().ok();
    let all = win::connections().into_iter();
    all.filter_map(|(id, name)| Some((number(&name)?, id))).collect()
}

fn open(number: u8) -> io::Result<Tap> {
    let missing = || io::Error::new(io::ErrorKind::NotFound, "there is no such adapter");
    let (_, id) = installed().into_iter().find(|(own, _)| *own == number).ok_or_else(missing)?;
    Tap::open(&id)
}

/// Add adapters until there are this many. Windows asks the user for permission.
pub fn install(count: u8) -> io::Result<()> {
    set_up(&["-Action", "install", "-Count", &count.to_string()])
}

/// Remove all of them. Windows asks the user for permission.
pub fn remove() -> io::Result<()> {
    set_up(&["-Action", "remove"])
}

fn set_up(what: &[&str]) -> io::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let folder = std::env::temp_dir().join(format!("litedroid-adapter-{}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let script = folder.join("adapter.ps1");
    std::fs::write(&script, include_str!("../adapter.ps1"))?;
    let done = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .args(what)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = std::fs::remove_dir_all(&folder);
    let done = done?;
    if done.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&done.stdout);
    let last = text.lines().rev().find(|line| !line.trim().is_empty());
    let last = last.unwrap_or("Windows did not say why").trim();
    Err(io::Error::other(last.trim_start_matches("failed: ").to_string()))
}

/// Connect a phone with an adapter until its engine closes.
///
/// The engine listens on `port` of this computer. **It hangs for good when this
/// connection is lost**, so nothing here gives up while it is there. `ready` is
/// called as soon as the adapter is ours.
pub fn run(number: u8, port: u16, is_alive: &dyn Fn() -> bool, ready: &dyn Fn()) -> io::Result<()> {
    let begun = Instant::now();
    let tap = loop {
        match open(number) {
            Ok(tap) => break tap,
            Err(error) if begun.elapsed() > PATIENCE => return Err(error),
            Err(_) => thread::sleep(RETRY),
        }
    };
    let mut router = Router::new(number);
    // Only a phone that was saved with another adapter needs it.
    if let Ok(mac) = tap.mac() {
        router.set_windows(mac);
    }
    ready();
    let engine = reach(port, is_alive)?;
    let shared = Arc::new(Shared {
        number,
        tap: Mutex::new(Some(Arc::new(tap))),
        router: Mutex::new(router),
        engine,
        sending: Mutex::new(()),
    });
    shared.look_for_dns();
    for work in [Shared::pass_to_phone, Shared::follow_the_computer] {
        let shared = Arc::clone(&shared);
        thread::Builder::new().spawn(move || work(&shared))?;
    }
    let mut frame = Vec::new();
    while next_frame(&shared.engine, &mut frame).is_ok() {
        let to = held(&shared.router).from_phone(&mut frame);
        match to {
            // A frame that is lost gets sent again, as in any network.
            To::Windows => drop(shared.adapter().map(|tap| tap.write(&frame))),
            To::Phone(answer) => drop(shared.send(&answer)),
            To::Nobody => {}
        }
    }
    Ok(())
}

/// A proxy, and the server behind it that is asked for names. There is a
/// password in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Through {
    pub proxy: Proxy,
    pub dns: String,
    /// Nobody finds the servers Google's own apps download from.
    pub saving: bool,
}

/// The home every phone with a proxy is in. Nobody else is there.
const HOME: [Ipv4Addr; 1] = [Ipv4Addr::new(192, 168, 1, 1)];
/// Addresses the mobile network of the engine always has: the gateway, and
/// whom Android asks for names.
const MOBILE: [Ipv4Addr; 2] = [Ipv4Addr::new(10, 0, 2, 2), Ipv4Addr::new(10, 0, 2, 3)];

/// Pass everything a phone sends on through a proxy, until its engine closes.
///
/// The engine listens on two ports, for the Wi-Fi and for the mobile network.
/// As in `run`, it hangs for good when it loses one of these connections.
pub fn run_proxied(
    through: &Through,
    [wifi, mobile]: [u16; 2],
    is_alive: &dyn Fn() -> bool,
) -> io::Result<()> {
    let names = Names::at(&through.dns).ok_or(io::ErrorKind::InvalidInput)?;
    let way = Arc::new(Way::new(through.proxy.clone(), names, through.saving));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let line = |port| -> io::Result<tokio::net::TcpStream> {
        let line = reach(port, is_alive)?;
        line.set_nonblocking(true)?;
        let _inside = runtime.enter();
        tokio::net::TcpStream::from_std(line)
    };
    let (wifi, mobile) = (line(wifi)?, line(mobile)?);
    let served = runtime.block_on(async {
        let home = Card::new(Arc::clone(&way), HOME.to_vec());
        let outside = Card::new(way, MOBILE.to_vec());
        tokio::join!(home.serve(wifi), outside.serve(mobile))
    });
    // An engine that ends breaks them off, which is no mistake.
    let _ = served;
    Ok(())
}

/// Connect with a port of the engine as soon as it listens.
fn reach(port: u16, is_alive: &dyn Fn() -> bool) -> io::Result<TcpStream> {
    loop {
        match TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), RETRY * 10) {
            Ok(engine) => {
                // Without it everything is only slower.
                let _ = engine.set_nodelay(true);
                return Ok(engine);
            }
            Err(error) if !is_alive() => return Err(error),
            Err(_) => thread::sleep(RETRY),
        }
    }
}

struct Shared {
    number: u8,
    /// Empty while the adapter is gone.
    tap: Mutex<Option<Arc<Tap>>>,
    router: Mutex<Router>,
    engine: TcpStream,
    /// Held while a frame is sent to the engine, as two threads do that.
    sending: Mutex<()>,
}

impl Shared {
    fn adapter(&self) -> Option<Arc<Tap>> {
        held(&self.tap).clone()
    }

    fn pass_to_phone(&self) {
        let mut frame = [0; LONGEST];
        loop {
            let Some(tap) = self.adapter() else {
                thread::sleep(RETRY * 5);
                *held(&self.tap) = open(self.number).ok().map(Arc::new);
                continue;
            };
            match tap.read(&mut frame) {
                Ok(length) if held(&self.router).from_windows(&mut frame[..length]) => {
                    drop(self.send(&frame[..length]));
                }
                Ok(_) => {}
                // Somebody has switched the adapter off, or the computer slept.
                // An adapter that comes back has to be opened again.
                Err(_) => *held(&self.tap) = None,
            }
        }
    }

    fn follow_the_computer(&self) {
        loop {
            thread::sleep(LOOK);
            self.look_for_dns();
        }
    }

    fn look_for_dns(&self) {
        // Some programs answer such questions on the computer itself, but only
        // for the computer.
        let server = win::dns().filter(|server| !server.is_loopback()).unwrap_or(PUBLIC_DNS);
        held(&self.router).set_dns(server);
    }

    fn send(&self, frame: &[u8]) -> io::Result<()> {
        // In one piece: both threads send.
        let whole = [&(frame.len() as u32).to_be_bytes()[..], frame].concat();
        let _sending = held(&self.sending);
        (&self.engine).write_all(&whole)
    }
}

fn next_frame(mut engine: &TcpStream, frame: &mut Vec<u8>) -> io::Result<()> {
    let mut length = [0; 4];
    engine.read_exact(&mut length)?;
    frame.resize(u32::from_be_bytes(length) as usize, 0);
    engine.read_exact(frame)
}

fn held<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}
