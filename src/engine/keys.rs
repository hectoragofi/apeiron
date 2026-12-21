//! The keyboard: global shortcuts (rebindable in settings) and the Alt+Tab
//! window switcher.
//!
//! Alt+Tab can't be taken with `RegisterHotKey`, so a low-level keyboard
//! hook watches for it on a thread of its own: the engine thread sometimes
//! waits on other apps, and a hook that answers late gets dropped by
//! Windows. The hook only posts messages to the engine.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use std::sync::atomic::AtomicU16;

use super::placement::Place;
use super::{
    HOTKEY_FIND, HOTKEY_MANUAL, HOTKEY_NEXT_TAB, HOTKEY_OVERVIEW, HOTKEY_PIP, HOTKEY_PLACE_0, HOTKEY_PREV_TAB, HOTKEY_QUIT,
    HOTKEY_SETTINGS, HOTKEY_SLOT_1, HOTKEY_SLOT_SAVE, HOTKEY_TAB_1, HOTKEY_TIDY, WM_APP_SLOT, WM_APP_SWITCH,
    WM_APP_SWITCH_END, WM_APP_TYPE,
};
use crate::settings::Settings;

/// Switcher messages' `wparam`.
pub const STEP_NEXT: usize = 0;
pub const STEP_BACK: usize = 1;
pub const END_ACCEPT: usize = 1;
pub const END_CANCEL: usize = 0;

/// Alt+Tab is ours (setting on, not paused).
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Alt is held and Tab was pressed: the switcher is running.
static SWITCHING: AtomicBool = AtomicBool::new(false);
static ENGINE: AtomicIsize = AtomicIsize::new(0);

/// An unassigned virtual key, tapped when the switcher starts so the Alt
/// release that ends it doesn't open the app's menu bar.
const VK_MASK: u16 = 0xE8;

pub fn set_switcher_enabled(on: bool) {
    ENABLED.store(on, Ordering::Release);
    if !on {
        SWITCHING.store(false, Ordering::Release);
    }
}

/// The shortcuts as set, with the names of any Windows refused (another app
/// has them). Unregisters the old ones first; with `suspended`, registers
/// nothing (the settings window is recording a new one).
pub fn register_hotkeys(hwnd: HWND, s: &Settings, suspended: bool) -> Vec<String> {
    let mut bindings = vec![
        (HOTKEY_OVERVIEW, s.key_overview.clone(), s.key_overview.clone()),
        (HOTKEY_FIND, s.key_find.clone(), s.key_find.clone()),
        (HOTKEY_TIDY, s.key_tidy.clone(), s.key_tidy.clone()),
        (HOTKEY_QUIT, s.key_quit.clone(), s.key_quit.clone()),
        (HOTKEY_NEXT_TAB, s.key_next_tab.clone(), s.key_next_tab.clone()),
        (HOTKEY_PREV_TAB, s.key_prev_tab.clone(), s.key_prev_tab.clone()),
        (HOTKEY_SETTINGS, s.key_settings.clone(), s.key_settings.clone()),
        (HOTKEY_MANUAL, s.key_manual.clone(), s.key_manual.clone()),
        (HOTKEY_PIP, s.key_pip.clone(), s.key_pip.clone()),
    ];
    // One setting, nine keys: its modifiers with 1 to 9. A refusal is
    // reported under the setting.
    for n in 1..=9 {
        let key = crate::hotkey::with_key(&s.key_tab_n, &n.to_string());
        bindings.push((HOTKEY_TAB_1 + n - 1, key, s.key_tab_n.clone()));
    }
    for (k, &p) in Place::ALL.iter().enumerate() {
        bindings.push((HOTKEY_PLACE_0 + k as i32, s.key_place(p).clone(), s.key_place(p).clone()));
    }
    bindings.push((HOTKEY_SLOT_SAVE, s.key_layout_save.clone(), s.key_layout_save.clone()));
    for n in 1..=9 {
        let key = crate::hotkey::with_key(&s.key_layout_n, &n.to_string());
        bindings.push((HOTKEY_SLOT_1 + n - 1, key, s.key_layout_n.clone()));
    }
    let mut failed = Vec::new();
    let mut altgr_keys = Vec::new();
    for (id, key, setting) in bindings {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), id);
        }
        if suspended {
            continue;
        }
        let Some((mods, vk)) = crate::hotkey::parse(&key) else { continue };
        let mods = HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT;
        if mods.contains(MOD_CONTROL | MOD_ALT) {
            altgr_keys.push((id, mods, vk));
        }
        if let Err(e) = unsafe { RegisterHotKey(Some(hwnd), id, mods, vk) } {
            altgr_keys.retain(|k| k.0 != id);
            log!("warning: couldn't register {key}: {}", e.message());
            if !failed.contains(&setting) {
                failed.push(setting);
            }
        }
    }
    ALTGR_KEYS.set(altgr_keys);
    if ALTGR.load(Ordering::Acquire) {
        altgr_held(hwnd, true);
    }
    failed
}

