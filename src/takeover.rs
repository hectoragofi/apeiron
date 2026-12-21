//! The system settings Apeiron changes while it runs, and putting them back.
//!
//! Two features change things outside Apeiron's own windows: the desktop on
//! the canvas hides Explorer's desktop icons, and takeover mode auto-hides
//! the taskbar and turns Windows' own three- and four-finger touchpad
//! gestures off (so they reach Apeiron). Before anything is changed its
//! original value is written to `%APPDATA%\Apeiron\takeover.json`, so it can
//! be put back on quit, on pause, by the watchdog after a crash, on the next
//! start, and by `apeiron rescue`. A value is only ever recorded once: a
//! second change (after a crash, say) must not record our own value as the
//! original.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::settings::data_dir;

/// Touchpad values takeover mode sets to "Nothing" (0).
pub const TOUCHPAD_VALUES: [&str; 4] =
    ["ThreeFingerSlideEnabled", "ThreeFingerTapEnabled", "FourFingerSlideEnabled", "FourFingerTapEnabled"];
const TOUCHPAD_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad";

/// The taskbar's auto-hide bit (`ABS_AUTOHIDE`).
const ABS_AUTOHIDE: u32 = 1;

/// What was changed, with the value from before.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    /// Explorer's desktop icons were showing and we hid them.
    pub desktop_icons: bool,
    /// The taskbar's state (`ABS_*` bits) before we set auto-hide.
    pub taskbar: Option<u32>,
    /// Touchpad values before we changed them; `None` means it wasn't set.
    pub touchpad: BTreeMap<String, Option<u32>>,
}

/// One thing to put back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    ShowDesktopIcons,
    Taskbar(u32),
    SetTouchpad(String, u32),
    DeleteTouchpad(String),
}

impl Record {
    pub fn is_empty(&self) -> bool {
        *self == Record::default()
    }

    /// Notes the taskbar's original state, unless one is already noted.
    pub fn note_taskbar(&mut self, original: u32) {
        self.taskbar.get_or_insert(original);
    }

    /// Notes a touchpad value's original, unless one is already noted.
    pub fn note_touchpad(&mut self, name: &str, original: Option<u32>) {
        self.touchpad.entry(name.to_string()).or_insert(original);
    }

    /// Everything to undo, in order.
    pub fn steps(&self) -> Vec<Step> {
        let mut out = Vec::new();
        if self.desktop_icons {
            out.push(Step::ShowDesktopIcons);
        }
        if let Some(t) = self.taskbar {
            out.push(Step::Taskbar(t));
        }
        for (name, v) in &self.touchpad {
            out.push(match v {
                Some(v) => Step::SetTouchpad(name.clone(), *v),
                None => Step::DeleteTouchpad(name.clone()),
            });
        }
        out
    }

    /// The takeover part (taskbar and touchpad), taken out.
    fn take_takeover(&mut self) -> Record {
        Record { desktop_icons: false, taskbar: self.taskbar.take(), touchpad: std::mem::take(&mut self.touchpad) }
    }

    fn load_from(path: &Path) -> Record {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    /// Written beside and renamed over; an empty record removes the file.
    fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if self.is_empty() {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)
    }
}

fn path() -> PathBuf {
    data_dir().join("takeover.json")
}

/// Changes and restores never interleave (the engine, the panic hook and
/// the quit path can all get here).
static LOCK: Mutex<()> = Mutex::new(());

/// What's wanted now. Changes only what differs from what's applied.
pub fn apply(hide_icons: bool, takeover: bool) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = path();
    let mut rec = Record::load_from(&path);
    let save = |rec: &Record| match rec.save_to(&path) {
        Ok(()) => true,
        Err(e) => {
            log!("takeover: couldn't write takeover.json: {e}");
            false
        }
    };

    if hide_icons {
        // Looked at even when recorded: a restarted Explorer shows them again.
        if explorer_icons_visible() == Some(true) {
            // Recorded first: if we die right after hiding, they come back.
            // What can't be recorded (a full disk) is left as it is.
            let had = std::mem::replace(&mut rec.desktop_icons, true);
            if had || save(&rec) {
                set_explorer_icons(false);
                log!("desktop: Explorer's desktop icons hidden");
            } else {
                rec.desktop_icons = false;
            }
        }
    } else if rec.desktop_icons {
        set_explorer_icons(true);
        rec.desktop_icons = false;
        save(&rec);
    }

    let on = rec.taskbar.is_some() || !rec.touchpad.is_empty();
    if takeover && !on {
        if let Some(state) = taskbar_state() {
            rec.note_taskbar(state);
        }
        for name in TOUCHPAD_VALUES {
            rec.note_touchpad(name, touchpad_value(name));
        }
        if !save(&rec) {
            log!("takeover: left off, the settings to put back couldn't be recorded");
            return;
        }
        if let Some(state) = rec.taskbar {
            set_taskbar_state(state | ABS_AUTOHIDE);
        }
        for name in TOUCHPAD_VALUES {
            set_touchpad_value(name, Some(0));
        }
        apply_touchpad();
        log!("takeover: on (taskbar auto-hides, Windows' touchpad gestures off)");
    } else if !takeover && on {
        let undo = rec.take_takeover();
        run(&undo.steps());
        save(&rec);
        log!("takeover: off, settings put back");
    }
}

