//! What it takes to start a window's app again: its exe's full path, a
//! packaged app's id, and the command line it was started with. Empty
//! strings where the process can't be read (elevated apps).

use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};

#[derive(Debug, Default, Clone)]
pub struct ProcInfo {
    pub path: String,
    pub aumid: String,
    pub cmdline: String,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetApplicationUserModelId(process: HANDLE, len: *mut u32, id: *mut u16) -> i32;
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(process: HANDLE, class: u32, info: *mut u8, len: u32, ret: *mut u32) -> i32;
}

/// `PROCESSINFOCLASS::ProcessCommandLineInformation` (Windows 8.1 and up).
const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

pub fn of_window(h: HWND) -> ProcInfo {
    let mut info = of_pid(pid_of(h));
    // A Store app's frame belongs to its host; the app's own window inside
    // it has the app's process.
    if info.aumid.is_empty() && info.path.to_ascii_lowercase().ends_with("applicationframehost.exe") {
        let core = unsafe { FindWindowExW(Some(h), None, w!("Windows.UI.Core.CoreWindow"), None) };
        if let Ok(core) = core {
            let inner = of_pid(pid_of(core));
            if !inner.aumid.is_empty() {
                info.aumid = inner.aumid;
            }
        }
    }
    info
}

fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
    }
    pid
}

fn of_pid(pid: u32) -> ProcInfo {
    if pid == 0 {
        return ProcInfo::default();
    }
    let Ok(proc) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return ProcInfo::default();
    };
    let info = ProcInfo { path: image(proc), aumid: aumid(proc), cmdline: cmdline(proc) };
    unsafe {
        let _ = CloseHandle(proc);
    }
    info
}

fn image(proc: HANDLE) -> String {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
    if ok { String::from_utf16_lossy(&buf[..len as usize]) } else { String::new() }
}

fn aumid(proc: HANDLE) -> String {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // ERROR_SUCCESS; anything else (APPMODEL_ERROR_NO_APPLICATION) means
    // it isn't packaged.
    if unsafe { GetApplicationUserModelId(proc, &mut len, buf.as_mut_ptr()) } != 0 {
        return String::new();
    }
    let n = (len as usize).min(buf.len());
    String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string()
}

fn cmdline(proc: HANDLE) -> String {
    // A UNICODE_STRING header followed by the text it points at.
    // u64s so the header is aligned.
    let mut buf = vec![0u64; 1024];
    let size = buf.len() * 8;
    let mut ret = 0u32;
    let status = unsafe {
        NtQueryInformationProcess(proc, PROCESS_COMMAND_LINE_INFORMATION, buf.as_mut_ptr() as *mut u8, size as u32, &mut ret)
    };
    if status < 0 {
        return String::new();
    }
    #[repr(C)]
    struct UnicodeString {
        len: u16,
        _max: u16,
        buf: *const u16,
    }
    let us = unsafe { &*(buf.as_ptr() as *const UnicodeString) };
    if us.buf.is_null() || us.len == 0 {
        return String::new();
    }
    // The text lives inside `buf`; check before reading it.
    let start = us.buf as usize;
    let (lo, hi) = (buf.as_ptr() as usize, buf.as_ptr() as usize + size);
    let bytes = us.len as usize;
    if start < lo || start + bytes > hi {
        return String::new();
    }
    let text = unsafe { std::slice::from_raw_parts(us.buf, bytes / 2) };
    String::from_utf16_lossy(text)
}