// ---- AltGr -------------------------------------------------------------------

/// AltGr is held, on a layout that has one.
static ALTGR: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The registered shortcuts AltGr would set off (the engine's thread).
    static ALTGR_KEYS: std::cell::RefCell<Vec<(i32, HOT_KEY_MODIFIERS, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Windows turns AltGr into Ctrl+Alt, so on most European layouts typing
/// @, € or { would set off a Ctrl+Alt shortcut instead. While AltGr is held
/// those shortcuts are let go; the left Ctrl and Alt keys still work them.
pub fn altgr_held(hwnd: HWND, held: bool) {
    ALTGR_KEYS.with_borrow(|keys| {
        for &(id, mods, vk) in keys {
            unsafe {
                let _ = if held { UnregisterHotKey(Some(hwnd), id) } else { RegisterHotKey(Some(hwnd), id, mods, vk) };
            }
        }
    });
}

/// The scan code of the left Ctrl press Windows makes up when AltGr goes
/// down. Layouts without an AltGr never send it.
const ALTGR_CTRL: u32 = 0x21D;

/// Watches AltGr go down and up. Never swallows anything.
fn watch_altgr(k: &KBDLLHOOKSTRUCT, msg: u32) {
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    let held = if vk == VK_LCONTROL && k.scanCode == ALTGR_CTRL {
        down
    } else {
        // Its release went to a screen we don't see (the lock screen, an
        // administrator prompt).
        let up = vk != VK_RMENU && unsafe { GetAsyncKeyState(VK_RMENU.0 as i32) } >= 0;
        ALTGR.load(Ordering::Acquire) && !up
    };
    if ALTGR.swap(held, Ordering::AcqRel) != held {
        post(super::WM_APP_ALTGR, held as usize);
    }
}

/// Starts the hook thread; switcher messages go to `engine`.
pub fn spawn_hook(engine: HWND) {
    ENGINE.store(engine.0 as isize, Ordering::Release);
    let started = std::thread::Builder::new().name("keys".into()).spawn(|| unsafe {
        let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0) {
            Ok(h) => h,
            Err(e) => {
                log!("warning: no Alt+Tab switcher: {}", e.message());
                return;
            }
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
    });
    if let Err(e) = started {
        log!("warning: no keyboard thread: {e}");
    }
}

fn post(msg: u32, wp: usize) {
    post_lp(msg, wp, 0);
}

fn post_lp(msg: u32, wp: usize, lp: isize) {
    let hwnd = HWND(ENGINE.load(Ordering::Acquire) as *mut _);
    unsafe {
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(wp), LPARAM(lp));
    }
}

fn tap_mask_key() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(VK_MASK), dwFlags: flags, ..Default::default() } },
    };
    unsafe {
        SendInput(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)], std::mem::size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        watch_altgr(k, wp.0 as u32);
        if takeover(k, wp.0 as u32) {
            return LRESULT(1);
        }
        if slot_key(k, wp.0 as u32) {
            return LRESULT(1);
        }
        if launcher(k, wp.0 as u32) {
            return LRESULT(1);
        }
        if peek(k, wp.0 as u32) {
            return LRESULT(1);
        }
        if ENABLED.load(Ordering::Acquire) && handle(k, wp.0 as u32) == Some(true) {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

// ---- takeover mode ---------------------------------------------------------

/// `WM_APP_TAKEOVER` codes.
pub const TAKEOVER_TAB: usize = 0;
pub const TAKEOVER_D: usize = 1;

/// Takeover mode is on: Win+Tab and Win+D are Apeiron's.
static TAKEOVER: AtomicBool = AtomicBool::new(false);
/// The key (Tab or D) whose press was taken, so its release is too.
static TAKEN: AtomicU8 = AtomicU8::new(0);

pub fn set_takeover(on: bool) {
    TAKEOVER.store(on, Ordering::Release);
}

/// In takeover mode, Win+Tab opens the overview and Win+D shows the
/// canvas desktop instead of Windows' own. True swallows the key.
fn takeover(k: &KBDLLHOOKSTRUCT, msg: u32) -> bool {
    if k.dwExtraInfo == OWN_KEYS || k.flags.contains(LLKHF_INJECTED) {
        return false;
    }
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    if !down {
        // The release of a key whose press was taken.
        return TAKEN.compare_exchange(vk.0 as u8, 0, Ordering::AcqRel, Ordering::Acquire).is_ok();
    }
    if !TAKEOVER.load(Ordering::Acquire) || !matches!(vk, VK_TAB | VK_D) {
        return false;
    }
    let held = |v: VIRTUAL_KEY| unsafe { GetAsyncKeyState(v.0 as i32) } < 0;
    if !(held(VK_LWIN) || held(VK_RWIN)) || [VK_CONTROL, VK_MENU, VK_SHIFT].into_iter().any(held) {
        return false;
    }
    // Not a lone tap of the Windows key any more (see `launcher`).
    WIN.store(2, Ordering::Release);
    // Auto-repeat: still ours, but only the first press acts.
    if TAKEN.swap(vk.0 as u8, Ordering::AcqRel) != vk.0 as u8 {
        // Windows saw the Windows key go down and nothing else: it would
        // open Start when it comes up. An unassigned key in between stops that.
        send_keys(&[(VIRTUAL_KEY(VK_MASK), false), (VIRTUAL_KEY(VK_MASK), true)]);
        post(super::WM_APP_TAKEOVER, if vk == VK_TAB { TAKEOVER_TAB } else { TAKEOVER_D });
    }
    true
}

// ---- the launcher ----------------------------------------------------------

/// `WM_APP_TYPE` codes: a character typed (in `lparam`), an editing key
/// for the search, or a lone tap of the Windows key.
pub const TYPE_CHAR: usize = 0;
pub const TYPE_BACK: usize = 1;
pub const TYPE_ENTER: usize = 2;
pub const TYPE_ESC: usize = 3;
pub const TYPE_UP: usize = 4;
pub const TYPE_DOWN: usize = 5;
pub const TYPE_WIN: usize = 6;

/// The overview is up with the pointer on empty canvas: typing searches.
static TYPE_ARMED: AtomicBool = AtomicBool::new(false);
/// The search was opened from here and the panel doesn't have the keyboard
/// yet: keys keep coming this way until it does (or the search closes).
static CAPTURING: AtomicBool = AtomicBool::new(false);
/// The overview is up: a lone Windows key tap opens the search.
static WIN_ARMED: AtomicBool = AtomicBool::new(false);
/// The Windows key: 0 up, 1 down on its own, 2 down with another key.
static WIN: AtomicU8 = AtomicU8::new(0);
/// The overlays. Typing only searches with the pointer over one of them, not
/// over an app on a display whose overlay isn't up.
const MAX_OVERLAYS: usize = 8;
static OVERLAYS: [AtomicIsize; MAX_OVERLAYS] = [const { AtomicIsize::new(0) }; MAX_OVERLAYS];
static OVERLAY_COUNT: AtomicU8 = AtomicU8::new(0);

pub fn set_launcher_armed(typing: bool, win: bool, overlays: &[HWND]) {
    TYPE_ARMED.store(typing, Ordering::Release);
    WIN_ARMED.store(win, Ordering::Release);
    let n = overlays.len().min(MAX_OVERLAYS);
    OVERLAY_COUNT.store(0, Ordering::Release);
    for (i, h) in overlays.iter().take(n).enumerate() {
        OVERLAYS[i].store(h.0 as isize, Ordering::Release);
    }
    OVERLAY_COUNT.store(n as u8, Ordering::Release);
}

pub fn set_capturing(on: bool) {
    CAPTURING.store(on, Ordering::Release);
}

/// A lone Windows key tap in the overview, and typing over empty canvas,
/// go to the search. Everything else (Win+anything, keys with Ctrl or Alt
/// held, a launcher's own hotkey) passes untouched. True swallows the key.
fn launcher(k: &KBDLLHOOKSTRUCT, msg: u32) -> bool {
    if k.dwExtraInfo == OWN_KEYS {
        return false;
    }
    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    if matches!(vk, VK_LWIN | VK_RWIN) {
        if down {
            let _ = WIN.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
            return false;
        }
        if WIN.swap(0, Ordering::AcqRel) == 1 && WIN_ARMED.load(Ordering::Acquire) {
            // Windows opens Start when the key comes up with nothing pressed
            // in between; an unassigned key in between stops that, as any
            // Win+key combination does. The release itself still goes out.
            send_keys(&[(VIRTUAL_KEY(VK_MASK), false), (VIRTUAL_KEY(VK_MASK), true), (vk, true)]);
            post(WM_APP_TYPE, TYPE_WIN);
            return true;
        }
        return false;
    }
    if !down {
        return false;
    }
    let _ = WIN.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire);
    let capturing = CAPTURING.load(Ordering::Acquire);
    if !capturing && !(TYPE_ARMED.load(Ordering::Acquire) && pointer_on_overlay()) {
        return false;
    }
    let held = |v: VIRTUAL_KEY| unsafe { GetAsyncKeyState(v.0 as i32) } < 0;
    // AltGr types (it holds Ctrl and Alt down for as long).
    let altgr = ALTGR.load(Ordering::Acquire);
    if held(VK_LWIN) || held(VK_RWIN) || (!altgr && (held(VK_CONTROL) || held(VK_MENU))) {
        return false;
    }
    if capturing {
        let code = match vk {
            VK_BACK => Some(TYPE_BACK),
            VK_RETURN => Some(TYPE_ENTER),
            VK_ESCAPE => Some(TYPE_ESC),
            VK_UP => Some(TYPE_UP),
            VK_DOWN => Some(TYPE_DOWN),
            VK_TAB if held(VK_SHIFT) => Some(TYPE_UP),
            VK_TAB => Some(TYPE_DOWN),
            _ => None,
        };
        if let Some(code) = code {
            post(WM_APP_TYPE, code);
            return true;
        }
    }
    let Some(c) = typed_char(k) else { return false };
    // A space on its own is no search (and may be the start of a peek).
    if c.is_whitespace() && !capturing {
        return false;
    }
    CAPTURING.store(true, Ordering::Release);
    post_lp(WM_APP_TYPE, TYPE_CHAR, c as isize);
    true
}

