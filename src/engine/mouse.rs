//! The mouse, from any app: hold the middle button and move to pan the
//! canvas, scroll while holding it to zoom (like Blender). A middle click
//! that never moved, the side buttons and the screen's corners can each be
//! bound to an action in settings.
//!
//! A low-level mouse hook on a thread of its own sees every event first. It
//! only reads atomics and posts to the engine, so it always answers in time
//! (Windows drops hooks that are slow).
//!
//! It also keeps an app's own pinch from fighting the canvas: Windows hands
//! a touchpad pinch to most apps as Ctrl+wheel, and while two fingers over
//! a window are being watched (see `set_pinch_guard`) a pinch out is the
//! canvas's, not the app's.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicIsize, AtomicU64, AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::WM_APP_MOUSE;
use crate::settings::{GestureAction, Settings};
use crate::shared::Monitor;

/// `WM_APP_MOUSE` codes, in the low byte of `wparam`; `lparam` packs the
/// point (x low, y high, signed 16 bits each).
pub const PAN_START: usize = 1;
pub const PAN_MOVE: usize = 2;
pub const PAN_END: usize = 3;
/// Wheel turned while the middle button is held; the delta (120 a notch,
/// positive away from the user) is in `wparam`'s high 16 bits.
pub const PAN_ZOOM: usize = 4;
pub const MIDDLE_CLICK: usize = 5;
pub const BACK: usize = 6;
pub const FORWARD: usize = 7;
/// Corners: top-left, top-right, bottom-left, bottom-right.
pub const CORNER: usize = 8;
/// A live window (see `set_live`): the cursor moved over it, or left it.
pub const LIVE_MOVE: usize = 9;
pub const LIVE_EXIT: usize = 10;
/// A tab being dragged (see `set_tab_drag`): the cursor moved, or the left
/// button came up.
pub const TAB_MOVE: usize = 11;
pub const TAB_UP: usize = 12;
/// The app under two watched fingers was about to get a pinch out (a
/// Ctrl+wheel toward the user), which was held back: the fingers pinch.
pub const PINCH_OUT: usize = 13;

/// What the hook does with Ctrl+wheel (a touchpad pinch, to most apps).
pub const GUARD_OFF: u8 = 0;
/// Two fingers over a window, not yet a gesture: a pinch out is held back
/// and reported (`PINCH_OUT`); a pinch in still reaches the app.
pub const GUARD_WATCH: u8 = 1;
/// The canvas owns the pinch: every Ctrl+wheel is held back.
pub const GUARD_OWN: u8 = 2;
/// The guard lapses this long (ms) after the engine last renewed it, so
/// fingers that left without a last frame can't hold an app's zoom back.
const GUARD_LAPSE_MS: u64 = 300;

/// How far (physical pixels) the cursor moves with the middle button down
/// before it's a pan rather than a click.
const SLOP: i32 = 6;
/// How close to a corner counts as in it, and how far out it re-arms.
const CORNER_IN: i32 = 2;
const CORNER_OUT: i32 = 40;

static ENGINE: AtomicIsize = AtomicIsize::new(0);
/// Not paused.
static ENABLED: AtomicBool = AtomicBool::new(false);
static MIDDLE_PAN: AtomicBool = AtomicBool::new(false);
static MIDDLE_CLICK_BOUND: AtomicBool = AtomicBool::new(false);
static BACK_BOUND: AtomicBool = AtomicBool::new(false);
static FORWARD_BOUND: AtomicBool = AtomicBool::new(false);
/// Bit per bound corner, in `CORNER` order.
static CORNERS: AtomicU8 = AtomicU8::new(0);
const MAX_CORNERS: usize = 32;
static CORNER_COUNT: AtomicU8 = AtomicU8::new(0);
static CORNER_KIND: [AtomicU8; MAX_CORNERS] = [const { AtomicU8::new(0) }; MAX_CORNERS];
static CORNER_XY: [AtomicI64; MAX_CORNERS] = [const { AtomicI64::new(0) }; MAX_CORNERS];

