//! Finding the top-level windows that live on the canvas, describing them,
//! and pulling stranded windows back on screen.

use std::collections::HashSet;
use std::path::PathBuf;

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::settings::data_dir;
use crate::shared::Monitor;

/// Visible, app-like top-level windows, topmost first.
pub fn app_windows(include_maximized: bool) -> Vec<HWND> {
    top_level()
        .into_iter()
        .filter(|&h| is_app_window(h) && (include_maximized || !unsafe { IsZoomed(h) }.as_bool()))
        .collect()
}

/// Minimized app windows, topmost first. They aren't on the canvas.
pub fn minimized_windows() -> Vec<HWND> {
    top_level()
        .into_iter()
        .filter(|&h| unsafe { IsWindowVisible(h).as_bool() && IsIconic(h).as_bool() } && !is_cloaked(h) && is_app_like(h))
        .collect()
}

fn top_level() -> Vec<HWND> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    all
}

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
    let v = &mut *(lp.0 as *mut Vec<HWND>);
    v.push(h);
    true.into()
}

/// On screen right now: visible, not minimized, on this virtual desktop.
pub fn is_app_window(h: HWND) -> bool {
    let shown = unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() };
    shown && !is_cloaked(h) && is_app_like(h)
}

/// An app's main window (whatever its current state), not a tool window,
/// popup, shell window or one of ours.
fn is_app_like(h: HWND) -> bool {
    // screenbuddy's overlays (island, captions, cards) drive the canvas
    // over IPC and must never be put on it.
    if class_name(h).starts_with(SCREENBUDDY_CLASS) {
        return false;
    }
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        // Owned windows are dialogs and popups, except (as in Alt+Tab) one
        // marked as an app window, or one whose owner is a hidden helper:
        // some toolkits give every main window one. Topmost ones are
        // launchers and pop-ups.
        if let Ok(owner) = GetWindow(h, GW_OWNER) {
            let popup = IsWindowVisible(owner).as_bool() || ex & WS_EX_TOPMOST.0 != 0;
            if !owner.is_invalid() && ex & WS_EX_APPWINDOW.0 == 0 && popup {
                return false;
            }
        }
        if ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0 {
            return false;
        }
        // Launcher bars (Raycast and the like) are owned or topmost and have
        // none of a window's own chrome. They come and go on a hotkey and
        // must never be put on the canvas or flown to.
        let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        if chromeless(GetWindowLongPtrW(h, GWL_STYLE) as u32) && (owned || ex & WS_EX_TOPMOST.0 != 0) {
            return false;
        }
        if GetWindowTextLengthW(h) == 0 {
            return false;
        }
        // Ours are the canvas itself, except the settings window: that one
        // is an ordinary window and lives on the canvas like any other.
        if is_ours(h) && title(h) != crate::shared::SETTINGS_TITLE {
            return false;
        }
        !is_shell(h)
    }
}

/// Window class prefix of screenbuddy's own windows.
const SCREENBUDDY_CLASS: &str = "screenbuddy.";

/// No title bar, sizing border, minimize box or system menu: nothing a
/// user could move, resize or minimize it by.
fn chromeless(style: u32) -> bool {
    let chrome = WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_SYSMENU.0;
    style & WS_CAPTION.0 != WS_CAPTION.0 && style & chrome == 0
}

