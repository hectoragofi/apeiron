//! The GPUI side: opens the overlay and background windows, restyles their
//! HWNDs into what the canvas needs, and pumps engine events into redraws.
//!
//! A redraw is painted at once rather than at gpui's next vsync wake-up:
//! the engine has just moved the DWM thumbnails, and the backdrop, labels
//! and rings drawn here have to reach the compositor in the same frame.

pub mod backdrop;
pub mod canvas_view;
pub mod desk;
pub mod labels;
pub mod manual;
pub mod menu;
pub mod minimap;
pub mod motion;
pub mod pip;
pub mod search;
pub mod settings_window;
pub mod strips;
pub mod theme;

use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};

use gpui::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, MonitorFromPoint, RedrawWindow, SetWindowRgn,
    MONITOR_DEFAULTTOPRIMARY, RDW_INVALIDATE, RDW_UPDATENOW, RGN_DIFF,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::engine::WM_APP_SCREEN;
use crate::shared::{Command, EngineHandle, Mode, Shared, UiEvent};
use canvas_view::{CanvasView, Role};

/// The engine's window, for the background's subclass to report display changes to.
static ENGINE_HWND: AtomicIsize = AtomicIsize::new(0);

struct Canvases {
    overlay: WindowHandle<CanvasView>,
    overlay_hwnd: isize,
    bg: WindowHandle<CanvasView>,
    bg_hwnd: isize,
    menu: WindowHandle<menu::MenuView>,
    menu_hwnd: isize,
}

impl Canvases {
    /// Sizes both windows to the primary screen. Must run outside any GPUI
    /// update: resizing re-enters GPUI, which needs the app to note the new
    /// size.
    fn fit_screen(&self) {
        fit_screen(HWND(self.overlay_hwnd as *mut _), Role::Overlay);
        fit_screen(HWND(self.bg_hwnd as *mut _), Role::Background);
    }

    /// Shows, moves or hides the menu window to match the snapshot. Like
    /// `fit_screen`, outside any GPUI update. Returns whether it's up.
    fn place_menu(&self, snap: &crate::shared::Snapshot, shown: &mut Option<u64>) -> bool {
        let hwnd = HWND(self.menu_hwnd as *mut _);
        let want = snap.menu.as_ref().map(|m| m.id);
        if want != *shown {
            *shown = want;
            match &snap.menu {
                Some(m) => {
                    // This thread may see DPI-scaled coordinates; the engine's are physical.
                    let (sw, sh) = screen_size();
                    let k = sw as f64 / snap.screen_w.max(1.0);
                    let s = primary_dpi() as f64 / 96.0 * k;
                    let (w, h) = ((menu::WIDTH as f64 * s).round(), (menu::height(m) as f64 * s).round());
                    let (mx, my) = (m.x * k, m.y * k);
                    // Opens down and right of the cursor, flipped where it would leave the screen.
                    let x = if mx + w > sw as f64 { mx - w } else { mx }.max(0.0);
                    let y = if my + h > sh as f64 { my - h } else { my }.max(0.0);
                    let (w, h) = (w as i32, h as i32);
                    let (l, t) = place(hwnd, HWND_TOPMOST, x as i32, y as i32, w, h);
                    // Only the menu shows: the frame GPUI keeps around its
                    // client area is cut away, and the corners rounded.
                    let r = (16.0 * s).round() as i32;
                    unsafe {
                        let rgn = CreateRoundRectRgn(l, t, l + w + 1, t + h + 1, r, r);
                        let _ = SetWindowRgn(hwnd, Some(rgn), true);
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    }
                }
                None => unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                },
            }
        }
        want.is_some()
    }
}

/// Runs the GPUI app until the engine says quit.
/// Debug builds only: just the settings window, on a page named by
/// `APEIRON_PAGE`, with no engine behind it (for screenshots).
#[cfg(debug_assertions)]
pub fn preview_settings(shared: Shared, engine: EngineHandle) {
    Application::new().run(move |cx: &mut App| settings_window::open(cx, &shared, &engine));
}