/// Updates the precomputed outer hot corners for the current monitor layout.
pub fn set_monitors(mons: &[Monitor]) {
    let corners = outer_corners(mons);
    let n = corners.len().min(MAX_CORNERS);
    CORNER_COUNT.store(0, Ordering::Release);
    IN_CORNER.store(0, Ordering::Release);
    for (i, &(kind, x, y)) in corners.iter().take(n).enumerate() {
        CORNER_KIND[i].store(kind, Ordering::Release);
        let packed = ((x as u32 as u64) | ((y as u32 as u64) << 32)) as i64;
        CORNER_XY[i].store(packed, Ordering::Release);
    }
    CORNER_COUNT.store(n as u8, Ordering::Release);
}

/// Outer corners `(kind, x, y)` of the monitor layout, skipping inner seams
/// where two monitors meet. `kind`: 0=TL, 1=TR, 2=BL, 3=BR.
pub fn outer_corners(mons: &[Monitor]) -> Vec<(u8, i32, i32)> {
    let has = |px: i32, py: i32| mons.iter().any(|m| px >= m.x && px < m.x + m.w && py >= m.y && py < m.y + m.h);
    let mut out = Vec::new();
    for m in mons {
        let (l, t, r, b) = (m.x, m.y, m.x + m.w - 1, m.y + m.h - 1);
        if !has(l - 2, t) && !has(l, t - 2) {
            out.push((0, l, t));
        }
        if !has(r + 2, t) && !has(r, t - 2) {
            out.push((1, r, t));
        }
        if !has(l - 2, b) && !has(l, b + 2) {
            out.push((2, l, b));
        }
        if !has(r + 2, b) && !has(r, b + 2) {
            out.push((3, r, b));
        }
    }
    out
}

/// Middle button state: 0 up, 1 down (not moved yet), 2 panning.
static MIDDLE: AtomicU8 = AtomicU8::new(0);
static DOWN_X: AtomicI32 = AtomicI32::new(0);
static DOWN_Y: AtomicI32 = AtomicI32::new(0);
/// The corner the cursor is in (+1), or 0; it fires once per visit.
static IN_CORNER: AtomicU8 = AtomicU8::new(0);

/// A live window in the overview: the overlay lets the mouse through to
/// the real window, which sits under it at full size and is slid along with
/// the cursor so the point under the cursor is the one its thumbnail shows
/// there. `LIVE_HWND` 0 is off.
static LIVE_HWND: AtomicIsize = AtomicIsize::new(0);
/// The thumbnail's window-rect origin on screen, and its scale (f64 bits).
static LIVE_ORIGIN_X: AtomicI64 = AtomicI64::new(0);
static LIVE_ORIGIN_Y: AtomicI64 = AtomicI64::new(0);
static LIVE_ZOOM: AtomicI64 = AtomicI64::new(0);
/// Where the mouse may go to the window: what's drawn of it on screen.
static LIVE_L: AtomicI32 = AtomicI32::new(0);
static LIVE_T: AtomicI32 = AtomicI32::new(0);
static LIVE_R: AtomicI32 = AtomicI32::new(0);
static LIVE_B: AtomicI32 = AtomicI32::new(0);
/// Buttons pressed on the live window (bit per button): until they're all
/// up it stays live wherever the cursor goes, so drags inside it work.
static LIVE_BUTTONS: AtomicU8 = AtomicU8::new(0);
/// Buttons whose press was swallowed, so their release is too.
static SWALLOWED: AtomicU8 = AtomicU8::new(0);
/// A tab is being dragged: every move and the release go to the engine,
/// whatever window the cursor is over.
static TAB_DRAG: AtomicBool = AtomicBool::new(false);
/// `GUARD_*`, and when it was last set (`ms_now`).
static PINCH_GUARD: AtomicU8 = AtomicU8::new(GUARD_OFF);
static PINCH_GUARD_AT: AtomicU64 = AtomicU64::new(0);

/// Milliseconds on a clock both threads share.
fn ms_now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Renewed by the engine on every touchpad frame (see `GUARD_*`).
pub fn set_pinch_guard(state: u8) {
    PINCH_GUARD_AT.store(ms_now(), Ordering::Release);
    PINCH_GUARD.store(state, Ordering::Release);
}