/// Part of the shell itself: the desktop and the taskbars.
pub fn is_shell(h: HWND) -> bool {
    matches!(class_name(h).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// A window that came to the front over the overview without being an app
/// window or belonging to one: a launcher bar, the Start menu, a flyout.
/// It has to be seen, so the overview gets out of its way.
pub fn is_foreign_popup(h: HWND) -> bool {
    unsafe {
        if h.0.is_null() || !IsWindowVisible(h).as_bool() || is_cloaked(h) || is_ours(h) || is_shell(h) {
            return false;
        }
        if window_rect(h).is_none_or(|r| r.right <= r.left || r.bottom <= r.top) {
            return false;
        }
    }
    !is_app_like(h)
}

/// The window at the top of `h`'s owner chain (itself if unowned).
pub fn root_owner(h: HWND) -> HWND {
    unsafe { GetAncestor(h, GA_ROOTOWNER) }
}

pub fn is_ours(h: HWND) -> bool {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

pub fn is_cloaked(h: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        );
    }
    cloaked != 0
}

/// `h` is on another virtual desktop. Cloaked alone doesn't say so: closed
/// or suspended Store apps leave cloaked windows behind too.
pub fn on_other_desktop(h: HWND) -> bool {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
    if !unsafe { IsWindow(Some(h)) }.as_bool() || !is_cloaked(h) {
        return false;
    }
    unsafe {
        CoCreateInstance::<_, IVirtualDesktopManager>(&VirtualDesktopManager, None, CLSCTX_ALL)
            .and_then(|m| m.IsWindowOnCurrentVirtualDesktop(h))
            .is_ok_and(|here| !here.as_bool())
    }
}

/// Puts `h` in front of the other ordinary windows, under `overlay`, without
/// activating it. Windows ignores `HWND_TOP` from a background app, but not
/// a trip through the topmost band.
pub fn raise_under(h: HWND, overlay: HWND) {
    if unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0 {
        return;
    }
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    unsafe {
        let _ = SetWindowPos(h, Some(overlay), 0, 0, 0, 0, flags);
        let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
    }
}

/// Puts `h` right behind `above` (an ordinary window, not a topmost one)
/// without activating it. The app does it when it gets round to it.
pub fn put_under(h: HWND, above: HWND) {
    unsafe {
        let _ = SetWindowPos(h, Some(above), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
}

/// Every top-level window, topmost first.
pub fn z_order() -> Vec<HWND> {
    top_level()
}

pub fn is_topmost(h: HWND) -> bool {
    unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
}

/// The process `h` belongs to.
pub fn process_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// The windows owning `h`, nearest first.
pub fn owners(h: HWND) -> Vec<HWND> {
    let mut out: Vec<HWND> = Vec::new();
    let mut at = h;
    while let Ok(o) = unsafe { GetWindow(at, GW_OWNER) } {
        if o.is_invalid() || out.contains(&o) {
            break;
        }
        out.push(o);
        at = o;
    }
    out
}

/// A window on screen that another one owns: a dialog, a panel. Not the
/// click-through ones apps draw shadows and glows with.
pub fn is_dialog(h: HWND) -> bool {
    unsafe {
        IsWindowVisible(h).as_bool()
            && !IsIconic(h).as_bool()
            && GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid())
            && GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 == 0
            && !is_cloaked(h)
            && !is_ours(h)
    }
}

/// Whether `h` takes input: not blocked by a dialog.
pub fn is_enabled(h: HWND) -> bool {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(h) }.as_bool()
}

/// Whether the keyboard is with `h` or one of its dialogs.
pub fn has_focus(h: HWND) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    fg == h || owners(fg).contains(&h)
}

/// The app has stopped answering messages; anything synchronous would hang.
pub fn is_hung(h: HWND) -> bool {
    unsafe { IsHungAppWindow(h).as_bool() }
}

pub fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

pub fn title(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// Lowercase executable file name of the window's process; empty when the
/// process can't be opened (elevated apps).
pub fn exe_name(h: HWND) -> String {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(proc);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().unwrap_or("").to_lowercase()
    }
}

/// Turns a maximized window into a normal one that fills the same work
/// area, without visibly changing size. Waits for the app, so its new frame
/// can be read right after, unless it's hung (then it's queued); returns the
/// window's rect.
pub fn unmaximize(h: HWND) -> Option<RECT> {
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return None;
        }
        let work = mi.rcWork;
        let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
        if is_hung(h) {
            if !ShowWindowAsync(h, SW_SHOWNOACTIVATE).as_bool() {
                return None;
            }
            flags |= SWP_ASYNCWINDOWPOS;
        } else {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        let (w, hgt) = (work.right - work.left, work.bottom - work.top);
        let _ = SetWindowPos(h, None, work.left, work.top, w, hgt, flags);
        Some(work)
    }
}

/// The size the window has when not maximized.
pub fn normal_size(h: HWND) -> Option<(i32, i32)> {
    let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(h, &mut wp).ok()? };
    let r = wp.rcNormalPosition;
    (r.right > r.left && r.bottom > r.top).then_some((r.right - r.left, r.bottom - r.top))
}

/// The monitor a window at screen rect `r` fills as a maximized window
/// would: the size of its work area (give or take the invisible borders)
/// and on it. As (monitor, work area).
pub fn filled_monitor(r: &RECT) -> Option<(RECT, RECT)> {
    fills(r, &monitors())
}

