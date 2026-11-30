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

use std::cell::Cell;
use std::rc::Rc;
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
use crate::shared::{Command, EngineHandle, Mode, Monitor, Shared, UiEvent};
use canvas_view::{CanvasView, Role};

/// The engine's window, for the background's subclass to report display changes to.
static ENGINE_HWND: AtomicIsize = AtomicIsize::new(0);

struct DisplayWindows {
    mon: Monitor,
    mon_cell: Rc<Cell<Monitor>>,
    idx_cell: Rc<Cell<usize>>,
    overlay: WindowHandle<CanvasView>,
    overlay_hwnd: isize,
    bg: WindowHandle<CanvasView>,
    bg_hwnd: isize,
}

struct Canvases {
    displays: Vec<DisplayWindows>,
    menu: WindowHandle<menu::MenuView>,
    menu_hwnd: isize,
}

impl Canvases {
    fn pairs(&self) -> Vec<(isize, isize)> {
        self.displays.iter().map(|d| (d.overlay_hwnd, d.bg_hwnd)).collect()
    }

    /// Sizes every display's windows to its monitor. Must run outside any GPUI
    /// update: resizing re-enters GPUI, which needs the app to note the new
    /// size.
    fn fit_all(&self) {
        for d in &self.displays {
            fit_monitor(HWND(d.overlay_hwnd as *mut _), Role::Overlay, d.mon);
            fit_monitor(HWND(d.bg_hwnd as *mut _), Role::Background, d.mon);
        }
    }

    /// Reconciles display windows with the currently connected monitors. Must
    /// run outside any GPUI update.
    fn sync_displays(&mut self, cx: &mut AsyncApp, shared: &Shared, engine: &EngineHandle) -> Vec<(isize, isize)> {
        let mons = crate::engine::wins::monitor_infos();
        let prev_len = self.displays.len();
        if mons.len() < self.displays.len() {
            let removed: Vec<DisplayWindows> = self.displays.drain(mons.len()..).collect();
            for d in &removed {
                unsafe {
                    let _ = ShowWindow(HWND(d.overlay_hwnd as *mut _), SW_HIDE);
                    let _ = ShowWindow(HWND(d.bg_hwnd as *mut _), SW_HIDE);
                }
                crate::icons::unregister_atlas(d.overlay_hwnd);
                crate::icons::unregister_atlas(d.bg_hwnd);
            }
            let _ = cx.update(|cx| {
                for d in removed {
                    let _ = d.overlay.update(cx, |_, window, _| window.remove_window());
                    let _ = d.bg.update(cx, |_, window, _| window.remove_window());
                }
            });
        } else if mons.len() > self.displays.len() {
            let _ = cx.update(|cx| {
                for (offset, &mon) in mons[prev_len..].iter().enumerate() {
                    if let Some(d) = open_display(cx, prev_len + offset, mon, shared, engine) {
                        self.displays.push(d);
                    }
                }
            });
        }
        let snap = shared.snap();
        let settings = shared.settings();
        let show_bg = !snap.paused && settings.canvas;
        for (i, (dw, mon)) in self.displays.iter_mut().zip(mons).enumerate() {
            dw.mon = mon;
            dw.mon_cell.set(mon);
            dw.idx_cell.set(i);
            fit_monitor(HWND(dw.overlay_hwnd as *mut _), Role::Overlay, mon);
            fit_monitor(HWND(dw.bg_hwnd as *mut _), Role::Background, mon);
            if i >= prev_len {
                unsafe {
                    let _ = ShowWindowAsync(HWND(dw.bg_hwnd as *mut _), if show_bg { SW_SHOWNOACTIVATE } else { SW_HIDE });
                    if snap.overlay_visible {
                        let _ = SetWindowPos(
                            HWND(dw.overlay_hwnd as *mut _),
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                        );
                    }
                }
            }
        }
        self.pairs()
    }