/// A wheel event while the pinch guard is up: true holds it back.
fn pinch_guarded(m: &MSLLHOOKSTRUCT) -> bool {
    let state = PINCH_GUARD.load(Ordering::Acquire);
    if state == GUARD_OFF {
        return false;
    }
    let age = ms_now().saturating_sub(PINCH_GUARD_AT.load(Ordering::Acquire));
    // Only a pinch comes with Ctrl down (Windows presses it for the app).
    if age > GUARD_LAPSE_MS || unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) } >= 0 {
        return false;
    }
    let toward_user = ((m.mouseData >> 16) as u16 as i16) < 0;
    guard_takes(state, toward_user).inspect(|&report| {
        if report {
            PINCH_GUARD.store(GUARD_OWN, Ordering::Release);
            post(PINCH_OUT, pack(m.pt));
        }
    })
    .is_some()
}

/// What the guard in `state` does with a pinch notch: None lets it through,
/// Some(report) holds it back, reporting it as the start of a pinch out.
fn guard_takes(state: u8, toward_user: bool) -> Option<bool> {
    match state {
        GUARD_OWN => Some(false),
        GUARD_WATCH if toward_user => Some(true),
        _ => None,
    }
}

pub fn set_tab_drag(on: bool) {
    TAB_DRAG.store(on, Ordering::Release);
}

/// Called whenever settings or pause change.
pub fn configure(s: &Settings, enabled: bool) {
    let bound = |a: GestureAction| a != GestureAction::Nothing;
    ENABLED.store(enabled, Ordering::Release);
    // The hook ignores the mouse while disabled, so a middle button released
    // meanwhile would leave a pan stuck on: end it here.
    if !enabled {
        let was = MIDDLE.swap(0, Ordering::AcqRel);
        if was == 2 {
            let p = POINT { x: DOWN_X.load(Ordering::Acquire), y: DOWN_Y.load(Ordering::Acquire) };
            post(PAN_END, pack(p));
        }
    }
    MIDDLE_PAN.store(s.middle_pan, Ordering::Release);
    MIDDLE_CLICK_BOUND.store(bound(s.middle_click), Ordering::Release);
    BACK_BOUND.store(bound(s.mouse_back), Ordering::Release);
    FORWARD_BOUND.store(bound(s.mouse_forward), Ordering::Release);
    let corners = [s.corner_tl, s.corner_tr, s.corner_bl, s.corner_br];
    let mask = corners.iter().enumerate().filter(|(_, a)| bound(**a)).fold(0u8, |m, (i, _)| m | 1 << i);
    CORNERS.store(mask, Ordering::Release);
}

/// Where a live window is drawn: its window rect's screen origin, its
/// scale, and the visible part the mouse may use it in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveMap {
    pub hwnd: HWND,
    pub origin: (f64, f64),
    pub zoom: f64,
    pub rect: RECT,
}

impl LiveMap {
    /// Where the real window goes so that screen point `p` lands on the
    /// spot its thumbnail shows at `p`.
    pub fn window_pos(&self, p: (f64, f64)) -> (i32, i32) {
        let x = p.0 - (p.0 - self.origin.0) / self.zoom;
        let y = p.1 - (p.1 - self.origin.1) / self.zoom;
        (x.round() as i32, y.round() as i32)
    }
}

/// Starts (or retargets) or stops the live window. The engine has already
/// put the window in place for the current cursor.
pub fn set_live(m: Option<LiveMap>) {
    match m {
        Some(m) => {
            LIVE_ORIGIN_X.store(m.origin.0.to_bits() as i64, Ordering::Release);
            LIVE_ORIGIN_Y.store(m.origin.1.to_bits() as i64, Ordering::Release);
            LIVE_ZOOM.store(m.zoom.to_bits() as i64, Ordering::Release);
            LIVE_L.store(m.rect.left, Ordering::Release);
            LIVE_T.store(m.rect.top, Ordering::Release);
            LIVE_R.store(m.rect.right, Ordering::Release);
            LIVE_B.store(m.rect.bottom, Ordering::Release);
            if LIVE_HWND.swap(m.hwnd.0 as isize, Ordering::AcqRel) != m.hwnd.0 as isize {
                LIVE_BUTTONS.store(0, Ordering::Release);
            }
        }
        None => {
            LIVE_HWND.store(0, Ordering::Release);
            LIVE_BUTTONS.store(0, Ordering::Release);
        }
    }
}

