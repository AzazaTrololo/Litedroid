//! The only place that calls Windows directly.
#![allow(unsafe_code)]

use std::fs::OpenOptions;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, STILL_ACTIVE,
    SetHandleInformation, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    COMPRESSION_FORMAT_DEFAULT, FILE_FLAG_BACKUP_SEMANTICS, GetCompressedFileSizeW,
    GetDiskFreeSpaceExW, INVALID_FILE_SIZE,
};
use windows_sys::Win32::System::Console::{
    FreeConsole, GetConsoleProcessList, GetConsoleWindow, GetStdHandle, STD_ERROR_HANDLE,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_COMPRESSION;
use windows_sys::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    EVENT_MODIFY_STATE, GetExitCodeProcess, GetProcessTimes, OpenEventW, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE, ResetEvent,
    TerminateProcess,
};

/// Windows needs a moment to take two gigabytes back from a process.
const FAREWELL: Duration = Duration::from_secs(10);

/// Start time of a process that is still running, or None.
pub fn running_since(pid: u32) -> Option<u64> {
    look_at(pid).map(|process| process.created)
}

#[derive(Debug, Clone, Copy)]
pub struct Process {
    pub created: u64,
    pub cpu: Duration,
    pub ram_mb: u64,
}

/// A process that is still running.
pub fn look_at(pid: u32) -> Option<Process> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut code = 0;
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut memory = PROCESS_MEMORY_COUNTERS { cb: size, ..Default::default() };
    // SAFETY: the handle is checked, used only here and closed once; all
    // out-pointers refer to live local variables.
    let running = unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let running = GetExitCodeProcess(handle, &mut code) != 0
            && code == STILL_ACTIVE as u32
            && GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0;
        // Without an answer the memory stays 0.
        K32GetProcessMemoryInfo(handle, &mut memory, size);
        CloseHandle(handle);
        running
    };
    let number =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    running.then(|| Process {
        created: number(created),
        // Windows counts in steps of 100 ns.
        cpu: Duration::from_nanos((number(kernel) + number(user)) * 100),
        ram_mb: (memory.WorkingSetSize >> 20) as u64,
    })
}

/// What a process was started with; `None` if it is gone or not ours to see.
pub fn command_line(pid: u32) -> Option<String> {
    // The longest there can be, and the structure in front of it.
    let mut answer = vec![0_u64; (size_of::<UNICODE_STRING>() + (1 << 16)) / 8];
    let size = (answer.len() * 8) as u32;
    let mut length = 0;
    // SAFETY: the handle is checked, used only here and closed once. Windows
    // puts a UNICODE_STRING at the beginning of the buffer, which is aligned for
    // it, and the text it points to right behind, inside the same buffer.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let place = answer.as_mut_ptr().cast();
        let status = NtQueryInformationProcess(
            handle,
            ProcessCommandLineInformation,
            place,
            size,
            &mut length,
        );
        CloseHandle(handle);
        let text = &*answer.as_ptr().cast::<UNICODE_STRING>();
        if status != 0 || text.Buffer.is_null() {
            return None;
        }
        let units = std::slice::from_raw_parts(text.Buffer, usize::from(text.Length) / 2);
        Some(String::from_utf16_lossy(units))
    }
}

/// End the process that has this id since then, and nobody else.
pub fn end(pid: u32, created: u64) {
    // SAFETY: the handle is checked, used only here and closed once. As long as
    // it is open nobody else can get this id.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return;
        }
        if running_since(pid) == Some(created) {
            TerminateProcess(handle, 1);
        }
        CloseHandle(handle);
    }
}

/// End a process and whatever it has started, and wait a moment until all are gone.
pub fn end_family(pid: u32, created: u64) {
    let all: Vec<_> = processes()
        .into_iter()
        .filter_map(|(pid, parent, _)| Some((pid, parent, running_since(pid)?)))
        .collect();
    let family = family((pid, created), &all);
    for (pid, created) in &family {
        end(*pid, *created);
    }
    let deadline = Instant::now() + FAREWELL;
    let is_there = |(pid, created): &(u32, u64)| running_since(*pid) == Some(*created);
    while family.iter().any(is_there) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
}

/// A process and all that descend from it, out of these with their parents and
/// start times. Windows gives a number to somebody else later, so whoever is
/// older than its parent belongs to an earlier owner of that number.
pub fn family(first: (u32, u64), all: &[(u32, u32, u64)]) -> Vec<(u32, u64)> {
    let mut family = vec![first];
    let mut next = 0;
    while let Some((owner, since)) = family.get(next).copied() {
        let children =
            all.iter().filter(|(_, parent, created)| *parent == owner && *created >= since);
        for child in children.map(|(pid, _, created)| (*pid, *created)) {
            if !family.contains(&child) {
                family.push(child);
            }
        }
        next += 1;
    }
    family
}