fn pointer_on_overlay() -> bool {
    let mut p = windows::Win32::Foundation::POINT::default();
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return false;
    }
    let hit = unsafe { WindowFromPoint(p) }.0 as isize;
    let n = OVERLAY_COUNT.load(Ordering::Acquire) as usize;
    (0..n).any(|i| OVERLAYS[i].load(Ordering::Acquire) == hit)
}

/// The character the key types with the current Shift, AltGr and Caps Lock, in
/// the keyboard layout of the app in front. None for dead keys, keys that
/// type nothing and control characters.
fn typed_char(k: &KBDLLHOOKSTRUCT) -> Option<char> {
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let layout = GetKeyboardLayout(thread);
        let mut state = [0u8; 256];
        if GetAsyncKeyState(VK_SHIFT.0 as i32) < 0 {
            state[VK_SHIFT.0 as usize] = 0x80;
        }
        if ALTGR.load(Ordering::Acquire) {
            state[VK_CONTROL.0 as usize] = 0x80;
            state[VK_MENU.0 as usize] = 0x80;
        }
        if GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0 {
            state[VK_CAPITAL.0 as usize] = 1;
        }
        let mut buf = [0u16; 4];
        // Flag 4: leave the keyboard's dead-key state alone, so accents
        // typed into the app in front still come out right.
        if ToUnicodeEx(k.vkCode, k.scanCode, &state, &mut buf, 4, Some(layout)) != 1 {
            return None;
        }
        char::from_u32(buf[0] as u32).filter(|c| !c.is_control())
    }
}