/// A button is held on the live window.
pub fn live_held() -> bool {
    LIVE_BUTTONS.load(Ordering::Acquire) != 0
}

fn live_map() -> Option<LiveMap> {
    let h = LIVE_HWND.load(Ordering::Acquire);
    (h != 0).then(|| LiveMap {
        hwnd: HWND(h as *mut _),
        origin: (
            f64::from_bits(LIVE_ORIGIN_X.load(Ordering::Acquire) as u64),
            f64::from_bits(LIVE_ORIGIN_Y.load(Ordering::Acquire) as u64),
        ),
        zoom: f64::from_bits(LIVE_ZOOM.load(Ordering::Acquire) as u64),
        rect: RECT {
            left: LIVE_L.load(Ordering::Acquire),
            top: LIVE_T.load(Ordering::Acquire),
            right: LIVE_R.load(Ordering::Acquire),
            bottom: LIVE_B.load(Ordering::Acquire),
        },
    })
}

/// The button bit for a press or release, and whether it's a press.
fn button(msg: u32) -> Option<(u8, bool)> {
    match msg {
        WM_LBUTTONDOWN => Some((1, true)),
        WM_LBUTTONUP => Some((1, false)),
        WM_RBUTTONDOWN => Some((2, true)),
        WM_RBUTTONUP => Some((2, false)),
        WM_XBUTTONDOWN => Some((4, true)),
        WM_XBUTTONUP => Some((4, false)),
        _ => None,
    }
}

/// The mouse while a window is live. True swallows the event.
fn live(m: &LiveMap, p: POINT, msg: u32) -> bool {
    let r = m.rect;
    let inside = p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
    let held = LIVE_BUTTONS.load(Ordering::Acquire);
    if let Some((bit, down)) = button(msg) {
        if !down {
            LIVE_BUTTONS.fetch_and(!bit, Ordering::AcqRel);
            if held & !bit == 0 && !inside {
                stop_live(p);
            }
            return false;
        }
        if inside || held != 0 {
            LIVE_BUTTONS.fetch_or(bit, Ordering::AcqRel);
            return false;
        }
        // Pressed off the window before the engine took the overlay back:
        // with it see-through this would hit whatever real window is
        // underneath, unseen. Drop it (and its release).
        SWALLOWED.fetch_or(bit, Ordering::AcqRel);
        stop_live(p);
        return true;
    }
    if msg == WM_MOUSEMOVE {
        if !inside && held == 0 {
            stop_live(p);
            return false;
        }
        let (x, y) = m.window_pos((p.x as f64, p.y as f64));
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        unsafe {
            let _ = SetWindowPos(m.hwnd, None, x, y, 0, 0, flags);
        }
        post(LIVE_MOVE, pack(p));
    }
    false
}

fn stop_live(p: POINT) {
    LIVE_HWND.store(0, Ordering::Release);
    LIVE_BUTTONS.store(0, Ordering::Release);
    post(LIVE_EXIT, pack(p));
}

/// The action a `WM_APP_MOUSE` button or corner code is bound to.
pub fn action(s: &Settings, code: usize, corner: usize) -> GestureAction {
    match code {
        MIDDLE_CLICK => s.middle_click,
        BACK => s.mouse_back,
        FORWARD => s.mouse_forward,
        CORNER => [s.corner_tl, s.corner_tr, s.corner_bl, s.corner_br].get(corner).copied().unwrap_or_default(),
        _ => GestureAction::Nothing,
    }
}

pub fn unpack(lp: LPARAM) -> (f64, f64) {
    let v = lp.0 as u32;
    ((v & 0xffff) as u16 as i16 as f64, (v >> 16) as u16 as i16 as f64)
}

fn pack(p: POINT) -> LPARAM {
    LPARAM(((p.x as i16 as u16 as u32) | ((p.y as i16 as u16 as u32) << 16)) as isize)
}