pub fn run(shared: Shared, engine: EngineHandle, ui_rx: async_channel::Receiver<UiEvent>) {
    ENGINE_HWND.store(engine.hwnd(), Ordering::Release);
    let redraw = shared.clone();
    crate::icons::start(move || redraw.redraw());
    let redraw = shared.clone();
    crate::wallpaper::start(crate::wallpaper::Source::of(&shared.settings()), move || redraw.redraw());
    strips::watch_hover(shared.clone());
    Application::new().run(move |cx: &mut App| {
        let Some(canvases) = open_canvases(cx, &shared, &engine) else {
            log!("couldn't open the canvas windows");
            cx.quit();
            return;
        };
        if let Some(tray) = crate::tray::create(&shared, &engine) {
            cx.set_global(tray);
        }
        let map = minimap::open(cx, &shared, &engine, canvases.overlay_hwnd);

        let (shared, engine) = (shared.clone(), engine.clone());
        let ui_rx = ui_rx.clone();
        cx.spawn(async move |cx| {
            // Out here (between updates) GPUI can take the resize in.
            canvases.fit_screen();
            engine.send(Command::Attach { overlay: canvases.overlay_hwnd, bg: canvases.bg_hwnd });
            let mut activatable = false;
            let mut overlay_was_up = false;
            let mut menu_shown = None;
            let mut strips: Vec<strips::Strip> = Vec::new();
            let mut hint: Option<strips::Hint> = None;
            let mut pip_bar: Option<pip::PipBar> = None;
            let mut map = map;
            while let Ok(event) = ui_rx.recv().await {
                if event == UiEvent::Screen {
                    canvases.fit_screen();
                    continue;
                }
                // A tab group's window moved: its bar follows right away.
                if event == UiEvent::TabsMoved {
                    let resized = strips::place_all(&mut strips, &shared.snap());
                    if !resized.is_empty() {
                        let _ = cx.update(|cx| {
                            for s in strips.iter().filter(|s| resized.contains(&s.hwnd)) {
                                let _ = s.handle.update(cx, |_, _, cx| cx.notify());
                            }
                        });
                    }
                    for hwnd in resized {
                        unsafe {
                            let _ = RedrawWindow(Some(HWND(hwnd as *mut _)), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
                        }
                    }
                    continue;
                }
                let menu_up = event == UiEvent::Redraw && canvases.place_menu(&shared.snap(), &mut menu_shown);
                if menu_up {
                    let _ = cx.update(|cx| canvases.menu.update(cx, |_, _, cx| cx.notify()));
                }
                // Tab strips while idle: opened as needed, placed out here.
                let mut strip_paint = Vec::new();
                if event == UiEvent::Redraw {
                    let snap = shared.snap();
                    let need = strips::wanted(&snap);
                    if need > strips.len() {
                        let _ = cx.update(|cx| {
                            while strips.len() < need {
                                match strips::open(cx, &shared, &engine, strips.len()) {
                                    Some(s) => strips.push(s),
                                    None => break,
                                }
                            }
                        });
                    }
                    let _ = strips::place_all(&mut strips, &snap);
                    if strips::hint_wanted(&snap) && hint.is_none() {
                        let _ = cx.update(|cx| hint = strips::open_hint(cx, &shared));
                    }
                    if let Some(h) = hint.as_mut() {
                        strips::place_hint(h, &snap);
                        if strips::hint_wanted(&snap) {
                            let _ = cx.update(|cx| h.handle.update(cx, |_, _, cx| cx.notify()));
                            strip_paint.push(h.hwnd);
                        }
                    }
                    let n = need.min(strips.len());
                    if n > 0 {
                        let _ = cx.update(|cx| {
                            for s in &strips[..n] {
                                let _ = s.handle.update(cx, |_, _, cx| cx.notify());
                            }
                        });
                        strip_paint.extend(strips[..n].iter().map(|s| s.hwnd));
                    }
                    // The bar over the picture-in-picture tile under the mouse.
                    if pip::wanted(&snap) && pip_bar.is_none() {
                        let _ = cx.update(|cx| pip_bar = pip::open(cx, &shared));
                    }
                    if let Some(b) = pip_bar.as_mut() {
                        if b.place(&snap) {
                            let _ = cx.update(|cx| b.handle.update(cx, |_, _, cx| cx.notify()));
                            strip_paint.push(b.hwnd);
                        }
                    }
                    if let Some(m) = map.as_mut() {
                        if m.place(&snap, shared.settings().show_minimap) {
                            let _ = cx.update(|cx| m.handle.update(cx, |_, _, cx| cx.notify()));
                            strip_paint.push(m.hwnd);
                        }
                    }
                }
                // Windows notified for a redraw, painted once the update is over.
                let mut paint: [Option<isize>; 2] = [None, None];
                let _ = cx.update(|cx| match event {
                    UiEvent::Redraw => {
                        let snap = shared.snap();
                        if activatable && snap.mode != Mode::Search {
                            activatable = false;
                            set_noactivate(canvases.overlay_hwnd, true);
                        }
                        // Hidden windows don't paint. The background is
                        // fully covered while the overlay is up, so it's
                        // only drawn as the overlay comes or goes, and once
                        // motion has settled, so it already matches the
                        // overlay when that hides.
                        let overlay = snap.overlay_visible;
                        let bg = !(overlay && overlay_was_up) || snap.settled;
                        overlay_was_up = overlay;
                        if overlay {
                            let _ = canvases.overlay.update(cx, |_, _, cx| cx.notify());
                            paint[0] = Some(canvases.overlay_hwnd);
                        }
                        if bg {
                            let _ = canvases.bg.update(cx, |_, _, cx| cx.notify());
                            paint[1] = Some(canvases.bg_hwnd);
                        }
                        // With nothing about to render, nothing would ask for the next one.
                        if !overlay && !(bg && !snap.paused) {
                            shared.redraw_taken();
                        }
                    }
                    UiEvent::FocusSearch => {
                        // The overlay never takes focus, except to type a query.
                        activatable = true;
                        set_noactivate(canvases.overlay_hwnd, false);
                        let _ = canvases.overlay.update(cx, |view, window, _| {
                            window.activate_window();
                            window.focus(&view.focus);
                        });
                        unsafe {
                            let overlay = HWND(canvases.overlay_hwnd as *mut _);
                            let _ = SetForegroundWindow(overlay);
                            // From here keys reach the panel itself; until it
                            // has them, the keyboard hook passes typing on.
                            if GetForegroundWindow() == overlay {
                                crate::engine::keys::set_capturing(false);
                            }
                        }
                    }
                    UiEvent::OpenSettings => settings_window::open(cx, &shared, &engine),
                    UiEvent::OpenManual => settings_window::open_manual(cx, &shared, &engine),
                    UiEvent::Quit => cx.quit(),
                    UiEvent::Screen | UiEvent::TabsMoved => {}
                    UiEvent::Update => crate::tray::show_update(),
                    UiEvent::LayoutsChanged => {
                        crate::tray::show_layouts(&shared.settings());
                        settings_window::refresh(cx);
                    }
                });
                // Out here GPUI isn't mid-update, so the paint it runs
                // synchronously can take the app.
                for hwnd in paint.into_iter().flatten().chain(strip_paint) {
                    unsafe {
                        let _ = RedrawWindow(Some(HWND(hwnd as *mut _)), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
                    }
                }
            }
        })
        .detach();
    });
}

fn open_canvases(cx: &mut App, shared: &Shared, engine: &EngineHandle) -> Option<Canvases> {
    let (overlay, overlay_hwnd) = open_canvas(cx, Role::Overlay, shared, engine)?;
    let (bg, bg_hwnd) = open_canvas(cx, Role::Background, shared, engine)?;
    let (menu, menu_hwnd) = open_menu(cx, shared, engine)?;
    Some(Canvases { overlay, overlay_hwnd, bg, bg_hwnd, menu, menu_hwnd })
}

fn open_menu(cx: &mut App, shared: &Shared, engine: &EngineHandle) -> Option<(WindowHandle<menu::MenuView>, isize)> {
    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(menu::WIDTH), px(200.)));
    let (shared, engine) = (shared.clone(), engine.clone());
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            move |_, cx| cx.new(|_| menu::MenuView::new(shared, engine)),
        )
        .map_err(|e| log!("couldn't open the menu window: {e}"))
        .ok()?;
    let hwnd = handle
        .update(cx, |_, window, cx| {
            window.on_window_should_close(cx, |_, _| false);
            hwnd_of(window)
        })
        .ok()??;
    menu::restyle(HWND(hwnd as *mut _));
    Some((handle, hwnd))
}