/// Where a maximized window at screen rect `r` belongs on the monitor it
/// fills: its invisible borders hang off the work area evenly.
pub fn maximized_spot(r: &RECT) -> Option<(i32, i32)> {
    fills(r, &monitors()).map(|(_, work)| spot_on(r, &work))
}

/// Where to land a maximized window whose rect `r` is centred on the primary
/// monitor: there if it fits, otherwise on a monitor of its size.
pub fn maximized_home(r: &RECT) -> Option<(i32, i32)> {
    home_in(r, &monitors())
}

fn home_in(r: &RECT, mons: &[(RECT, RECT)]) -> Option<(i32, i32)> {
    let sized = |&(_, work): &(RECT, RECT)| same_size(r, &work);
    let (_, work) = fills(r, mons).or_else(|| mons.iter().copied().find(sized))?;
    Some(spot_on(r, &work))
}

fn spot_on(r: &RECT, work: &RECT) -> (i32, i32) {
    let over_w = (r.right - r.left) - (work.right - work.left);
    let over_h = (r.bottom - r.top) - (work.bottom - work.top);
    (work.left - over_w / 2, work.top - over_h / 2)
}

/// How far a window can be from filling a monitor (invisible borders, a
/// centred landing) and still count as filling it.
const FILL_SLACK: i32 = 40;

fn same_size(r: &RECT, work: &RECT) -> bool {
    ((r.right - r.left) - (work.right - work.left)).abs() <= FILL_SLACK
        && ((r.bottom - r.top) - (work.bottom - work.top)).abs() <= FILL_SLACK
}

fn fills(r: &RECT, mons: &[(RECT, RECT)]) -> Option<(RECT, RECT)> {
    const SLACK: i32 = FILL_SLACK;
    mons.iter().copied().find(|(mon, work)| {
        let inside = r.left >= mon.left - SLACK
            && r.top >= mon.top - SLACK
            && r.right <= mon.right + SLACK
            && r.bottom <= mon.bottom + SLACK;
        inside && same_size(r, work)
    })
}

/// Maximizes `h` on the monitor its screen rect `r` fills, as it was
/// before it went on the canvas; `normal` is its size from then, which it
/// gets back (centred) when it's restored. Returns false if it couldn't be
/// asked (a hung app), leaving it to the caller to just move it.
pub fn maximize_at(h: HWND, r: &RECT, normal: Option<(i32, i32)>) -> bool {
    if is_hung(h) {
        return false;
    }
    let Some((_, work)) = filled_monitor(r) else { return false };
    let (w, hgt) = normal.unwrap_or((r.right - r.left, r.bottom - r.top));
    let (w, hgt) = (w.min(work.right - work.left), hgt.min(work.bottom - work.top));
    let left = work.left + (work.right - work.left - w) / 2;
    let top = work.top + (work.bottom - work.top - hgt) / 2;
    // Placement is in workspace coordinates, relative to the primary work area.
    let origin = primary_work();
    let (left, top) = (left - origin.left, top - origin.top);
    let wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: SW_SHOWMAXIMIZED.0 as u32,
        rcNormalPosition: RECT { left, top, right: left + w, bottom: top + hgt },
        ..Default::default()
    };
    unsafe { SetWindowPlacement(h, &wp).is_ok() }
}

/// Restores a minimized window (queued to its thread). If it would come back
/// somewhere the user can't reach, it's also queued a move onto the screen.
pub fn restore(h: HWND) {
    unsafe {
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let stranded = GetWindowPlacement(h, &mut wp).is_ok()
            && !wp.flags.contains(WPF_RESTORETOMAXIMIZED)
            && !reachable(h, &workspace_to_screen(wp.rcNormalPosition));
        let _ = ShowWindowAsync(h, SW_RESTORE);
        if stranded {
            send_home(h, 0, false);
        }
    }
}

/// Placement rects are relative to the primary work area.
fn workspace_to_screen(r: RECT) -> RECT {
    let work = primary_work();
    RECT { left: r.left + work.left, top: r.top + work.top, right: r.right + work.left, bottom: r.bottom + work.top }
}