/// Starts the hook thread; it posts to `engine`.
pub fn spawn_hook(engine: HWND) {
    ENGINE.store(engine.0 as isize, Ordering::Release);
    let started = std::thread::Builder::new().name("mouse".into()).spawn(|| unsafe {
        let hook = match SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), None, 0) {
            Ok(h) => h,
            Err(e) => {
                log!("warning: no mouse hook (middle-drag pan, hot corners): {}", e.message());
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
        log!("warning: no mouse thread: {e}");
    }
}

fn post(wp: usize, lp: LPARAM) {
    let hwnd = HWND(ENGINE.load(Ordering::Acquire) as *mut _);
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_APP_MOUSE, WPARAM(wp), lp);
    }
}

unsafe extern "system" fn on_mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && ENABLED.load(Ordering::Acquire) {
        let m = &*(lp.0 as *const MSLLHOOKSTRUCT);
        if handle(m, wp.0 as u32, m.flags & LLMHF_INJECTED != 0) {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// True swallows the event. Injected input (including our own replayed
/// middle clicks) only drives a live window.
fn handle(m: &MSLLHOOKSTRUCT, msg: u32, injected: bool) -> bool {
    let p = m.pt;
    if !injected && TAB_DRAG.load(Ordering::Acquire) {
        match msg {
            WM_MOUSEMOVE => post(TAB_MOVE, pack(p)),
            WM_LBUTTONUP => {
                TAB_DRAG.store(false, Ordering::Release);
                post(TAB_UP, pack(p));
            }
            _ => {}
        }
    }
    if msg == WM_MOUSEWHEEL && pinch_guarded(m) {
        return true;
    }
    if let Some((bit, false)) = button(msg) {
        if SWALLOWED.fetch_and(!bit, Ordering::AcqRel) & bit != 0 {
            return true;
        }
    }
    if let Some(l) = live_map() {
        let x = if msg == WM_XBUTTONDOWN || msg == WM_XBUTTONUP {
            // Side buttons bound to an action stay ours.
            let bound = match (m.mouseData >> 16) as u16 {
                XBUTTON1 => BACK_BOUND.load(Ordering::Acquire),
                XBUTTON2 => FORWARD_BOUND.load(Ordering::Acquire),
                _ => false,
            };
            !bound
        } else {
            true
        };
        if x && live(&l, p, msg) {
            return true;
        }
    }
    if injected {
        return false;
    }
    let middle = MIDDLE.load(Ordering::Acquire);
    let middle_on = MIDDLE_PAN.load(Ordering::Acquire) || MIDDLE_CLICK_BOUND.load(Ordering::Acquire);
    match msg {
        // Swallowed even with nothing bound to a click: until the cursor moves
        // or the button comes up it can't be told from a pan, and an app that
        // saw the down would autoscroll through the pan. A still click is
        // replayed on release instead.
        WM_MBUTTONDOWN if middle_on => {
            MIDDLE.store(1, Ordering::Release);
            DOWN_X.store(p.x, Ordering::Release);
            DOWN_Y.store(p.y, Ordering::Release);
            true
        }
        WM_MBUTTONUP if middle != 0 => {
            MIDDLE.store(0, Ordering::Release);
            if middle == 2 {
                post(PAN_END, pack(p));
            } else if MIDDLE_CLICK_BOUND.load(Ordering::Acquire) {
                post(MIDDLE_CLICK, pack(p));
            } else {
                // Nothing bound to a click: hand it to the app after all.
                replay_middle_click();
            }
            true
        }
        WM_MOUSEMOVE => {
            if middle == 1 && MIDDLE_PAN.load(Ordering::Acquire) {
                let (dx, dy) = (p.x - DOWN_X.load(Ordering::Acquire), p.y - DOWN_Y.load(Ordering::Acquire));
                if dx.abs() > SLOP || dy.abs() > SLOP {
                    MIDDLE.store(2, Ordering::Release);
                    post(PAN_START, pack(POINT { x: DOWN_X.load(Ordering::Acquire), y: DOWN_Y.load(Ordering::Acquire) }));
                    post(PAN_MOVE, pack(p));
                }
            } else if middle == 2 {
                post(PAN_MOVE, pack(p));
            } else if middle == 0 {
                hot_corner(p);
            }
            false
        }
        WM_MOUSEWHEEL if middle != 0 && MIDDLE_PAN.load(Ordering::Acquire) => {
            if middle == 1 {
                MIDDLE.store(2, Ordering::Release);
                post(PAN_START, pack(p));
            }
            let delta = (m.mouseData >> 16) as u16 as usize;
            post(PAN_ZOOM | delta << 16, pack(p));
            true
        }
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let (bound, code) = match (m.mouseData >> 16) as u16 {
                XBUTTON1 => (BACK_BOUND.load(Ordering::Acquire), BACK),
                XBUTTON2 => (FORWARD_BOUND.load(Ordering::Acquire), FORWARD),
                _ => return false,
            };
            if bound && msg == WM_XBUTTONDOWN {
                post(code, pack(p));
            }
            bound
        }
        _ => false,
    }
}

/// Fires a corner once each time the cursor pushes into it (not while a
/// button is held: that's a drag).
fn hot_corner(p: POINT) {
    let mask = CORNERS.load(Ordering::Acquire);
    let n = CORNER_COUNT.load(Ordering::Acquire) as usize;
    if mask == 0 || n == 0 {
        return;
    }
    let get = |i: usize| {
        let kind = CORNER_KIND[i].load(Ordering::Acquire);
        let packed = CORNER_XY[i].load(Ordering::Acquire) as u64;
        (kind, (packed & 0xffff_ffff) as u32 as i32, (packed >> 32) as u32 as i32)
    };
    let near = |cx: i32, cy: i32, d: i32| (p.x - cx).abs() <= d && (p.y - cy).abs() <= d;
    let inside = IN_CORNER.load(Ordering::Acquire) as usize;
    if inside != 0 {
        let idx = inside - 1;
        // Re-arms once the cursor has left the corner properly.
        if idx >= n || {
            let (_, cx, cy) = get(idx);
            !near(cx, cy, CORNER_OUT)
        } {
            IN_CORNER.store(0, Ordering::Release);
        }
        return;
    }
    let hit = (0..n).find(|&i| {
        let (kind, cx, cy) = get(i);
        mask & (1 << kind) != 0 && near(cx, cy, CORNER_IN)
    });
    let Some(idx) = hit else { return };
    let (kind, _, _) = get(idx);
    let held = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 };
    if held {
        // A drag ending in the corner mustn't fire it on the next free move:
        // count it as entered, so it re-arms only after the cursor leaves.
        IN_CORNER.store(idx as u8 + 1, Ordering::Release);
        return;
    }
    IN_CORNER.store(idx as u8 + 1, Ordering::Release);
    post(CORNER | (kind as usize) << 8, pack(p));
}