fn open_canvas(
    cx: &mut App,
    role: Role,
    shared: &Shared,
    engine: &EngineHandle,
) -> Option<(WindowHandle<CanvasView>, isize)> {
    // Created at its final size so GPUI never has to resize the swap chain;
    // in logical pixels at the primary monitor's actual scale (the system
    // DPI is fixed at sign-in and can differ).
    let (sw, sh) = screen_size();
    let scale = primary_dpi() as f32 / 96.0;
    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(sw as f32 / scale), px(sh as f32 / scale)));
    let (shared, engine) = (shared.clone(), engine.clone());
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| CanvasView::new(shared, engine, role, cx)),
        )
        .map_err(|e| log!("open_window failed: {e}"))
        .ok()?;
    let hwnd = handle
        .update(cx, |_, window, cx| {
            // These are the canvas itself; Alt+F4 (the overlay is focusable
            // while searching) must not destroy them behind the engine's back.
            window.on_window_should_close(cx, |_, _| false);
            hwnd_of(window)
        })
        .ok()??;
    restyle(HWND(hwnd as *mut _), role);
    Some((handle, hwnd))
}

fn hwnd_of(window: &Window) -> Option<isize> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// GPUI's PopUp is a bordered tool window; make it a borderless one. The
/// overlay is topmost, never activates and starts hidden (the engine shows
/// it); the background is pinned to the bottom of the z-order. The new frame
/// takes effect in `fit_screen`.
fn restyle(hwnd: HWND, role: Role) {
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        // The overlay is layered (fully opaque) so it can turn see-through
        // to the mouse over a live window (`WS_EX_TRANSPARENT` only lets
        // clicks through a layered window).
        let add = WS_EX_NOACTIVATE.0 | if role == Role::Overlay { WS_EX_TOPMOST.0 | WS_EX_LAYERED.0 } else { 0 };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | add) as isize);
        if role == Role::Overlay {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
        match role {
            Role::Overlay => {
                let _ = ShowWindow(hwnd, SW_HIDE);
                if !SetWindowSubclass(hwnd, Some(overlay_proc), 1, 0).as_bool() {
                    log!("couldn't subclass the overlay window");
                }
            }
            Role::Background => {
                if !SetWindowSubclass(hwnd, Some(bg_proc), 1, 0).as_bool() {
                    log!("couldn't subclass the background window");
                }
            }
        }
    }
}

