//! Move & Resize: the keyboard puts the window in front in a part of the
//! screen it's on (see `placement`). At 1:1 that's the real window moved
//! within its monitor's work area, visible frame to the pixel; the canvas
//! follows it as it does any window moved on the desktop. In the overview
//! the camera first flies in to the screen-sized frame around the window,
//! and the window takes its place once the canvas is back to real windows.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::engine::placement::{self, Place};
use crate::engine::wins;

use super::tabs::bar_height;
use super::Canvas;

/// A place asked for in the overview is applied if the landing it waits
/// for comes within this long.
const PLACE_AFTER: Duration = Duration::from_secs(3);

impl Canvas {
    /// A Move & Resize key.
    pub fn place_key(&mut self, p: Place) {
        if !self.attached || self.quitting || self.paused {
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        if fg.0.is_null() || wins::is_ours(fg) || !wins::is_app_window(fg) {
            return;
        }
        // Parked in a picture in picture tile: it isn't on screen to place.
        if self.is_pipped(fg.0 as isize) || self.is_pipped(wins::root_owner(fg).0 as isize) {
            return;
        }
        if !self.shown {
            self.place_now(fg, p);
            return;
        }
        // Mid-gesture, or a search or menu up: not now.
        if !self.overview || self.search.is_some() || self.menu.is_some() || self.drag.is_some() {
            return;
        }
        let Some(i) = self.index(fg.0 as isize) else { return };
        let vis = self.wins[i].vis();
        // The 1:1 frame the window is in: where the overview came up from
        // if it's there, else the screen centred on it.
        let (ox, oy) = self.origin;
        let (cx, cy) = (vis.0 + vis.2 / 2.0, vis.1 + vis.3 / 2.0);
        let inside = self.displays.iter().any(|d| {
            let (mx, my, mw, mh) = d.mon.rect();
            cx >= ox + mx && cx < ox + mx + mw && cy >= oy + my && cy < oy + my + mh
        });
        let (fx, fy) = if inside { (ox, oy) } else { self.centre_on(self.wins[i].vis()) };
        self.place_after = Some((fg.0 as isize, p, Instant::now()));
        self.animate_to(fx, fy, 1.0, true, Some(fg));
    }

    /// The canvas is back to real windows: a place asked for in the
    /// overview happens now.
    pub(super) fn place_pending(&mut self) {
        let Some((id, p, at)) = self.place_after.take() else { return };
        if at.elapsed() <= PLACE_AFTER {
            self.place_now(HWND(id as *mut _), p);
        }
    }

    /// Puts real window `h` at `p` on its monitor.
    fn place_now(&mut self, h: HWND, p: Place) {
        let id = h.0 as isize;
        let Some(mut work) = work_area(h) else { return };
        // A tab group's bar sits on top of its window; it stays on screen.
        if let Some(g) = self.tab_group(id) {
            if self.tabs[g].active == id && self.tabs[g].split.is_none() {
                work.1 += bar_height(h);
                work.3 -= bar_height(h);
            }
        }
        unsafe {
            if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
        }
        let Some(r) = wins::window_rect(h) else { return };
        let inset = wins::frame_inset(h, &r);
        let vis = (
            r.left as f64 + inset.0,
            r.top as f64 + inset.1,
            (r.right - r.left) as f64 - inset.0 - inset.2,
            (r.bottom - r.top) as f64 - inset.1 - inset.3,
        );
        let to = placement::target(p, work, vis);
        let (x, y, w, hgt) = placement::window_rect(to, inset);
        let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
        if wins::is_hung(h) {
            flags |= SWP_ASYNCWINDOWPOS;
        }
        unsafe {
            let _ = SetWindowPos(h, None, x, y, w, hgt, flags);
        }
        // An app with a minimum size can refuse the target: slide it back so
        // it doesn't hang off the work area. (Hung apps' moves are async, so
        // there's nothing to read yet.)
        if !wins::is_hung(h) {
            if let Some(r2) = wins::window_rect(h) {
                let inset2 = wins::frame_inset(h, &r2);
                let vis2 = (
                    r2.left as f64 + inset2.0,
                    r2.top as f64 + inset2.1,
                    (r2.right - r2.left) as f64 - inset2.0 - inset2.2,
                    (r2.bottom - r2.top) as f64 - inset2.1 - inset2.3,
                );
                let fit = placement::shift_into(work, vis2);
                if (fit.0 - vis2.0).abs() >= 1.0 || (fit.1 - vis2.1).abs() >= 1.0 {
                    let (fx, fy, _, _) = placement::window_rect(fit, inset2);
                    unsafe {
                        let _ = SetWindowPos(h, None, fx, fy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                }
            }
        }
        // Not maximized any more; the canvas picks up the new spot from the
        // move (see `follow_moves`).
        if let Some(i) = self.index(id) {
            let win = &mut self.wins[i];
            (win.maximized, win.normal) = (false, None);
        }
        if let Some(g) = self.tab_group(id) {
            self.tabs[g].zoom = None;
        }
        log!("placed a window: {}", p.label());
    }
}

/// The work area `(x, y, w, h)` of the monitor `h` is on.
fn work_area(h: HWND) -> Option<placement::Rect> {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let ok = unsafe { GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() };
    let r = mi.rcWork;
    (ok && r.right > r.left && r.bottom > r.top)
        .then(|| (r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64))
}