fn replay_middle_click() {
    let ev = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, ..Default::default() } },
    };
    unsafe {
        SendInput(&[ev(MOUSEEVENTF_MIDDLEDOWN), ev(MOUSEEVENTF_MIDDLEUP)], std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinch_guard_holds_back_only_what_the_canvas_owns() {
        assert_eq!(guard_takes(GUARD_OFF, true), None);
        // Watching: a pinch out is reported and held back, a pinch in is the app's.
        assert_eq!(guard_takes(GUARD_WATCH, true), Some(true));
        assert_eq!(guard_takes(GUARD_WATCH, false), None);
        // Owned: both ways are the canvas's, and nothing more is reported.
        assert_eq!(guard_takes(GUARD_OWN, true), Some(false));
        assert_eq!(guard_takes(GUARD_OWN, false), Some(false));
    }

    #[test]
    fn points_round_trip_signed() {
        for (x, y) in [(0, 0), (1919, 1079), (-1920, -5), (3839, -1080)] {
            assert_eq!(unpack(pack(POINT { x, y })), (x as f64, y as f64));
        }
    }

    #[test]
    fn outer_corners_skip_inner_seams() {
        let mon = |x, y, w, h| Monitor { x, y, w, h, work_x: x, work_y: y, work_w: w, work_h: h, scale: 1.0, primary: x == 0 };
        let one = [mon(0, 0, 1920, 1080)];
        assert_eq!(outer_corners(&one), vec![(0, 0, 0), (1, 1919, 0), (2, 0, 1079), (3, 1919, 1079)]);

        let two = [mon(0, 0, 1920, 1080), mon(1920, 0, 1920, 1080)];
        assert_eq!(outer_corners(&two), vec![(0, 0, 0), (2, 0, 1079), (1, 3839, 0), (3, 3839, 1079)]);
    }
}