/// Puts back everything recorded and forgets the record. Safe from any
/// process (the watchdog, `rescue`) and to call more than once.
pub fn restore_all() {
    // Also runs from the panic hook, maybe on the thread holding the lock.
    let mut guard = None;
    for _ in 0..50 {
        match LOCK.try_lock() {
            Ok(g) => guard = Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => guard = Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
        }
        break;
    }
    let _g = guard;
    let path = path();
    let rec = Record::load_from(&path);
    if rec.is_empty() {
        return;
    }
    run(&rec.steps());
    if let Err(e) = Record::default().save_to(&path) {
        log!("takeover: couldn't remove takeover.json: {e}");
    }
    log!("takeover: system settings put back");
}

fn run(steps: &[Step]) {
    let mut touchpad = false;
    for step in steps {
        match step {
            Step::ShowDesktopIcons => set_explorer_icons(true),
            Step::Taskbar(state) => set_taskbar_state(*state),
            Step::SetTouchpad(name, v) => {
                set_touchpad_value(name, Some(*v));
                touchpad = true;
            }
            Step::DeleteTouchpad(name) => {
                set_touchpad_value(name, None);
                touchpad = true;
            }
        }
    }
    if touchpad {
        apply_touchpad();
    }
}

// ---- Explorer's desktop icons -----------------------------------------------

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The list view Explorer draws the desktop icons with. It lives under
/// Progman, or under a WorkerW once a wallpaper slideshow has started.
fn explorer_list_view() -> Option<HWND> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null()).ok();
        let mut view = progman.and_then(|p| FindWindowExW(Some(p), None, w!("SHELLDLL_DefView"), PCWSTR::null()).ok());
        if view.is_none() {
            let mut after: Option<HWND> = None;
            while let Ok(worker) = FindWindowExW(None, after, w!("WorkerW"), PCWSTR::null()) {
                if let Ok(v) = FindWindowExW(Some(worker), None, w!("SHELLDLL_DefView"), PCWSTR::null()) {
                    view = Some(v);
                    break;
                }
                after = Some(worker);
            }
        }
        FindWindowExW(view, None, w!("SysListView32"), PCWSTR::null()).ok()
    }
}

fn explorer_icons_visible() -> Option<bool> {
    explorer_list_view().map(|lv| unsafe { IsWindowVisible(lv).as_bool() })
}

/// Shows or hides the list view itself. Nothing is saved by Explorer, so a
/// restarted Explorer shows its icons again regardless.
fn set_explorer_icons(show: bool) {
    match explorer_list_view() {
        Some(lv) => unsafe {
            let _ = ShowWindow(lv, if show { SW_SHOW } else { SW_HIDE });
        },
        None => log!("desktop: couldn't find Explorer's desktop icons"),
    }
}

// ---- the taskbar ------------------------------------------------------------

use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, APPBARDATA};

fn appbar() -> APPBARDATA {
    let taskbar = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }.unwrap_or_default();
    APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: taskbar, ..Default::default() }
}

fn taskbar_state() -> Option<u32> {
    let mut abd = appbar();
    if abd.hWnd.is_invalid() {
        log!("takeover: no taskbar found");
        return None;
    }
    Some(unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) } as u32)
}

fn set_taskbar_state(state: u32) {
    let mut abd = appbar();
    abd.lParam = LPARAM(state as isize);
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut abd);
    }
}

// ---- touchpad gestures ----------------------------------------------------------

fn touchpad_value(name: &str) -> Option<u32> {
    windows_registry::CURRENT_USER.open(TOUCHPAD_KEY).and_then(|k| k.get_u32(name)).ok()
}

fn set_touchpad_value(name: &str, v: Option<u32>) {
    let done = windows_registry::CURRENT_USER.create(TOUCHPAD_KEY).and_then(|k| match v {
        Some(v) => k.set_u32(name, v),
        None => {
            // Already gone is fine.
            let _ = k.remove_value(name);
            Ok(())
        }
    });
    if let Err(e) = done {
        log!("takeover: couldn't set touchpad value {name}: {e}");
    }
}