// ---- layout slots in the overview -----------------------------------------

/// The overview is up with the pointer on empty canvas: Ctrl+S saves the
/// layout into the next free slot, 1 to 9 restore a saved one.
static SLOT_ARMED: AtomicBool = AtomicBool::new(false);
/// Bit `n` set: slot `n` is saved (a digit for an empty one is left alone,
/// so it can still start a search).
static SLOTS_SAVED: AtomicU16 = AtomicU16::new(0);

pub fn set_slot_keys(on: bool) {
    SLOT_ARMED.store(on, Ordering::Release);
}

pub fn set_saved_slots(mask: u16) {
    SLOTS_SAVED.store(mask, Ordering::Release);
}

/// The slot a key press in the overview asks for: Some(0) to save, Some(n)
/// to restore slot `n`. `vk` with Ctrl (and nothing else) or bare.
fn slot_for_key(vk: u32, ctrl: bool, other_mods: bool, saved: u16) -> Option<usize> {
    if other_mods {
        return None;
    }
    if ctrl {
        return (vk == 'S' as u32).then_some(0);
    }
    let n = match vk {
        0x31..=0x39 => vk - 0x30,
        0x61..=0x69 => vk - 0x60,
        _ => return None,
    };
    (saved & (1 << n) != 0).then_some(n as usize)
}