/// Take all memory from a process. What it goes on using comes back at once,
/// the rest is free for others.
pub fn empty_working_set(pid: u32) {
    // SAFETY: the handle is checked, used only here and closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
        if !handle.is_null() {
            K32EmptyWorkingSet(handle);
            CloseHandle(handle);
        }
    }
}

/// Id, parent id and program of every process.
pub fn processes() -> Vec<(u32, u32, String)> {
    let mut found = Vec::new();
    let size = size_of::<PROCESSENTRY32W>() as u32;
    let mut entry = PROCESSENTRY32W { dwSize: size, ..Default::default() };
    // SAFETY: the handle is checked, used only here and closed once; the size
    // of the entry is set as required.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if list == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut more = Process32FirstW(list, &mut entry) != 0;
        while more {
            let name = entry.szExeFile.split(|unit| *unit == 0).next().unwrap_or_default();
            let name = String::from_utf16_lossy(name);
            found.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
            more = Process32NextW(list, &mut entry) != 0;
        }
        CloseHandle(list);
    }
    found
}

/// Switch an event off. Does nothing if no program has it open.
pub fn switch_off(event: &str) {
    let name: Vec<u16> = event.encode_utf16().chain([0]).collect();
    // SAFETY: the name is null-terminated; the handle is checked, used only
    // here and closed once.
    unsafe {
        let handle = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
        if !handle.is_null() {
            ResetEvent(handle);
            CloseHandle(handle);
        }
    }
}

/// Keep long-lived children from holding our output pipes open.
/// Otherwise `litedroid start x | more` would wait until the phone is closed.
pub fn keep_stdio_private() {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: failure is harmless; the handle is borrowed, not closed.
        unsafe {
            SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// Whether the console was opened for this program alone, by a double click,
/// and will vanish together with it. Scripts often start programs with a console
/// that has no window; that one is nothing to look at.
pub fn has_own_console() -> bool {
    let mut processes = [0; 2];
    // SAFETY: the pointer and the length describe a local array.
    let alone = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    // SAFETY: takes nothing.
    alone == 1 && !unsafe { GetConsoleWindow() }.is_null()
}

/// Close such a console; one that others use as well stays.
pub fn close_own_console() {
    if has_own_console() {
        // SAFETY: takes nothing. Later output goes nowhere, which is no error.
        unsafe { FreeConsole() };
    }
}

/// Free and total memory of the computer.
pub fn ram_mb() -> (u64, u64) {
    let mut status =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: dwLength is set as required and the pointer is to a local variable.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return (0, 0);
    }
    (status.ullAvailPhys >> 20, status.ullTotalPhys >> 20)
}

pub fn free_disk_mb(path: &Path) -> io::Result<u64> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path is null-terminated and the unused outputs may be null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(free >> 20) }
}

/// Bytes a file takes on the disk, which is less than its size if compressed.
pub fn used_bytes(file: &Path) -> u64 {
    let wide: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut high = 0;
    // SAFETY: the path is null-terminated and the pointer is to a local variable.
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    // A file that has just been deleted. A real size may end like this too,
    // but then it is only one file among many.
    if low == INVALID_FILE_SIZE { 0 } else { u64::from(high) << 32 | u64::from(low) }
}

/// Let Windows compress all files created in this folder from now on.
pub fn compress(folder: &Path) -> io::Result<()> {
    let folder = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS) // Windows opens folders only with it
        .open(folder)?;
    let (format, mut returned) = (COMPRESSION_FORMAT_DEFAULT, 0);
    // SAFETY: the handle is open for the whole call, the input is a local
    // u16 of the given size, and there is no output.
    let ok = unsafe {
        DeviceIoControl(
            folder.as_raw_handle(),
            FSCTL_SET_COMPRESSION,
            (&raw const format).cast(),
            size_of_val(&format) as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::MetadataExt;

    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_COMPRESSED;
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    use super::*;

    #[test]
    fn new_files_in_a_compressed_folder_are_compressed() {
        let folder = std::env::temp_dir().join(format!("litedroid-pack-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        compress(&folder).unwrap();
        std::fs::create_dir(folder.join("later")).unwrap();
        let file = folder.join("later").join("ram.img");
        std::fs::write(&file, [0; 100_000]).unwrap();
        let packed =
            std::fs::metadata(&file).unwrap().file_attributes() & FILE_ATTRIBUTE_COMPRESSED;
        std::fs::remove_dir_all(&folder).unwrap();
        assert_ne!(packed, 0);
    }

    #[test]
    fn an_event_is_switched_off_for_everybody() {
        let name = format!("litedroid-test-{}", std::process::id());
        switch_off(&name);
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name is null-terminated and the handle belongs to this test.
        unsafe {
            let event = CreateEventW(std::ptr::null(), 1, 1, wide.as_ptr());
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            switch_off(&name);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            CloseHandle(event);
        }
    }
}