/// How far the window rect `r` reaches past what's drawn on each side
/// (left, top, right, bottom): the invisible resize borders.
pub fn frame_inset(h: HWND, r: &RECT) -> (f64, f64, f64, f64) {
    let mut f = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32)
    }
    .is_ok();
    let d = |v: i32| (v.clamp(0, 32)) as f64;
    if !ok || f.right <= f.left {
        return (0.0, 0.0, 0.0, 0.0);
    }
    (d(f.left - r.left), d(f.top - r.top), d(r.right - f.right), d(r.bottom - f.bottom))
}

/// Whether Windows acts on four-finger swipes itself (Settings > Bluetooth
/// & devices > Touchpad > Four-finger gestures; on unless set to Nothing).
/// Read at each swipe, so changing it needs no restart.
pub fn os_four_finger() -> bool {
    !windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad")
        .and_then(|k| k.get_u32("FourFingerSlideEnabled"))
        .is_ok_and(|v| v == 0)
}

/// Switches to the next virtual desktop to the right (or left), as
/// Ctrl+Win+Right (Left) does.
pub fn switch_desktop(right: bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_LEFT, VK_LWIN, VK_RIGHT};
    send_keys(&[VK_CONTROL, VK_LWIN], if right { VK_RIGHT } else { VK_LEFT });
}

/// Presses `key` with the `mods` held, as if typed.
pub fn send_keys(mods: &[windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY], key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let input = |vk: VIRTUAL_KEY, up: bool| {
        let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
        // Arrows are extended keys; without the flag they're the keypad's.
        if matches!(vk, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } } }
    };
    let mut inputs: Vec<INPUT> = mods.iter().map(|&m| input(m, false)).collect();
    inputs.push(input(key, false));
    inputs.push(input(key, true));
    inputs.extend(mods.iter().rev().map(|&m| input(m, true)));
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        log!("couldn't send keys ({sent} of {} sent)", inputs.len());
    }
}

/// Gives `h` the keyboard. Windows only lets the process with the last
/// input do that, so when the plain call is refused, borrow the foreground
/// thread's input state for a moment and ask again.
pub fn activate(h: HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    unsafe {
        // Blocked by a dialog: that's what has to be answered.
        let last = GetLastActivePopup(h);
        let blocked = !is_enabled(h) && last != h && IsWindowVisible(last).as_bool();
        let h = if blocked { last } else { h };
        if SetForegroundWindow(h).as_bool() {
            return;
        }
        // Attaching shares one input queue between the two threads until it's
        // undone: a hung foreground thread would then freeze ours, and a hung
        // target won't take focus anyway. The foreground may also be one of
        // our own windows (the overlay, settings), whose threads must never
        // be tied to each other.
        let fg = GetForegroundWindow();
        if fg.0.is_null() || is_hung(h) || is_hung(fg) {
            return;
        }
        let mut pid = 0;
        let theirs = GetWindowThreadProcessId(fg, Some(&mut pid));
        let ours = GetCurrentThreadId();
        if theirs != 0 && pid != GetCurrentProcessId() && AttachThreadInput(ours, theirs, true).as_bool() {
            let _ = SetForegroundWindow(h);
            let _ = AttachThreadInput(ours, theirs, false);
        }
    }
}

pub fn window_rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r).ok()? };
    Some(r)
}

/// Where the window's client area starts inside its window rect.
pub fn client_offset(h: HWND) -> (i32, i32) {
    let mut origin = POINT::default();
    match window_rect(h) {
        Some(r) if unsafe { ClientToScreen(h, &mut origin) }.as_bool() => (origin.x - r.left, origin.y - r.top),
        _ => (0, 0),
    }
}

// ---- reachability and rescue ------------------------------------------------

/// Title bar height and the caption buttons' width at 96 DPI: a window can
/// be dragged back by the part of its title bar left of the buttons.
const TITLE_H: i32 = 30;
const BUTTONS_W: i32 = 140;
/// How much of that grab strip must be on a monitor, at 96 DPI.
const GRAB_W: i32 = 100;
const GRAB_H: i32 = 8;

/// Each monitor's full rect and work area, physical pixels.
/// Whether any part of `r` is on a monitor (so the user can see it).
pub fn on_screen(r: &RECT) -> bool {
    monitors().iter().any(|(m, _)| r.left < m.right && m.left < r.right && r.top < m.bottom && m.top < r.bottom)
}

