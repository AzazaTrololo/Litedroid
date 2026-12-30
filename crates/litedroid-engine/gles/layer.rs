//! A graphics layer that gives the GPU of a phone its name.
//!
//! The engine draws with the graphics card of the computer and tells apps so.
//! Android can put layers between an app and the driver. This one replaces
//! `glGetString`; everything that draws goes straight to the driver and costs
//! nothing.
//!
//! Android offers layers only the way that native code takes. Java's
//! `GLES20.glGetString` goes through the library of OpenGL ES 1, which calls
//! the driver from a table without asking a layer. So the first time an app
//! gets something to draw on, in `eglMakeCurrent`, that entry of the table is
//! replaced too.
//!
//! Built by `build.rs` for Android, without any library, not even the usual C
//! one: apps load it into themselves.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::ptr::{null_mut, read_volatile};
use core::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU8,
    Ordering::{Relaxed, Release},
};

const VENDOR: u32 = 0x1F00;
const RENDERER: u32 = 0x1F01;
const VERSION: u32 = 0x1F02;
/// What every version of OpenGL ES 2 and later starts with, before `3.1`.
const ES: &[u8] = b"OpenGL ES ";

type Text = [AtomicU8; 128];

/// `litedroid` finds `mark` in the file and writes the texts behind it, each
/// ending in a zero, before it copies the file to a phone.
#[repr(C)]
pub struct Names {
    mark: [u8; 16],
    vendor: Text,
    renderer: Text,
    version: Text,
}

#[unsafe(no_mangle)]
pub static LITEDROID_NAMES: Names = Names {
    mark: *b"litedroid names:",
    vendor: [const { AtomicU8::new(0) }; 128],
    renderer: [const { AtomicU8::new(0) }; 128],
    version: [const { AtomicU8::new(0) }; 128],
};

/// Contexts of one app may have different versions, and each text must stay
/// as it was told: for OpenGL ES 2.0, 3.0, 3.1 and 3.2.
static VERSIONS: [Text; 4] = [const { [const { AtomicU8::new(0) }; 128] }; 4];

type Function = AtomicPtr<c_void>;
type GetString = unsafe extern "C" fn(u32) -> *const c_char;
type MakeCurrent = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32;

/// What Android gave for the functions of the same names.
static GET_STRING: Function = AtomicPtr::new(null_mut());
static MAKE_CURRENT: Function = AtomicPtr::new(null_mut());
/// The driver's functions around `glGetString` in the table.
static GET_SHADER: Function = AtomicPtr::new(null_mut());
static GET_SYNC: Function = AtomicPtr::new(null_mut());
/// The driver's own `glGetString`, taken out of the table.
static DRIVER: Function = AtomicPtr::new(null_mut());
static REPLACED: AtomicBool = AtomicBool::new(false);

/// The table is as long as this in every Android that has layers.
const TABLE: usize = 1000;
/// Where Android keeps the address of the table for each thread.
const TABLE_SLOT: usize = 4 * size_of::<usize>();

unsafe extern "C" fn get_string(name: u32) -> *const c_char {
    // SAFETY: only what Android gave for `glGetString` is stored there.
    unsafe { named(name, &GET_STRING) }
}

unsafe extern "C" fn get_string_of_table(name: u32) -> *const c_char {
    // SAFETY: only the entry of `glGetString` is stored there.
    unsafe { named(name, &DRIVER) }
}

unsafe extern "C" fn make_current(
    display: *mut c_void,
    draw: *mut c_void,
    read: *mut c_void,
    context: *mut c_void,
) -> u32 {
    // SAFETY: only what Android gave for `eglMakeCurrent` is stored there.
    let done = unsafe {
        let next: MakeCurrent = core::mem::transmute(MAKE_CURRENT.load(Relaxed));
        next(display, draw, read, context)
    };
    if done != 0 && !context.is_null() && !REPLACED.load(Relaxed) {
        // SAFETY: the thread has just got its table.
        unsafe { replace_in_table() };
    }
    done
}

