//! The only place of this crate that calls Windows directly.
#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io;
use std::net::Ipv4Addr;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BUFFER_OVERFLOW, ERROR_IO_PENDING, ERROR_SUCCESS, HANDLE,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetBestInterface,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_OVERLAPPED, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows_sys::Win32::System::Threading::CreateEventW;

/// Where Windows keeps the names of its network adapters.
const CONNECTIONS: &str =
    r"SYSTEM\CurrentControlSet\Control\Network\{4D36E972-E325-11CE-BFC1-08002BE10318}";
/// `TAP_WIN_IOCTL_SET_MEDIA_STATUS` of the driver: puts the cable in or out.
const SET_CABLE: u32 = 0x22 << 16 | 6 << 2;
/// `TAP_WIN_IOCTL_GET_MAC`: the hardware address Windows has on the adapter.
const GET_MAC: u32 = 0x22 << 16 | 1 << 2;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn text(units: &[u16]) -> String {
    String::from_utf16_lossy(units.split(|unit| *unit == 0).next().unwrap_or_default())
}

/// Id and name of every network adapter Windows knows.
pub fn connections() -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut key: HKEY = null_mut();
    // SAFETY: the path is null-terminated and the key is closed below.
    let opened = unsafe {
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(CONNECTIONS).as_ptr(), 0, KEY_READ, &mut key)
    };
    if opened != ERROR_SUCCESS {
        return found;
    }
    for index in 0.. {
        let (mut id, mut length) = ([0u16; 128], 128);
        // SAFETY: the length is that of the buffer; the unused outputs may be null.
        let more = unsafe {
            let unused = (null(), null_mut(), null_mut(), null_mut());
            RegEnumKeyExW(
                key,
                index,
                id.as_mut_ptr(),
                &mut length,
                unused.0,
                unused.1,
                unused.2,
                unused.3,
            )
        };
        if more != ERROR_SUCCESS {
            break;
        }
        let place = wide(&format!(r"{}\Connection", text(&id)));
        let (mut name, mut size) = ([0u16; 256], 512);
        // SAFETY: both texts are null-terminated and the size is that of the
        // buffer in bytes.
        let read = unsafe {
            let (kind, value) = (null_mut(), wide("Name"));
            let buffer = name.as_mut_ptr().cast();
            RegGetValueW(
                key,
                place.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                kind,
                buffer,
                &mut size,
            )
        };
        if read == ERROR_SUCCESS {
            found.push((text(&id), text(&name)));
        }
    }
    // SAFETY: opened above and not used any more.
    unsafe { RegCloseKey(key) };
    found
}

/// The server for names on the way the computer reaches the internet.
pub fn dns() -> Option<Ipv4Addr> {
    let mut best = 0;
    let outside = u32::from_ne_bytes([1, 1, 1, 1]);
    // SAFETY: the pointer is to a local variable.
    if unsafe { GetBestInterface(outside, &mut best) } != ERROR_SUCCESS {
        return None;
    }
    let mut size = 16 << 10;
    loop {
        // Made of u64, as the entries have to be aligned.
        let mut buffer = vec![0u64; size as usize / 8 + 1];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
        // SAFETY: the buffer has at least the given size.
        let answer =
            unsafe { GetAdaptersAddresses(u32::from(AF_INET), flags, null(), first, &mut size) };
        match answer {
            ERROR_SUCCESS => {}
            ERROR_BUFFER_OVERFLOW => continue,
            _ => return None,
        }
        let mut next = first.cast_const();
        // SAFETY: Windows has filled the buffer with entries that point at each
        // other and at addresses inside of it; it lives until the end.
        unsafe {
            while let Some(adapter) = next.as_ref() {
                next = adapter.Next;
                if adapter.Anonymous1.Anonymous.IfIndex != best {
                    continue;
                }
                let mut server = adapter.FirstDnsServerAddress.cast_const();
                while let Some(entry) = server.as_ref() {
                    server = entry.Next;
                    let address = entry.Address.lpSockaddr;
                    if (*address).sa_family == AF_INET {
                        let address = (*address.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr;
                        return Some(Ipv4Addr::from(address.to_ne_bytes()));
                    }
                }
            }
        }
        return None;
    }
}

/// An open network adapter. While it is open its cable is in.
pub struct Tap(File);

impl Tap {
    /// Fails if another program has it open.
    pub fn open(id: &str) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .attributes(FILE_ATTRIBUTE_SYSTEM)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(format!(r"\\.\Global\{id}.tap"))?;
        let tap = Self(file);
        let mut on = 1u32;
        let place = (&raw mut on).cast();
        tap.finish(|handle, state| {
            // SAFETY: input and output are one local u32, and `finish` returns
            // only when Windows is done with it.
            unsafe { DeviceIoControl(handle, SET_CABLE, place, 4, place, 4, null_mut(), state) }
        })?;
        Ok(tap)
    }

    /// The hardware address of Windows on this adapter.
    pub fn mac(&self) -> io::Result<[u8; 6]> {
        let mut mac = [0u8; 6];
        let place = (&raw mut mac).cast();
        self.finish(|handle, state| {
            // SAFETY: input and output are one local array, and `finish` returns
            // only when Windows is done with it.
            unsafe { DeviceIoControl(handle, GET_MAC, place, 6, place, 6, null_mut(), state) }
        })?;
        Ok(mac)
    }

    /// Wait for the next frame from Windows.
    pub fn read(&self, frame: &mut [u8]) -> io::Result<usize> {
        self.finish(|handle, state| {
            let length = frame.len() as u32;
            // SAFETY: the buffer is borrowed until `finish` returns.
            unsafe { ReadFile(handle, frame.as_mut_ptr(), length, null_mut(), state) }
        })
    }

    pub fn write(&self, frame: &[u8]) -> io::Result<usize> {
        self.finish(|handle, state| {
            // SAFETY: the buffer is borrowed until `finish` returns.
            unsafe { WriteFile(handle, frame.as_ptr(), frame.len() as u32, null_mut(), state) }
        })
    }

    /// Begin something and wait for its end. The file is open for several
    /// things at once, as otherwise a read would hold up every write.
    fn finish(&self, begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32) -> io::Result<usize> {
        let handle = self.0.as_raw_handle();
        let mut done = 0;
        // SAFETY: the event is checked and closed once; the state lives until
        // Windows has reported the end.
        unsafe {
            let event = CreateEventW(null(), 1, 0, null());
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut state = OVERLAPPED { hEvent: event, ..Default::default() };
            let begun = begin(handle, &mut state) != 0
                || io::Error::last_os_error().raw_os_error() == Some(ERROR_IO_PENDING as i32);
            let good = begun && GetOverlappedResult(handle, &state, &mut done, 1) != 0;
            let result = if good { Ok(done as usize) } else { Err(io::Error::last_os_error()) };
            CloseHandle(event);
            result
        }
    }
}