fn monitors() -> Vec<(RECT, RECT)> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<(RECT, RECT)>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            v.push((mi.rcMonitor, mi.rcWork));
        }
        true.into()
    }
    let mut v: Vec<(RECT, RECT)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// Connected monitors with their full/work rects and DPI scales, primary first.
pub fn monitor_infos() -> Vec<Monitor> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<Monitor>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            let scale = if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
                dx as f64 / 96.0
            } else {
                1.0
            };
            let mon = mi.rcMonitor;
            let work = mi.rcWork;
            v.push(Monitor {
                x: mon.left,
                y: mon.top,
                w: (mon.right - mon.left).max(1),
                h: (mon.bottom - mon.top).max(1),
                work_x: work.left,
                work_y: work.top,
                work_w: (work.right - work.left).max(1),
                work_h: (work.bottom - work.top).max(1),
                scale,
                primary: mi.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        true.into()
    }
    let mut v: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    if v.is_empty() {
        let work = primary_work();
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN).max(1), GetSystemMetrics(SM_CYSCREEN).max(1)) };
        v.push(Monitor {
            x: 0,
            y: 0,
            w: sw,
            h: sh,
            work_x: work.left,
            work_y: work.top,
            work_w: (work.right - work.left).max(1),
            work_h: (work.bottom - work.top).max(1),
            scale: 1.0,
            primary: true,
        });
    }
    v.sort_by_key(|m| (!m.primary, m.x, m.y));
    v
}

/// The work area of the monitor containing physical point `p` (nearest fallback).
pub fn monitor_work_at(p: (f64, f64)) -> RECT {
    let pt = POINT { x: p.0.round() as i32, y: p.1.round() as i32 };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let m = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            return mi.rcWork;
        }
    }
    primary_work()
}

/// Bounding box `(x, y, w, h)` of all monitors combined.
pub fn virtual_bounds(mons: &[Monitor]) -> (f64, f64, f64, f64) {
    let Some(first) = mons.first() else {
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN) as f64, GetSystemMetrics(SM_CYSCREEN) as f64) };
        return (0.0, 0.0, sw, sh);
    };
    let mut l = first.x;
    let mut t = first.y;
    let mut r = first.x + first.w;
    let mut b = first.y + first.h;
    for m in &mons[1..] {
        l = l.min(m.x);
        t = t.min(m.y);
        r = r.max(m.x + m.w);
        b = b.max(m.y + m.h);
    }
    (l as f64, t as f64, (r - l) as f64, (b - t) as f64)
}

/// Largest contiguous multi-monitor band without dead zones, falling back
/// to the primary monitor when monitors are staggered without a shared band.
pub fn overview_rect(mons: &[Monitor]) -> (f64, f64, f64, f64) {
    let Some(primary) = mons.iter().find(|m| m.primary).or_else(|| mons.first()) else {
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN) as f64, GetSystemMetrics(SM_CYSCREEN) as f64) };
        return (0.0, 0.0, sw, sh);
    };
    if mons.len() <= 1 {
        return primary.rect();
    }
    let min_h = mons.iter().map(|m| m.h as f64).fold(f64::MAX, f64::min);
    let top = mons.iter().map(|m| m.y).max().unwrap_or(0) as f64;
    let bot = mons.iter().map(|m| m.y + m.h).min().unwrap_or(0) as f64;
    if bot - top >= min_h * 0.5 {
        let mut by_x: Vec<&Monitor> = mons.iter().collect();
        by_x.sort_by_key(|m| m.x);
        let contiguous = by_x.windows(2).all(|w| w[0].x + w[0].w >= w[1].x);
        if contiguous {
            let min_x = by_x[0].x as f64;
            let max_x = by_x.iter().map(|m| m.x + m.w).max().unwrap_or(0) as f64;
            return (min_x, top, max_x - min_x, bot - top);
        }
    }
    let min_w = mons.iter().map(|m| m.w as f64).fold(f64::MAX, f64::min);
    let left = mons.iter().map(|m| m.x).max().unwrap_or(0) as f64;
    let right = mons.iter().map(|m| m.x + m.w).min().unwrap_or(0) as f64;
    if right - left >= min_w * 0.5 {
        let mut by_y: Vec<&Monitor> = mons.iter().collect();
        by_y.sort_by_key(|m| m.y);
        let contiguous = by_y.windows(2).all(|w| w[0].y + w[0].h >= w[1].y);
        if contiguous {
            let min_y = by_y[0].y as f64;
            let max_y = by_y.iter().map(|m| m.y + m.h).max().unwrap_or(0) as f64;
            return (left, min_y, right - left, max_y - min_y);
        }
    }
    primary.rect()
}

