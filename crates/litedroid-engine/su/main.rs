//! `su` for the apps of a phone, while its owner allows them to be root.
//!
//! Android starts apps in a way that no program can give them more rights. So
//! `su --serve` runs as root beside them, and the `su` that an app calls only
//! asks it to start the command, handing over its own input and output.
//!
//! Built by `build.rs` for Android, without anything but the standard library.

// Android ends an app at once for old system calls, and what Rust does before
// the usual `main` has one of them, `poll`.
#![no_main]

mod wish;

use std::env;
use std::convert::Infallible;
use std::ffi::{CStr, OsStr, OsString, c_char, c_int, c_void};
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use wish::{SHELL, SHELL_UID, Wish, for_stock, understand};

/// Belongs to no file, so nothing stays behind when the server ends.
const SOCKET: &[u8] = b"litedroid-su";
/// Android's own `su`, closed to apps. Commands of `adb` go on using it.
const STOCK: &str = "/system/xbin/su";
/// A larger request is a mistake.
const LIMIT: usize = 4 << 20;

const SIGINT: c_int = 2;
const SIGQUIT: c_int = 3;
const SIGKILL: c_int = 9;
const SIGPIPE: c_int = 13;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;
const SOL_SOCKET: c_int = 1;
const SCM_RIGHTS: c_int = 1;
const P_PID: c_int = 1;
const WEXITED: c_int = 4;
const WNOWAIT: c_int = 0x0100_0000;
const MSG_CMSG_CLOEXEC: c_int = 0x4000_0000;

unsafe extern "C" {
    fn getuid() -> u32;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn setsid() -> c_int;
    fn waitid(kind: c_int, id: u32, about: *mut c_void, options: c_int) -> c_int;
    fn signal(signal: c_int, handler: usize) -> usize;
    fn write(fd: c_int, bytes: *const c_void, count: usize) -> isize;
    fn sendmsg(socket: c_int, message: *const Message, flags: c_int) -> isize;
    fn recvmsg(socket: c_int, message: *mut Message, flags: c_int) -> isize;
}

/// `struct msghdr` of a 64-bit Linux.
#[repr(C)]
struct Message {
    name: *mut c_void,
    name_len: u32,
    parts: *mut Part,
    part_count: c_int,
    _pad1: c_int,
    control: *mut c_void,
    control_len: u32,
    _pad2: c_int,
    flags: c_int,
}

#[repr(C)]
struct Part {
    base: *mut c_void,
    len: usize,
}

/// `struct cmsghdr` with three descriptors.
#[repr(C)]
struct Handover {
    len: u32,
    _pad: c_int,
    level: c_int,
    kind: c_int,
    files: [RawFd; 3],
    _tail: c_int,
}

/// Up to the end of the descriptors, without the padding behind them.
const HANDOVER_LEN: u32 = 28;

impl Handover {
    fn new(files: [RawFd; 3]) -> Self {
        let (level, kind) = (SOL_SOCKET, SCM_RIGHTS);
        Self { len: HANDOVER_LEN, _pad: 0, level, kind, files, _tail: 0 }
    }

    /// Call `work` with a message of one byte that carries the descriptors.
    fn message<T>(&mut self, work: impl FnOnce(&mut Message) -> T) -> T {
        let mut byte = 0u8;
        let mut part = Part { base: (&raw mut byte).cast(), len: 1 };
        let mut message = Message {
            name: std::ptr::null_mut(),
            name_len: 0,
            parts: &raw mut part,
            part_count: 1,
            _pad1: 0,
            control: std::ptr::from_mut(self).cast(),
            control_len: size_of::<Self>() as u32,
            _pad2: 0,
            flags: 0,
        };
        work(&mut message)
    }
}