/// Covers the primary screen with the window's client area.
fn fit_screen(hwnd: HWND, role: Role) {
    let (sw, sh) = screen_size();
    let order = if role == Role::Overlay { HWND_TOPMOST } else { HWND_BOTTOM };
    let (l, t) = place(hwnd, order, 0, 0, sw, sh);
    if role == Role::Overlay {
        // Browsers (Chromium, Firefox) stop painting while a window covers
        // them, but don't count one whose region isn't a plain rectangle.
        // A one-pixel notch in the corner keeps them painting under the
        // overlay, so their thumbnails stay live (and redraw after a resize).
        unsafe {
            let rgn = CreateRectRgn(l, t, l + sw, t + sh);
            let notch = CreateRectRgn(l + sw - 1, t + sh - 1, l + sw, t + sh);
            let _ = CombineRgn(Some(rgn), Some(rgn), Some(notch), RGN_DIFF);
            let _ = DeleteObject(notch.into());
            let _ = SetWindowRgn(hwnd, Some(rgn), true);
        }
    }
}

/// Puts the window's client area at `x`,`y`, `w` x `h` (physical pixels).
/// Returns where the client area starts inside the window (the insets).
fn place(hwnd: HWND, order: HWND, x: i32, y: i32, sw: i32, sh: i32) -> (i32, i32) {
    unsafe {
        if let Err(e) = SetWindowPos(hwnd, Some(order), x, y, sw, sh, SWP_FRAMECHANGED | SWP_NOACTIVATE) {
            log!("SetWindowPos failed: {e}");
        }
        // GPUI trims the client area by the thick-frame insets even though a
        // popup has no frame; grow the window by exactly that much so the
        // client area covers the screen.
        let (mut win, mut client, mut origin) = (RECT::default(), RECT::default(), POINT::default());
        if GetWindowRect(hwnd, &mut win).is_ok()
            && GetClientRect(hwnd, &mut client).is_ok()
            && ClientToScreen(hwnd, &mut origin).as_bool()
        {
            let (l, t) = (origin.x - win.left, origin.y - win.top);
            let r = (win.right - win.left) - client.right - l;
            let b = (win.bottom - win.top) - client.bottom - t;
            let _ = SetWindowPos(hwnd, Some(order), x - l, y - t, sw + l + r, sh + t + b, SWP_NOACTIVATE);
            return (l, t);
        }
        (0, 0)
    }
}