pub fn primary_work() -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            return mi.rcWork;
        }
        RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }
    }
}

/// Whether window `h` at `r` could be dragged back with the mouse: enough
/// of its title bar (left of the caption buttons) lies on some monitor's
/// work area, or it covers a whole monitor (fullscreen apps).
pub fn reachable(h: HWND, r: &RECT) -> bool {
    reachable_on(r, dpi_of(h), &monitors())
}

fn dpi_of(h: HWND) -> f64 {
    match unsafe { GetDpiForWindow(h) } {
        0 => 1.0,
        dpi => dpi as f64 / 96.0,
    }
}

fn reachable_on(r: &RECT, scale: f64, mons: &[(RECT, RECT)]) -> bool {
    let s = |v: i32| (v as f64 * scale).round() as i32;
    let grab_right = (r.right - s(BUTTONS_W)).max(r.left + s(GRAB_W));
    let strip = RECT { left: r.left, top: r.top, right: grab_right.min(r.right), bottom: r.top + s(TITLE_H) };
    let need_w = s(GRAB_W).min(strip.right - strip.left);
    mons.iter().any(|(mon, work)| {
        let covers = r.left <= mon.left && r.top <= mon.top && r.right >= mon.right && r.bottom >= mon.bottom;
        let w = strip.right.min(work.right) - strip.left.max(work.left);
        let h = strip.bottom.min(work.bottom) - strip.top.max(work.top);
        covers || (w >= need_w && h >= s(GRAB_H).min(strip.bottom - strip.top))
    })
}

/// Where the `n`th rescued window goes: cascaded from the top-left of the
/// primary work area.
fn rescue_spot(n: usize) -> (i32, i32) {
    let work = primary_work();
    let off = 40 + 32 * (n as i32 % 12);
    (work.left + off, work.top + off)
}

/// Moves `h` to the `n`th rescue spot. Unless `wait`, the move is queued to
/// the app, so it lands after any move already queued there. Returns the
/// spot.
pub fn send_home(h: HWND, n: usize, wait: bool) -> (i32, i32) {
    let (x, y) = rescue_spot(n);
    let mut flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
    if !wait {
        flags |= SWP_ASYNCWINDOWPOS;
    }
    unsafe {
        // A maximized window parked on the canvas: at the rescue spot it
        // would hang off the screen, so it goes back to its normal size.
        if IsZoomed(h).as_bool() && IsWindowVisible(h).as_bool() {
            if wait {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE);
            }
        }
        let _ = SetWindowPos(h, None, x, y, 0, 0, flags);
    }
    (x, y)
}

/// Brings every window the user couldn't reach back onto the primary
/// monitor: on-screen app windows, minimized and cloaked ones (judged by
/// where they'd restore to), and anything we recorded parking off-screen,
/// even if it's hidden now. Stateless apart from that record, so the
/// watchdog and the `rescue` CLI can run it after we're gone.
pub fn rescue_all() -> usize {
    lower_raised();
    let parked = load_parked();
    let mons = monitors();
    let mut n = 0;
    for h in top_level() {
        if is_ours(h) {
            continue;
        }
        let recorded = parked.contains(&(h.0 as isize));
        let candidate = recorded
            || (unsafe { IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() } && is_app_like(h));
        if candidate && rescue_one(h, n, &mons) {
            n += 1;
        }
    }
    n
}

fn rescue_one(h: HWND, n: usize, mons: &[(RECT, RECT)]) -> bool {
    let scale = dpi_of(h);
    unsafe {
        if IsIconic(h).as_bool() {
            // Judge (and fix) where it will restore to. Placement is in
            // workspace coordinates, relative to the primary work area.
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(h, &mut wp).is_err() {
                return false;
            }
            let work = primary_work();
            let r = wp.rcNormalPosition;
            if reachable_on(&workspace_to_screen(r), scale, mons) || is_hung(h) {
                return false;
            }
            let (x, y) = rescue_spot(n);
            let (x, y) = (x - work.left, y - work.top);
            wp.rcNormalPosition = RECT { left: x, top: y, right: x + r.right - r.left, bottom: y + r.bottom - r.top };
            wp.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
            return SetWindowPlacement(h, &wp).is_ok();
        }
        let Some(r) = window_rect(h) else { return false };
        if reachable_on(&r, scale, mons) {
            return false;
        }
        // No SWP_SHOWWINDOW: a hidden window stays hidden, just reachable.
        send_home(h, n, false);
        true
    }
}