fn send_files(socket: &UnixStream, files: [RawFd; 3]) -> io::Result<()> {
    let sent = Handover::new(files).message(|message| {
        // SAFETY: the message only points to values that live during this call.
        unsafe { sendmsg(socket.as_raw_fd(), message, 0) }
    });
    if sent == 1 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

fn take_files(socket: &UnixStream) -> io::Result<[OwnedFd; 3]> {
    let mut handover = Handover::new([-1; 3]);
    let got = handover.message(|message| {
        // SAFETY: as above, and the lengths tell how much may be written.
        // Commands must not inherit these: whoever reads the output of one
        // waits until the last copy is closed.
        unsafe { recvmsg(socket.as_raw_fd(), message, MSG_CMSG_CLOEXEC) }
    });
    if got != 1 || handover.len != HANDOVER_LEN || handover.files.contains(&-1) {
        return Err(io::Error::other("no input and output given"));
    }
    // SAFETY: the kernel has just opened these three for us alone.
    Ok(handover.files.map(|file| unsafe { OwnedFd::from_raw_fd(file) }))
}

/// Strings with their number and lengths in front.
fn pack(strings: &[OsString]) -> Vec<u8> {
    let mut bytes = (strings.len() as u32).to_le_bytes().to_vec();
    for string in strings {
        bytes.extend((string.len() as u32).to_le_bytes());
        bytes.extend(string.as_bytes());
    }
    bytes
}

fn unpack(from: &mut impl Read) -> io::Result<Vec<OsString>> {
    let mut left = LIMIT;
    let mut number = |from: &mut dyn Read| {
        let mut bytes = [0; 4];
        from.read_exact(&mut bytes)?;
        let number = u32::from_le_bytes(bytes) as usize;
        left = left.checked_sub(number + 4).ok_or_else(|| io::Error::other("too much"))?;
        io::Result::Ok(number)
    };
    let mut strings = Vec::new();
    for _ in 0..number(from)? {
        let mut bytes = vec![0; number(from)?];
        from.read_exact(&mut bytes)?;
        strings.push(OsString::from_vec(bytes));
    }
    Ok(strings)
}

/// Where the signal handler passes signals on to.
static SERVER: AtomicI32 = AtomicI32::new(-1);

/// Ctrl+C in a terminal reaches this program, but is meant for the command.
extern "C" fn pass_on(signal: c_int) {
    let byte = signal as u8;
    // SAFETY: `write` may be called in a signal handler, one byte is there.
    unsafe { write(SERVER.load(Ordering::Relaxed), (&raw const byte).cast(), 1) };
}

fn ask(wish: Wish) -> io::Result<u8> {
    let mut socket = UnixStream::connect_addr(&SocketAddr::from_abstract_name(SOCKET)?)
        .map_err(|error| io::Error::other(format!("root is switched off ({error})")))?;
    SERVER.store(socket.as_raw_fd(), Ordering::Relaxed);
    let folder = env::current_dir().unwrap_or_else(|_| "/".into());
    let mut strings = vec![wish.uid.to_string().into(), folder.into_os_string()];
    strings.push(wish.command.len().to_string().into());
    strings.extend(wish.command);
    for (name, value) in env::vars_os() {
        strings.extend([name, value]);
    }
    send_files(&socket, [0, 1, 2])?;
    socket.write_all(&pack(&strings))?;
    for number in [SIGINT, SIGQUIT] {
        // SAFETY: the handler only does what is allowed in one.
        unsafe { signal(number, pass_on as extern "C" fn(c_int) as usize) };
    }
    let mut code = [0];
    socket.read_exact(&mut code)?;
    Ok(code[0])
}

fn serve() -> io::Result<Infallible> {
    // SAFETY: only this program is concerned; commands get the usual way back.
    // An app that has closed its end must not end root for all the others.
    unsafe { signal(SIGPIPE, SIG_IGN) };
    let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(SOCKET)?)?;
    loop {
        // Whoever asked has gone if any of this fails.
        match listener.accept() {
            Ok((socket, _)) => drop(thread::Builder::new().spawn(move || run(socket))),
            // Too many at once; it gets better when some of them end.
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn run(mut socket: UnixStream) -> io::Result<()> {
    let [input, output, errors] = take_files(&socket)?;
    let mut strings = unpack(&mut socket)?.into_iter();
    let mut next = || strings.next().ok_or_else(|| io::Error::other("too short"));
    let number = |text: OsString| text.to_string_lossy().parse::<u32>().map_err(io::Error::other);
    let (uid, folder, count) = (number(next()?)?, next()?, number(next()?)?);
    let program = next()?;
    let mut command = Command::new(&program);
    for _ in 1..count {
        command.arg(next()?);
    }
    command.env_clear();
    while let (Some(name), Some(value)) = (strings.next(), strings.next()) {
        // Libraries of an app are not for programs that run as root.
        if !name.as_bytes().starts_with(b"LD_") {
            command.env(name, value);
        }
    }
    let user = if uid == 0 { "root".to_string() } else { uid.to_string() };
    command.envs([("USER", user.as_str()), ("LOGNAME", &user), ("HOME", "/"), ("SHELL", SHELL)]);
    command.current_dir(if folder.is_empty() { OsStr::new("/") } else { &folder });
    let mut complaints = errors.try_clone().map(std::fs::File::from)?;
    command.stdin(Stdio::from(input)).stdout(Stdio::from(output)).stderr(Stdio::from(errors));
    if uid != 0 {
        command.uid(uid).gid(uid);
    }
    // SAFETY: only system calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            // All that belongs to the command can be found by its session.
            setsid();
            // This server was started in the background, where they are ignored.
            signal(SIGINT, SIG_DFL);
            signal(SIGQUIT, SIG_DFL);
            Ok(())
        });
    }
    let spawned = command.spawn().or_else(|_| command.current_dir("/").spawn());
    // They hold the app's pipes, and it waits until all are closed.
    drop(command);
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            let _ = writeln!(complaints, "su: {}: {error}", program.to_string_lossy());
            return socket.write_all(&[127]);
        }
    };
    drop(complaints);

    // Its number belongs to somebody else as soon as it has been waited for.
    let running = Arc::new(Mutex::new(true));
    let (session, watched, mut app) = (child.id(), running.clone(), socket.try_clone()?);
    let listen = move || {
        loop {
            let mut byte = [0];
            // Nobody is there any more: the app was closed.
            let gone = !matches!(app.read(&mut byte), Ok(1));
            let running = watched.lock().unwrap_or_else(PoisonError::into_inner);
            if !*running {
                return;
            }
            let number = if gone { SIGKILL } else { c_int::from(byte[0]) };
            // The command is not waited for yet, so the session is still ours.
            tell_all(session, number);
            if gone {
                return;
            }
        }
    };
    // Without it the command runs all the same, only Ctrl+C does not reach it.
    drop(thread::Builder::new().spawn(listen));
    let mut about = [0u64; 16];
    // SAFETY: `siginfo_t` has 128 bytes. The command keeps its number.
    while unsafe { waitid(P_PID, child.id(), about.as_mut_ptr().cast(), WEXITED | WNOWAIT) } != 0
        && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
    {}
    let status = {
        let mut running = running.lock().unwrap_or_else(PoisonError::into_inner);
        *running = false;
        child.wait()?
    };
    let code = status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    let answered = socket.write_all(&[code as u8]);
    let _ = socket.shutdown(std::net::Shutdown::Both);
    answered
}

