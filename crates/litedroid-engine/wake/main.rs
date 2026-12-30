//! Wakes the network of the engine whenever an app opens a connection.
//!
//! The engine's Wi-Fi on Windows waits for answers from the internet with the
//! connections it knew when it began to wait, for up to half a second. So the
//! first answer of every new connection came half a second late. A datagram
//! from a port it has not seen makes it look at all connections again.
//!
//! Android reports every opened connection to this program, and it sleeps the
//! rest of the time. Runs as root; built by `build.rs` for Android.

use std::ffi::{c_int, c_void};
use std::io;
use std::net::UdpSocket;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::process::{Command, ExitCode};
use std::thread;
use std::time::Duration;

/// The engine's own address in its network. Nothing listens on this port, so
/// the engine forgets the datagram at once.
const ENGINE: &str = "10.0.2.2:9";
const WIFI: &str = "wlan0";
/// Our number among those who get reports; Android itself uses 1 to 3.
const GROUP: u16 = 47;

const AF_NETLINK: c_int = 16;
const SOCK_RAW: c_int = 3;
const SOCK_CLOEXEC: c_int = 0x8_0000;
const NETLINK_NETFILTER: c_int = 12;
const MSG_DONTWAIT: c_int = 0x40;
const SOL_SOCKET: c_int = 1;
const SO_BINDTODEVICE: c_int = 25;

unsafe extern "C" {
    fn socket(family: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn setsockopt(fd: c_int, level: c_int, name: c_int, value: *const c_void, len: u32) -> c_int;
    fn send(fd: c_int, bytes: *const c_void, len: usize, flags: c_int) -> isize;
    fn recv(fd: c_int, bytes: *mut c_void, len: usize, flags: c_int) -> isize;
}

fn main() -> ExitCode {
    let version = std::env::args().nth(1).unwrap_or_default();
    match serve(&version) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cannot watch the network: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve(version: &str) -> io::Result<()> {
    let reports = subscribe()?;
    report_connections()?;
    // Tells `litedroid` that all is ready; a second copy ends here.
    let name = SocketAddr::from_abstract_name(format!("litedroid-wake-{version}"))?;
    let _here = UnixListener::bind_addr(&name)?;
    loop {
        if let Err(error) = next_report(&reports, 0) {
            // Interrupted, or reports were lost in a rush: others follow.
            if !matches!(error.raw_os_error(), Some(4 | 105)) {
                return Err(error);
            }
        }
        // The engine must have the phone's own answer first. One datagram is
        // enough for all connections opened meanwhile.
        thread::sleep(Duration::from_millis(1));
        while next_report(&reports, MSG_DONTWAIT).is_ok() {}
        // Without Wi-Fi there is nobody to wake.
        let _ = nudge();
    }
}

fn next_report(reports: &OwnedFd, flags: c_int) -> io::Result<()> {
    let mut report = [0u8; 4096];
    // SAFETY: the buffer is as long as it says.
    let got = unsafe { recv(reports.as_raw_fd(), report.as_mut_ptr().cast(), report.len(), flags) };
    if got < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Every call uses a new port, which is what the engine notices.
fn nudge() -> io::Result<()> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    // SAFETY: the name is as long as it says.
    let bound = unsafe {
        let (name, len) = (WIFI.as_ptr().cast(), WIFI.len() as u32);
        setsockopt(socket.as_raw_fd(), SOL_SOCKET, SO_BINDTODEVICE, name, len)
    };
    if bound != 0 {
        return Err(io::Error::last_os_error());
    }
    socket.send_to(&[0], ENGINE).map(|_| ())
}

/// Ask Android for reports about packets that our rule picks.
fn subscribe() -> io::Result<OwnedFd> {
    // SAFETY: plain calls; the descriptor is ours alone.
    let socket = unsafe {
        let fd = socket(AF_NETLINK, SOCK_RAW | SOCK_CLOEXEC, NETLINK_NETFILTER);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(fd)
    };
    // Become the one who gets them, without the packets themselves, and each
    // at once instead of a hundred together.
    for (kind, value) in [(1, &[1][..]), (2, &[0, 0, 0, 0, 1, 0]), (5, &[0, 0, 0, 1])] {
        let request = request(kind, value);
        // SAFETY: the buffer is as long as it says.
        let sent = unsafe { send(socket.as_raw_fd(), request.as_ptr().cast(), request.len(), 0) };
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        // Reports may already come between the answers.
        let mut answer = [0u8; 4096];
        let error = loop {
            // SAFETY: the buffer is as long as it says.
            let got =
                unsafe { recv(socket.as_raw_fd(), answer.as_mut_ptr().cast(), answer.len(), 0) };
            if got < 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(error) = result(&answer[..got as usize]) {
                break error;
            }
        };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(-error));
        }
    }
    Ok(socket)
}

/// The error number of an answer, 0 for none; nothing if it is a report.
/// It follows a header of 16 bytes, whose fifth and sixth tell the kind.
fn result(message: &[u8]) -> Option<i32> {
    let kind = message.get(4..6)?;
    let error = message.get(16..20)?;
    (kind == 2u16.to_ne_bytes()).then(|| i32::from_ne_bytes(error.try_into().unwrap()))
}

/// One setting of our group as the kernel wants it (`nfnetlink_log.h`).
fn request(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut body = vec![0, 0]; // any family, version 0
    body.extend(GROUP.to_be_bytes());
    body.extend((value.len() as u16 + 4).to_ne_bytes());
    body.extend(kind.to_ne_bytes());
    body.extend(value);
    body.resize(body.len().next_multiple_of(4), 0);
    let mut message = Vec::from((body.len() as u32 + 16).to_ne_bytes());
    message.extend((4u16 << 8 | 1).to_ne_bytes()); // the log, a setting
    message.extend(5u16.to_ne_bytes()); // a request to be answered
    message.extend([0; 8]);
    message.extend(body);
    message
}

/// The packet with both flags is the server's agreement to a connection.
fn report_connections() -> io::Result<()> {
    let rule = format!(
        "INPUT -i {WIFI} -p tcp --tcp-flags SYN,ACK SYN,ACK \
         -j NFLOG --nflog-group {GROUP} --nflog-threshold 1"
    );
    let iptables = |words: &str| {
        let mut command = Command::new("/system/bin/iptables");
        command.args(["-w", "-t", "mangle"]).args(words.split_whitespace()).output()
    };
    // A saved state may still have the rule of an older version.
    let rules = iptables("-S INPUT")?.stdout;
    let ours = format!("--nflog-group {GROUP} ");
    for old in String::from_utf8_lossy(&rules).lines() {
        if let Some(old) = old.strip_prefix("-A ").filter(|_| format!("{old} ").contains(&ours)) {
            iptables(&format!("-D {old}"))?;
        }
    }
    let added = iptables(&format!("-A {rule}"))?;
    if added.status.success() {
        return Ok(());
    }
    Err(io::Error::other(String::from_utf8_lossy(&added.stderr).trim().to_string()))
}