// ---- the parked record ----------------------------------------------------------

fn parked_path() -> PathBuf {
    data_dir().join("parked.txt")
}

/// HWNDs we last left somewhere unreachable, one per line.
fn load_parked() -> HashSet<isize> {
    std::fs::read_to_string(parked_path())
        .map(|s| s.lines().filter_map(|l| l.trim().parse().ok()).collect())
        .unwrap_or_default()
}

/// Records the windows we've parked off-screen, so a rescue finds them even
/// once they're hidden (apps that close to the tray).
pub fn save_parked(parked: &HashSet<isize>) {
    let path = parked_path();
    let live: Vec<String> = parked
        .iter()
        .filter(|&&id| unsafe { IsWindow(Some(HWND(id as *mut _))).as_bool() })
        .map(|id| id.to_string())
        .collect();
    let result = if live.is_empty() {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        crate::settings::write_whole(&path, &live.join("\n"))
    };
    if let Err(e) = result {
        log!("couldn't update {}: {e}", path.display());
    }
}

pub fn clear_parked() {
    save_parked(&HashSet::new());
    save_raised(&HashSet::new());
}

fn raised_path() -> PathBuf {
    data_dir().join("raised.txt")
}

/// Records the windows we made topmost (picture in picture), so a rescue
/// puts them back to normal even after a crash.
pub fn save_raised(raised: &HashSet<isize>) {
    let path = raised_path();
    let result = if raised.is_empty() {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        crate::settings::write_whole(&path, &raised.iter().map(|id| id.to_string()).collect::<Vec<_>>().join("\n"))
    };
    if let Err(e) = result {
        log!("couldn't update {}: {e}", path.display());
    }
}