/// Send a signal to everything in a session. An interactive shell gives each of
/// its commands a group of its own, so telling the shell's group is not enough.
fn tell_all(session: u32, number: c_int) {
    // While some are being ended, others may still be started.
    for _ in 0..if number == SIGKILL { 50 } else { 1 } {
        let members = members(session);
        for pid in &members {
            // SAFETY: takes two numbers.
            unsafe { kill(*pid, number) };
        }
        if members.is_empty() {
            return;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn members(session: u32) -> Vec<c_int> {
    let belongs = |pid: &c_int| {
        let about = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // The name in brackets may contain anything. Then: state, parent, group, session.
        let mut fields = about.rsplit(')').next().unwrap_or_default().split_whitespace();
        fields.next() != Some("Z") && fields.nth(2) == Some(&session.to_string())
    };
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|entry| entry.file_name().to_str()?.parse().ok()).filter(belongs).collect()
}

/// Called by the C library, so the arguments have to be collected here.
#[unsafe(no_mangle)]
extern "C" fn main(count: c_int, words: *const *const c_char) -> c_int {
    let word = |index: usize| {
        // SAFETY: the system gives `count` strings that live as long as we do.
        let word = unsafe { CStr::from_ptr(*words.add(index)) };
        OsStr::from_bytes(word.to_bytes()).to_owned()
    };
    c_int::from(start((1..count as usize).map(word).collect()))
}

/// Returns the exit code.
fn start(args: Vec<OsString>) -> u8 {
    let first = args.first().map(|arg| arg.to_string_lossy().into_owned()).unwrap_or_default();
    match first.as_str() {
        "--serve" => {
            let Err(error) = serve();
            eprintln!("su: {error}");
            return 1;
        }
        "-v" | "--version" => {
            println!("1:litedroid");
            return 0;
        }
        "-V" => {
            println!("1");
            return 0;
        }
        "-h" | "--help" => {
            println!("su [-c command] [user [command...]]");
            return 0;
        }
        _ => {}
    }
    // SAFETY: takes nothing and cannot fail. After `adb root` it is 0.
    if matches!(unsafe { getuid() }, 0 | SHELL_UID) && for_stock(&args) {
        // Only comes back if there is none.
        let _ = Command::new(STOCK).args(&args).exec();
    }
    understand(args.into_iter()).map_err(io::Error::other).and_then(ask).unwrap_or_else(|error| {
        eprintln!("su: {error}");
        1
    })
}