    /// Shows, moves or hides the menu window to match the snapshot. Like
    /// `fit_all`, outside any GPUI update. Returns whether it's up.
    fn place_menu(&self, snap: &crate::shared::Snapshot, shown: &mut Option<u64>) -> bool {
        let hwnd = HWND(self.menu_hwnd as *mut _);
        let want = snap.menu.as_ref().map(|m| m.id);
        if want != *shown {
            *shown = want;
            match &snap.menu {
                Some(m) => {
                    // This thread may see DPI-scaled coordinates; the engine's are physical.
                    let (sw, _) = screen_size();
                    let k = sw as f64 / snap.screen_w.max(1.0);
                    let mon = snap
                        .monitors
                        .iter()
                        .find(|mon| mon.contains((m.x, m.y)))
                        .or_else(|| snap.monitors.first())
                        .copied()
                        .unwrap_or_else(|| {
                            let (_, sh) = screen_size();
                            Monitor { w: sw, h: sh, scale: primary_dpi() as f64 / 96.0, primary: true, ..Default::default() }
                        });
                    let s = mon.scale * k;
                    let (w, h) = ((menu::WIDTH as f64 * s).round(), (menu::height(m) as f64 * s).round());
                    let (mx, my) = (m.x * k, m.y * k);
                    let (ml, mt, mr, mb) =
                        (mon.x as f64 * k, mon.y as f64 * k, (mon.x + mon.w) as f64 * k, (mon.y + mon.h) as f64 * k);
                    // Opens down and right of the cursor, flipped where it would leave its monitor.
                    let x = if mx + w > mr { mx - w } else { mx }.clamp(ml, (mr - w).max(ml));
                    let y = if my + h > mb { my - h } else { my }.clamp(mt, (mb - h).max(mt));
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
        let Some(mut canvases) = open_canvases(cx, &shared, &engine) else {
            log!("couldn't open the canvas windows");
            cx.quit();
            return;
        };
        if let Some(tray) = crate::tray::create(&shared, &engine) {
            cx.set_global(tray);
        }
        let primary_overlay = canvases.displays.first().map_or(0, |d| d.overlay_hwnd);
        let map = minimap::open(cx, &shared, &engine, primary_overlay);

        let (shared, engine) = (shared.clone(), engine.clone());
        let ui_rx = ui_rx.clone();
        cx.spawn(async move |cx| {
            // Out here (between updates) GPUI can take the resize in.
            canvases.fit_all();
            engine.send(Command::Attach { displays: canvases.pairs() });
            let mut activatable: Option<isize> = None;
            let mut overlay_was_up = false;
            let mut menu_shown = None;
            let mut strips: Vec<strips::Strip> = Vec::new();
            let mut hint: Option<strips::Hint> = None;
            let mut pip_bar: Option<pip::PipBar> = None;
            let mut map = map;
            while let Ok(event) = ui_rx.recv().await {
                if event == UiEvent::Screen {
                    let pairs = canvases.sync_displays(cx, &shared, &engine);
                    if let Some(m) = map.as_mut() {
                        m.reset_placed();
                    }
                    engine.send(Command::Displays(pairs));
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
                let mut paint: Vec<isize> = Vec::new();
                let _ = cx.update(|cx| match event {
                    UiEvent::Redraw => {
                        let snap = shared.snap();
                        if let Some(hwnd) = activatable.filter(|_| snap.mode != Mode::Search) {
                            activatable = None;
                            set_noactivate(hwnd, true);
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
                            for d in &canvases.displays {
                                let _ = d.overlay.update(cx, |_, _, cx| cx.notify());
                                paint.push(d.overlay_hwnd);
                            }
                        }
                        if bg {
                            for d in &canvases.displays {
                                let _ = d.bg.update(cx, |_, _, cx| cx.notify());
                                paint.push(d.bg_hwnd);
                            }
                        }
                        // With nothing about to render, nothing would ask for the next one.
                        if !overlay && !(bg && !snap.paused) {
                            shared.redraw_taken();
                        }
                    }
                    UiEvent::FocusSearch => {
                        // The overlay never takes focus, except to type a query.
                        let snap = shared.snap();
                        if let Some(dw) = canvases.displays.get(snap.search_monitor).or_else(|| canvases.displays.first()) {
                            let target_hwnd = dw.overlay_hwnd;
                            if let Some(prev) = activatable.replace(target_hwnd).filter(|&p| p != target_hwnd) {
                                set_noactivate(prev, true);
                            }
                            set_noactivate(target_hwnd, false);
                            let _ = dw.overlay.update(cx, |view, window, _| {
                                window.activate_window();
                                window.focus(&view.focus);
                            });
                            unsafe {
                                let overlay = HWND(target_hwnd as *mut _);
                                let _ = SetForegroundWindow(overlay);
                                // From here keys reach the panel itself; until it
                                // has them, the keyboard hook passes typing on.
                                if GetForegroundWindow() == overlay {
                                    crate::engine::keys::set_capturing(false);
                                }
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
                for hwnd in paint.into_iter().chain(strip_paint) {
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
    let mons = crate::engine::wins::monitor_infos();
    let mut displays = Vec::with_capacity(mons.len());
    for (i, &mon) in mons.iter().enumerate() {
        displays.push(open_display(cx, i, mon, shared, engine)?);
    }
    let (menu, menu_hwnd) = open_menu(cx, shared, engine)?;
    Some(Canvases { displays, menu, menu_hwnd })
}

fn open_display(cx: &mut App, idx: usize, mon: Monitor, shared: &Shared, engine: &EngineHandle) -> Option<DisplayWindows> {
    let mon_cell = Rc::new(Cell::new(mon));
    let idx_cell = Rc::new(Cell::new(idx));
    let (overlay, overlay_hwnd) = open_canvas(cx, Role::Overlay, mon, mon_cell.clone(), idx_cell.clone(), shared, engine)?;
    let (bg, bg_hwnd) = open_canvas(cx, Role::Background, mon, mon_cell.clone(), idx_cell.clone(), shared, engine)?;
    Some(DisplayWindows { mon, mon_cell, idx_cell, overlay, overlay_hwnd, bg, bg_hwnd })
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

fn display_id_for(cx: &App, mon: Monitor) -> Option<DisplayId> {
    let scale = mon.scale as f32;
    let lx = mon.x as f32 / scale;
    let ly = mon.y as f32 / scale;
    let lw = mon.w as f32 / scale;
    let lh = mon.h as f32 / scale;
    cx.displays().into_iter().find_map(|d| {
        let b = d.bounds();
        let ok = (f32::from(b.origin.x) - lx).abs() < 4.0
            && (f32::from(b.origin.y) - ly).abs() < 4.0
            && (f32::from(b.size.width) - lw).abs() < 4.0
            && (f32::from(b.size.height) - lh).abs() < 4.0;
        ok.then(|| d.id())
    })
}

fn open_canvas(
    cx: &mut App,
    role: Role,
    mon: Monitor,
    mon_cell: Rc<Cell<Monitor>>,
    idx_cell: Rc<Cell<usize>>,
    shared: &Shared,
    engine: &EngineHandle,
) -> Option<(WindowHandle<CanvasView>, isize)> {
    // Created at its monitor's size and scale so GPUI never has to resize the
    // swap chain on startup.
    let scale = mon.scale as f32;
    let bounds = Bounds::new(
        point(px(mon.x as f32 / scale), px(mon.y as f32 / scale)),
        size(px(mon.w as f32 / scale), px(mon.h as f32 / scale)),
    );
    let display_id = display_id_for(cx, mon);
    let (shared, engine) = (shared.clone(), engine.clone());
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| CanvasView::new(shared, engine, role, mon_cell, idx_cell, cx)),
        )
        .map_err(|e| log!("open_window failed: {e}"))
        .ok()?;
    let hwnd = handle
        .update(cx, |view, window, cx| {
            // These are the canvas itself; Alt+F4 (the overlay is focusable
            // while searching) must not destroy them behind the engine's back.
            window.on_window_should_close(cx, |_, _| false);
            let h = hwnd_of(window);
            if let Some(id) = h {
                view.hwnd = id;
                crate::icons::register_atlas(id);
            }
            h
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

/// Covers `mon` with the window's client area.
fn fit_monitor(hwnd: HWND, role: Role, mon: Monitor) {
    let order = if role == Role::Overlay { HWND_TOPMOST } else { HWND_BOTTOM };
    let (l, t) = place(hwnd, order, mon.x, mon.y, mon.w, mon.h);
    if role == Role::Overlay {
        // Browsers (Chromium, Firefox) stop painting while a window covers
        // them, but don't count one whose region isn't a plain rectangle.
        // A one-pixel notch in the corner keeps them painting under the
        // overlay, so their thumbnails stay live (and redraw after a resize).
        unsafe {
            let rgn = CreateRectRgn(l, t, l + mon.w, t + mon.h);
            let notch = CreateRectRgn(l + mon.w - 1, t + mon.h - 1, l + mon.w, t + mon.h);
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
    if msg == WM_DISPLAYCHANGE {
        let was_visible = IsWindowVisible(hwnd).as_bool();
        let res = DefSubclassProc(hwnd, msg, wp, lp);
        if !was_visible {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        let engine = ENGINE_HWND.load(Ordering::Acquire);
        let _ = PostMessageW(Some(HWND(engine as *mut _)), WM_APP_SCREEN, WPARAM(0), LPARAM(0));
        return res;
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