/// Windows recorded as made topmost by us go back to normal.
fn lower_raised() {
    let raised: Vec<isize> = std::fs::read_to_string(raised_path())
        .map(|s| s.lines().filter_map(|l| l.trim().parse().ok()).collect())
        .unwrap_or_default();
    for id in raised {
        let h = HWND(id as *mut _);
        unsafe {
            if IsWindow(Some(h)).as_bool() && !is_ours(h) {
                let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, w: i32, h: i32) -> RECT {
        RECT { left: l, top: t, right: l + w, bottom: t + h }
    }

    /// 1920x1080 primary with a taskbar, plus a monitor above-right of it.
    fn mons() -> Vec<(RECT, RECT)> {
        vec![
            (rect(0, 0, 1920, 1080), rect(0, 0, 1920, 1032)),
            (rect(1920, -1080, 1920, 1080), rect(1920, -1080, 1920, 1080)),
        ]
    }

    #[test]
    fn on_screen_windows_are_reachable() {
        assert!(reachable_on(&rect(100, 100, 800, 600), 1.0, &mons()));
        // Maximized: the invisible borders hang off every edge.
        assert!(reachable_on(&rect(-8, -8, 1936, 1056), 1.0, &mons()));
        // Fullscreen covers the taskbar too.
        assert!(reachable_on(&rect(0, 0, 1920, 1080), 1.0, &mons()));
        assert!(reachable_on(&rect(2000, -900, 800, 600), 1.0, &mons()));
    }

    #[test]
    fn title_bar_off_screen_is_unreachable() {
        // Client area peeks in from the top, caption above the screen.
        assert!(!reachable_on(&rect(200, -560, 800, 600), 1.0, &mons()));
        // Off the left edge with only the caption buttons showing.
        assert!(!reachable_on(&rect(-700, 100, 800, 600), 1.0, &mons()));
        // In the bounding box of both monitors but on neither.
        assert!(!reachable_on(&rect(2000, 200, 800, 600), 1.0, &mons()));
        assert!(!reachable_on(&rect(-12000, 300, 800, 600), 1.0, &mons()));
    }

    #[test]
    fn a_screen_sized_window_fills_its_monitor() {
        let m = mons();
        // Exactly the work area, or with invisible borders hanging off.
        assert_eq!(fills(&rect(0, 0, 1920, 1032), &m).map(|f| f.0), Some(m[0].0));
        assert!(fills(&rect(-8, -8, 1936, 1048), &m).is_some());
        // Centred on the screen rather than pinned to the work area's top.
        assert!(fills(&rect(0, 24, 1920, 1032), &m).is_some());
        assert_eq!(fills(&rect(1920, -1080, 1920, 1080), &m).map(|f| f.0), Some(m[1].0));
        // Half a screen, or a screen-sized window off to the side, doesn't.
        assert!(fills(&rect(0, 0, 960, 1032), &m).is_none());
        assert!(fills(&rect(900, 0, 1920, 1032), &m).is_none());
        assert!(fills(&rect(-5000, 0, 1920, 1032), &m).is_none());
    }

    #[test]
    fn maximized_windows_land_exactly_on_the_work_area() {
        let m = mons();
        // Centred on the primary monitor, borders hanging off: 8 px each way.
        assert_eq!(home_in(&rect(0, 8, 1936, 1048), &m), Some((-8, -8)));
        // Chrome's 7 px borders.
        assert_eq!(home_in(&rect(0, 8, 1934, 1046), &m), Some((-7, -7)));
        // A normal window the size of the work area, saved as maximized.
        assert_eq!(home_in(&rect(0, 24, 1920, 1032), &m), Some((0, 0)));
        // Sized for the other monitor: that's where it goes.
        assert_eq!(home_in(&rect(0, -8, 1936, 1096), &m), Some((1912, -1088)));
        // Fits no monitor.
        assert_eq!(home_in(&rect(0, 0, 800, 600), &m), None);
    }

    #[test]
    fn launcher_bars_have_no_chrome() {
        // Raycast's open bar: visible, clipping, nothing else.
        assert!(chromeless(0x1600_0000));
        assert!(chromeless(WS_POPUP.0 | WS_VISIBLE.0));
        // Ordinary and frameless app windows keep a border or a minimize box.
        assert!(!chromeless(WS_OVERLAPPEDWINDOW.0));
        assert!(!chromeless(WS_POPUP.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0));
        assert!(!chromeless(WS_POPUP.0 | WS_MINIMIZEBOX.0));
        assert!(!chromeless(WS_CAPTION.0));
    }

    #[test]
    fn grab_strip_scales_with_dpi() {
        // 150 px of title bar showing: enough at 100%, not at 200%.
        let r = rect(1920 - 150, 100, 800, 600);
        assert!(reachable_on(&r, 1.0, &mons()[..1]));
        assert!(!reachable_on(&r, 2.0, &mons()[..1]));
    }

    fn mon(x: i32, y: i32, w: i32, h: i32, primary: bool) -> Monitor {
        Monitor { x, y, w, h, work_x: x, work_y: y, work_w: w, work_h: h, scale: 1.0, primary }
    }

    #[test]
    fn virtual_and_overview_rects_cover_side_by_side_and_stacked() {
        let side = vec![mon(0, 0, 1920, 1080, true), mon(1920, 0, 1920, 1080, false)];
        assert_eq!(virtual_bounds(&side), (0.0, 0.0, 3840.0, 1080.0));
        assert_eq!(overview_rect(&side), (0.0, 0.0, 3840.0, 1080.0));

        let mixed = vec![mon(0, 0, 1920, 1080, true), mon(-2560, -180, 2560, 1440, false)];
        assert_eq!(virtual_bounds(&mixed), (-2560.0, -180.0, 4480.0, 1440.0));
        assert_eq!(overview_rect(&mixed), (-2560.0, 0.0, 4480.0, 1080.0));

        let stacked = vec![mon(0, 0, 1920, 1080, true), mon(0, -1080, 1920, 1080, false)];
        assert_eq!(overview_rect(&stacked), (0.0, -1080.0, 1920.0, 2160.0));

        // Diagonal monitors with no shared band fall back to primary.
        let diag = vec![mon(0, 0, 1920, 1080, true), mon(1920, -1080, 1920, 1080, false)];
        assert_eq!(overview_rect(&diag), (0.0, 0.0, 1920.0, 1080.0));
    }
}