/// Finds `glGetString` by its neighbours, so a table in another order is left
/// alone. So is that of OpenGL ES 1, where the neighbours do not exist.
unsafe fn replace_in_table() {
    let table: *const Function;
    // SAFETY: reads one word of the thread's own memory.
    unsafe {
        core::arch::asm!("mov {}, fs:[{}]", out(reg) table, const TABLE_SLOT,
            options(nostack, readonly, preserves_flags));
    }
    let (before, after) = (GET_SHADER.load(Relaxed), GET_SYNC.load(Relaxed));
    if table.is_null() || before.is_null() || after.is_null() || before == after {
        return;
    }
    for at in 0..TABLE - 3 {
        // SAFETY: inside the table, whose entries are all addresses.
        let entry = |by: usize| unsafe { &*table.add(at + by) };
        if entry(0).load(Relaxed) == before && entry(3).load(Relaxed) == after {
            let own = entry(1).load(Relaxed);
            // Another thread may have been here first.
            if !own.is_null() && own != get_string_of_table as *mut c_void {
                DRIVER.store(own, Relaxed);
                entry(1).store(get_string_of_table as *mut c_void, Release);
            }
            REPLACED.store(true, Relaxed);
            return;
        }
    }
}

/// # Safety
/// `driver` must hold a `glGetString`.
unsafe fn named(name: u32, driver: &Function) -> *const c_char {
    // SAFETY: as above.
    let own = unsafe {
        let driver: GetString = core::mem::transmute(driver.load(Relaxed));
        driver(name)
    };
    if own.is_null() {
        return own; // an error, or no context
    }
    let text = match name {
        VENDOR => &LITEDROID_NAMES.vendor,
        RENDERER => &LITEDROID_NAMES.renderer,
        VERSION => {
            // Apps choose functions by these numbers, so they must stay true.
            // SAFETY: the comparison stops at the zero that ends the text.
            let same = |at: usize| unsafe { read_volatile(own.cast::<u8>().add(at)) };
            if !ES.iter().enumerate().all(|(at, byte)| same(at) == *byte) {
                return own; // OpenGL ES 1
            }
            let mut number = [0; 3];
            for (at, digit) in number.iter_mut().enumerate() {
                *digit = same(ES.len() + at);
                if *digit == 0 {
                    return own;
                }
            }
            let version = match &number {
                b"2.0" => &VERSIONS[0],
                b"3.0" => &VERSIONS[1],
                b"3.1" => &VERSIONS[2],
                b"3.2" => &VERSIONS[3],
                _ => return own,
            };
            for (at, (to, from)) in version.iter().zip(&LITEDROID_NAMES.version).enumerate() {
                let digit = number.get(at.wrapping_sub(ES.len()));
                to.store(digit.copied().unwrap_or_else(|| from.load(Relaxed)), Relaxed);
            }
            version
        }
        _ => return own,
    };
    text.as_ptr().cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn AndroidGLESLayer_Initialize(_layer: *mut c_void, _next: *mut c_void) {}

/// Android asks this for every function and calls what it returns.
///
/// # Safety
/// `name` must be a text that ends in a zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AndroidGLESLayer_GetProcAddress(
    name: *const c_char,
    next: *mut c_void,
) -> *mut c_void {
    // SAFETY: the comparison stops at the first difference. Volatile, or it
    // would become a call of `strcmp`, and there is no C library here.
    let same =
        |(at, byte): (usize, &u8)| unsafe { read_volatile(name.cast::<u8>().add(at)) } == *byte;
    let is = |wanted: &[u8]| wanted.iter().enumerate().all(same);
    if next.is_null() {
        return next;
    }
    if is(b"glGetString\0") {
        GET_STRING.store(next, Relaxed);
        return get_string as *mut c_void;
    }
    if is(b"eglMakeCurrent\0") {
        MAKE_CURRENT.store(next, Relaxed);
        return make_current as *mut c_void;
    }
    if is(b"glGetShaderiv\0") {
        GET_SHADER.store(next, Relaxed);
    } else if is(b"glGetSynciv\0") {
        GET_SYNC.store(next, Relaxed);
    }
    next
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