/// True swallows the key.
fn slot_key(k: &KBDLLHOOKSTRUCT, msg: u32) -> bool {
    if k.dwExtraInfo == OWN_KEYS || k.flags.contains(LLKHF_INJECTED) {
        return false;
    }
    if !matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) || !SLOT_ARMED.load(Ordering::Acquire) || CAPTURING.load(Ordering::Acquire) {
        return false;
    }
    let held = |v: VIRTUAL_KEY| unsafe { GetAsyncKeyState(v.0 as i32) } < 0;
    let ctrl = held(VK_CONTROL);
    let other = [VK_MENU, VK_LWIN, VK_RWIN, VK_SHIFT].into_iter().any(held);
    let Some(n) = slot_for_key(k.vkCode, ctrl, other, SLOTS_SAVED.load(Ordering::Acquire)) else { return false };
    if !pointer_on_overlay() {
        return false;
    }
    post(WM_APP_SLOT, n);
    true
}

// ---- peek ------------------------------------------------------------------

/// `WM_APP_PEEK` codes: Space went down over a window (a hold may follow),
/// came up quickly (a tap: the space was typed after all), or was held and
/// is now let go.
pub const PEEK_PENDING: usize = 0;
pub const PEEK_TAP: usize = 1;
pub const PEEK_END: usize = 2;

/// The overview is up with the pointer on a window: Space may peek.
static PEEK_ARMED: AtomicBool = AtomicBool::new(false);
/// Space: 0 up (or not ours), 1 down and held back, 2 held long enough:
/// peeking until it comes up.
static SPACE: AtomicU8 = AtomicU8::new(0);

pub fn set_peek_armed(on: bool) {
    PEEK_ARMED.store(on, Ordering::Release);
}

/// The engine's hold timer ran out: true if Space is still down and held
/// back, which makes it a peek (a release from here on ends it).
pub fn peek_held() -> bool {
    SPACE.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire).is_ok()
}