/// Explorer caches the touchpad settings and only reads the registry again
/// when told to, through its (undocumented) immersive settings cache: the
/// same call the Settings app makes. Without it the change waits for the
/// next sign-in. Best effort.
fn apply_touchpad() {
    use windows::core::{Interface, GUID};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IServiceProvider, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED};

    const CLSID_IMMERSIVE_SHELL: GUID = GUID::from_u128(0xc2f03a33_21f5_47fa_b4bb_156362a2f239);
    const SID_SETTINGS_CACHE: GUID = GUID::from_u128(0x53660488_8855_460b_a9ab_5cfc6b5012ca);
    const IID_SETTINGS_CACHE: GUID = GUID::from_u128(0x4214f6fa_eb36_4e2f_9ca2_23fdc1832df7);
    // Setting ids: three-finger tap, four-finger tap, three-finger slide,
    // four-finger slide (Windows 11 24H2/25H2).
    const IDS: [u32; 4] = [0x0F, 0x10, 0x11, 0x12];

    unsafe {
        // Harmless if this thread already has COM in some mode.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let provider: IServiceProvider = match CoCreateInstance(&CLSID_IMMERSIVE_SHELL, None, CLSCTX_LOCAL_SERVER) {
            Ok(p) => p,
            Err(e) => {
                log!("takeover: touchpad change waits for the next sign-in ({e})");
                return;
            }
        };
        let mut cache: *mut std::ffi::c_void = std::ptr::null_mut();
        let qs = (provider.vtable().QueryService)(provider.as_raw(), &SID_SETTINGS_CACHE, &IID_SETTINGS_CACHE, &mut cache);
        if qs.is_err() || cache.is_null() {
            log!("takeover: touchpad change waits for the next sign-in ({qs:?})");
            return;
        }
        // IUnknown's three slots, then OnSettingChanged(id).
        type OnSettingChanged = unsafe extern "system" fn(*mut std::ffi::c_void, u32) -> windows::core::HRESULT;
        type Release = unsafe extern "system" fn(*mut std::ffi::c_void) -> u32;
        let vtable = *(cache as *const *const *const std::ffi::c_void);
        let changed: OnSettingChanged = std::mem::transmute(*vtable.add(3));
        for id in IDS {
            let _ = changed(cache, id);
        }
        let release: Release = std::mem::transmute(*vtable.add(2));
        release(cache);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn originals_are_recorded_once() {
        let mut r = Record::default();
        r.note_taskbar(2);
        r.note_taskbar(3);
        r.note_touchpad("ThreeFingerSlideEnabled", Some(1));
        r.note_touchpad("ThreeFingerSlideEnabled", Some(0));
        r.note_touchpad("FourFingerTapEnabled", None);
        r.note_touchpad("FourFingerTapEnabled", Some(0));
        assert_eq!(r.taskbar, Some(2));
        assert_eq!(r.touchpad["ThreeFingerSlideEnabled"], Some(1));
        assert_eq!(r.touchpad["FourFingerTapEnabled"], None);
    }

    #[test]
    fn steps_put_everything_back() {
        let mut r = Record { desktop_icons: true, ..Record::default() };
        r.note_taskbar(2);
        r.note_touchpad("ThreeFingerTapEnabled", Some(1));
        r.note_touchpad("FourFingerTapEnabled", None);
        assert_eq!(
            r.steps(),
            vec![
                Step::ShowDesktopIcons,
                Step::Taskbar(2),
                Step::DeleteTouchpad("FourFingerTapEnabled".into()),
                Step::SetTouchpad("ThreeFingerTapEnabled".into(), 1),
            ]
        );
        assert!(Record::default().steps().is_empty());
    }

    #[test]
    fn takeover_part_comes_out_alone() {
        let mut r = Record { desktop_icons: true, ..Record::default() };
        r.note_taskbar(0);
        r.note_touchpad("ThreeFingerSlideEnabled", Some(2));
        let t = r.take_takeover();
        assert_eq!(t.steps(), vec![Step::Taskbar(0), Step::SetTouchpad("ThreeFingerSlideEnabled".into(), 2)]);
        assert_eq!(r, Record { desktop_icons: true, ..Record::default() });
    }

    #[test]
    fn file_round_trips_and_empty_removes_it() {
        let dir = std::env::temp_dir().join(format!("apeiron-test-takeover-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("takeover.json");
        assert_eq!(Record::load_from(&path), Record::default());
        let mut r = Record { desktop_icons: true, ..Record::default() };
        r.note_taskbar(2);
        r.note_touchpad("FourFingerSlideEnabled", None);
        r.save_to(&path).unwrap();
        assert_eq!(Record::load_from(&path), r);
        Record::default().save_to(&path).unwrap();
        assert!(!path.exists());
        // Removing a file that's already gone is fine.
        Record::default().save_to(&path).unwrap();
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Record::load_from(&path), Record::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