fn screen_size() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// The primary monitor's DPI as the user has it set right now.
fn primary_dpi() -> u32 {
    let (mut x, mut y) = (96, 96);
    unsafe {
        let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_err() {
            return 96;
        }
    }
    x
}

fn set_noactivate(hwnd: isize, on: bool) {
    unsafe {
        let hwnd = HWND(hwnd as *mut _);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let ex = if on { ex | WS_EX_NOACTIVATE.0 } else { ex & !WS_EX_NOACTIVATE.0 };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
    }
}

/// The background is the desktop: it stays at the bottom and never takes focus.
/// The diagonal resize cursor to show over the overlay: 0 none, else
/// `DIAG_*`. GPUI has no diagonal cursors on Windows (it shows the arrow),
/// so the overlay answers `WM_SETCURSOR` itself for these.
static DIAG_CURSOR: AtomicU8 = AtomicU8::new(0);
pub(crate) const DIAG_NWSE: u8 = 1;
pub(crate) const DIAG_NESW: u8 = 2;

/// Sets the diagonal cursor (`0` hands the cursor back to GPUI). Call on
/// the UI thread, which owns the overlay, so it shows at once.
pub fn set_diag_cursor(which: u8) {
    if DIAG_CURSOR.swap(which, Ordering::Relaxed) != which && which != 0 {
        apply_diag_cursor(which);
    }
}

fn apply_diag_cursor(which: u8) {
    let id = if which == DIAG_NWSE { IDC_SIZENWSE } else { IDC_SIZENESW };
    unsafe {
        if let Ok(c) = LoadCursorW(None, id) {
            SetCursor(Some(c));
        }
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_SETCURSOR && (lp.0 & 0xffff) as u32 == HTCLIENT {
        let which = DIAG_CURSOR.load(Ordering::Relaxed);
        if which != 0 {
            apply_diag_cursor(which);
            return LRESULT(1);
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe extern "system" fn bg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            let pos = &mut *(lp.0 as *mut WINDOWPOS);
            if pos.flags.contains(SWP_NOZORDER) {
                return DefSubclassProc(hwnd, msg, wp, lp);
            }
            pos.hwndInsertAfter = HWND_BOTTOM;
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        // The engine refits both windows once the change settles.
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            let engine = ENGINE_HWND.load(Ordering::Acquire);
            let _ = PostMessageW(Some(HWND(engine as *mut _)), WM_APP_SCREEN, WPARAM(0), LPARAM(0));
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}