/// Space held over a window in the overview peeks at it. Until it's clearly
/// a hold, the press is held back; a quick tap, or another key pressed with
/// it (typing), sends the space on after all. True swallows the event.
fn peek(k: &KBDLLHOOKSTRUCT, msg: u32) -> bool {
    if k.dwExtraInfo == OWN_KEYS {
        return false;
    }
    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    let state = SPACE.load(Ordering::Acquire);
    if vk == VK_SPACE {
        if down {
            if state != 0 {
                // Auto-repeat while held back or peeking.
                return true;
            }
            let held = |v: VIRTUAL_KEY| unsafe { GetAsyncKeyState(v.0 as i32) } < 0;
            let mods = [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN, VK_SHIFT].into_iter().any(held);
            if !PEEK_ARMED.load(Ordering::Acquire) || mods {
                return false;
            }
            SPACE.store(1, Ordering::Release);
            post(super::WM_APP_PEEK, PEEK_PENDING);
            return true;
        }
        return match SPACE.swap(0, Ordering::AcqRel) {
            1 => {
                post(super::WM_APP_PEEK, PEEK_TAP);
                send_keys(&[(VK_SPACE, false), (VK_SPACE, true)]);
                true
            }
            2 => {
                post(super::WM_APP_PEEK, PEEK_END);
                true
            }
            _ => false,
        };
    }
    // Typing: another key while Space is held back. The space came first,
    // so it goes first, then this key.
    if down && state == 1 && SPACE.compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        post(super::WM_APP_PEEK, PEEK_TAP);
        send_keys(&[(VK_SPACE, false), (VK_SPACE, true), (vk, false)]);
        return true;
    }
    false
}

/// Marks the keys `send_keys` types, so the hook lets them by.
const OWN_KEYS: usize = 0x4150_4B59;

/// Types keys: (key, release).
fn send_keys(keys: &[(VIRTUAL_KEY, bool)]) {
    let inputs: Vec<INPUT> = keys
        .iter()
        .map(|&(vk, up)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                    dwExtraInfo: OWN_KEYS,
                    ..Default::default()
                },
            },
        })
        .collect();
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Some(true) swallows the key, Some(false)/None lets it through.
fn handle(k: &KBDLLHOOKSTRUCT, msg: u32) -> Option<bool> {
    if k.flags.contains(LLKHF_INJECTED) {
        return None;
    }
    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    let switching = SWITCHING.load(Ordering::Acquire);
    if vk == VK_TAB && down && k.flags.contains(LLKHF_ALTDOWN) {
        let shift = unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) } < 0;
        if !switching {
            SWITCHING.store(true, Ordering::Release);
            tap_mask_key();
        }
        post(WM_APP_SWITCH, if shift { STEP_BACK } else { STEP_NEXT });
        return Some(true);
    }
    if !switching {
        return None;
    }
    // Alt was let go where we couldn't see it (the lock screen, an
    // administrator prompt): the switcher is over, and this key is typing.
    let alt = matches!(vk, VK_MENU | VK_LMENU | VK_RMENU);
    if !alt && unsafe { GetAsyncKeyState(VK_MENU.0 as i32) } >= 0 {
        SWITCHING.store(false, Ordering::Release);
        post(WM_APP_SWITCH_END, END_CANCEL);
        return None;
    }
    match vk {
        VK_MENU | VK_LMENU | VK_RMENU if !down => {
            SWITCHING.store(false, Ordering::Release);
            post(WM_APP_SWITCH_END, END_ACCEPT);
            Some(false)
        }
        VK_ESCAPE if down => {
            SWITCHING.store(false, Ordering::Release);
            post(WM_APP_SWITCH_END, END_CANCEL);
            Some(true)
        }
        VK_LEFT | VK_UP if down => {
            post(WM_APP_SWITCH, STEP_BACK);
            Some(true)
        }
        VK_RIGHT | VK_DOWN if down => {
            post(WM_APP_SWITCH, STEP_NEXT);
            Some(true)
        }
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_MENU | VK_LMENU | VK_RMENU => None,
        // Anything else while switching would reach the app as Alt+key. The
        // release of a key held since before still has to get there, or it
        // would stay down.
        _ if down => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_keys_in_the_overview() {
        let saved = (1 << 2) | (1 << 9);
        assert_eq!(slot_for_key('S' as u32, true, false, saved), Some(0));
        assert_eq!(slot_for_key('S' as u32, true, true, saved), None);
        assert_eq!(slot_for_key('S' as u32, false, false, saved), None);
        assert_eq!(slot_for_key(0x32, false, false, saved), Some(2));
        assert_eq!(slot_for_key(0x69, false, false, saved), Some(9));
        // Empty slots and Ctrl+digit are left for typing.
        assert_eq!(slot_for_key(0x33, false, false, saved), None);
        assert_eq!(slot_for_key(0x32, true, false, saved), None);
        assert_eq!(slot_for_key(0x30, false, false, u16::MAX), None);
    }
}
