//! DWM thumbnail plumbing: showing the overlay, registering a thumbnail per
//! window and telling DWM where each one goes as the camera moves.

use std::time::Instant;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::engine::wins;
use crate::shared::Monitor;
use crate::ui::search;

/// Opacity of a window being dropped into another's tabs.
const GHOST: u8 = 110;

use super::stacking::Dialog;
use super::{cursor, Canvas, Win, DIMMED, RELEASE_DELAY_MS, TIMER_HIDE, TIMER_REFRESH, TIMER_RELEASE};

/// What a thumbnail was last told, so unchanged ones aren't sent to DWM again.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Thumb {
    dest: RECT,
    source: RECT,
    opacity: u8,
    visible: bool,
}

/// One display's overlay, as placing that display's thumbnails needs it.
struct Overlay {
    hwnd: HWND,
    mon: Monitor,
    /// The overlay's client area from its window corner, which GPUI insets by
    /// an invisible frame.
    offset: (i32, i32),
    /// The search panel's `(left, top, right, bottom)`, when this display is
    /// the one showing it.
    panel: Option<(f64, f64, f64, f64)>,
}

impl Canvas {
    /// Real windows have been moved; drop the overlay.
    pub(super) fn hide_overlay(&mut self) {
        self.end_live();
        self.cancel_hide();
        unsafe {
            for d in &self.displays {
                let _ = ShowWindowAsync(d.overlay, SW_HIDE);
            }
            SetTimer(Some(self.hwnd), TIMER_RELEASE, RELEASE_DELAY_MS, None);
        }
        self.unregister_esc();
        self.menu = None;
        self.shown = false;
        // Moves while the overlay was up weren't looked at: a maximized tab
        // group's window put back to full size gets shorter by its bar again.
        self.fix_maximized_tabs();
        self.hovered = None;
        self.drag = None;
        self.selected.clear();
        self.hover_edge = 0;
        self.peek = None;
        self.arm_peek();
        self.dirty = true;
        if let Some(h) = self.pending_focus.take() {
            // The landing handed it the keyboard already, unless refused.
            if !wins::has_focus(h) {
                wins::activate(h);
            }
            self.focused = Some(h.0 as isize);
            self.lift_sheets(h.0 as isize);
        }
        // Tab bars sit right above their windows, which may have changed
        // places.
        if !self.tabs.is_empty() {
            self.shared.emit(crate::shared::UiEvent::TabsMoved);
        }
        self.place_pending();
    }

    /// Show the overlay with thumbnails standing in for the real windows.
    pub(super) fn begin(&mut self) {
        self.cancel_hide();
        if self.shown || !self.attached || !self.cfg().canvas {
            return;
        }
        if self.displays.iter().any(|d| !unsafe { IsWindow(Some(d.overlay)) }.as_bool()) {
            log!("an overlay window is gone; quitting");
            self.quit();
            return;
        }
        self.pending_focus = None;
        self.drag = None;
        self.stop_timer(TIMER_REFRESH);
        self.refresh_since = None;
        self.sync(true);
        self.origin = (self.cam_x, self.cam_y);
        // Leaving the overview steps back into the window it came up over.
        let front = unsafe { GetForegroundWindow() };
        self.entered = self.index(front.0 as isize).map(|_| front);
        self.shown = true;
        self.fresh = true;
        // Publish before the overlay appears so its first frame is current.
        self.publish();
        unsafe {
            for d in &self.displays {
                let _ = SetWindowPos(
                    d.overlay,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
            }
        }
        // Bottom-most first so later (higher) windows draw on top; a
        // window's second thumbnail goes right after its first so it keeps
        // the same place in the stack.
        for i in (0..self.wins.len()).rev() {
            self.register(i);
        }
        // Tiles float above the overlay too.
        self.raise_pips();
        self.update_view();
    }

    /// Gives window `i` its thumbnail on every display's overlay, drawn above
    /// every existing one.
    pub(super) fn register(&mut self, i: usize) {
        let w = &mut self.wins[i];
        // Its dialogs go on top of it, the front one last.
        let dialogs = w.dialogs.iter_mut().rev().map(|d| (d.hwnd, &mut d.thumbs));
        for (h, thumbs) in std::iter::once((w.hwnd, &mut w.thumbs)).chain(dialogs) {
            drop_thumbs(thumbs);
            for d in &self.displays {
                let thumb = unsafe { DwmRegisterThumbnail(d.overlay, h) }.unwrap_or(0);
                if thumb != 0 {
                    thumbs.push((d.overlay, thumb, None));
                }
            }
        }
    }

    /// Draws window `i` afresh with everything in front of it, so it (and
    /// any new dialog) keeps its place in the stack.
    pub(super) fn register_from(&mut self, i: usize) {
        for k in (0..=i).rev() {
            self.register(k);
        }
    }

    pub(super) fn unregister(w: &mut Win) {
        drop_thumbs(&mut w.thumbs);
        for d in &mut w.dialogs {
            drop_thumbs(&mut d.thumbs);
        }
    }

    /// Brings window `i` to the top of the overlay (a window being dragged
    /// shouldn't slide under the others).
    pub(super) fn raise(&mut self, i: usize) {
        let mut w = self.wins.remove(i);
        Self::unregister(&mut w);
        self.wins.insert(0, w);
        self.register(0);
    }

    pub(super) fn release_thumbnails(&mut self) {
        self.stop_timer(TIMER_RELEASE);
        for w in &mut self.wins {
            Self::unregister(w);
        }
    }

    /// Input moved the camera or windows: the next frame updates the view,
    /// so however fast input comes, thumbnails move once per refresh.
    pub(super) fn queue_view(&mut self) {
        if !self.shown {
            return self.update_view();
        }
        self.pacer.queue(Instant::now());
        self.ticker.start();
    }

    /// Point the thumbnails at the current camera, then queue a UI redraw.
    pub(super) fn update_view(&mut self) {
        self.pacer.applied();
        self.dirty = true;
        if !self.shown {
            return;
        }
        // The camera or the windows may have moved under a still mouse.
        if self.drag.is_none() {
            let p = cursor();
            let hovered = self.hit(p).map(|i| self.wins[i].id());
            self.hovered = hovered;
            self.sync_live(p);
        }
        self.arm_peek();
        let cam = (self.cam_x, self.cam_y, self.zoom);
        let matching = self.search.as_ref().map(|s| &s.results);
        // A window about to be dropped into tabs goes see-through, so the
        // one it joins (and the preview above it) shows.
        let mut ghosts = self.tab_ghosts();
        ghosts.extend(self.drag.as_ref().filter(|d| d.tab_drop.is_some()).and_then(|d| d.target));
        // Thumbnails are placed from each overlay's window corner, while
        // everything else (rings, hit tests) uses its client area, which GPUI
        // insets by an invisible frame. Only the search monitor clips for the
        // search panel.
        let overlays: Vec<Overlay> = self
            .displays
            .iter()
            .enumerate()
            .map(|(di, d)| {
                let panel = if di == self.search_monitor {
                    self.search.as_ref().map(|s| search::panel_rect(s, d.mon.w as f64, d.mon.scale))
                } else {
                    None
                };
                Overlay { hwnd: d.overlay, mon: d.mon, offset: wins::client_offset(d.overlay), panel }
            })
            .collect();
        for w in &mut self.wins {
            let full = screen_rect(w, cam);
            let dim = matching.is_some_and(|m| !m.contains(&w.id()));
            let opacity = if ghosts.contains(&w.id()) { GHOST } else if dim { DIMMED } else { 255 };
            send_view(&overlays, &mut w.thumbs, full, (w.w, w.h), opacity);
            let spots: Vec<RECT> = w.dialogs.iter().map(|d| dialog_screen_rect(w, d, cam)).collect();
            for (d, r) in w.dialogs.iter_mut().zip(spots) {
                send_view(&overlays, &mut d.thumbs, r, (d.w, d.h), opacity);
            }
        }
    }

    /// The overlay stays up after all (new motion), or is hiding now.
    pub(super) fn cancel_hide(&mut self) {
        self.stop_timer(TIMER_HIDE);
        self.dirty |= self.hiding;
        self.hiding = false;
    }
}

/// Tells DWM where a window (or dialog) `size` big that fills `full` on
/// screen shows on each overlay.
fn send_view(overlays: &[Overlay], thumbs: &mut [(HWND, isize, Option<Thumb>)], full: RECT, size: (f64, f64), opacity: u8) {
    for o in overlays {
        let Some((_, thumb, shown)) = thumbs.iter_mut().find(|(h, _, _)| *h == o.hwnd) else {
            continue;
        };
        if *thumb == 0 {
            continue;
        }
        let (ox, oy) = o.offset;
        let (mx, my) = (o.mon.x, o.mon.y);
        let local_full = RECT {
            left: full.left - mx,
            top: full.top - my,
            right: full.right - mx,
            bottom: full.bottom - my,
        };
        let mut r = local_full;
        if let Some((pl, _, pr, pb)) = o.panel {
            let pb = pb.ceil() as i32;
            if r.top < pb && (r.left as f64) < pr && (r.right as f64) > pl {
                r.top = pb;
            }
        }
        let visible =
            r.right > r.left.max(0) && r.bottom > r.top.max(0) && r.left < o.mon.w && r.top < o.mon.h;
        let source = source_rect(r, local_full, size.0, size.1);
        let dest = RECT { left: r.left + ox, top: r.top + oy, right: r.right + ox, bottom: r.bottom + oy };
        let next = Thumb { dest, source, opacity, visible };
        // Off-screen thumbnails that stay off-screen need nothing at all.
        let same = shown.is_some_and(|s| s == next || (!s.visible && !visible));
        if same {
            continue;
        }
        *shown = Some(next);
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_RECTSOURCE
                | DWM_TNP_VISIBLE
                | DWM_TNP_OPACITY
                | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: dest,
            rcSource: source,
            opacity: next.opacity,
            fVisible: visible.into(),
            fSourceClientAreaOnly: false.into(),
        };
        unsafe {
            let _ = DwmUpdateThumbnailProperties(*thumb, &props);
        }
    }
}

/// Lets go of a window's thumbnails.
pub(super) fn drop_thumbs(thumbs: &mut Vec<(HWND, isize, Option<Thumb>)>) {
    for (_, thumb, _) in thumbs.drain(..) {
        if thumb != 0 {
            unsafe {
                let _ = DwmUnregisterThumbnail(thumb);
            }
        }
    }
}

/// Where dialog `d` of window `w` is on the overlay.
pub(super) fn dialog_screen_rect(w: &Win, d: &Dialog, (cam_x, cam_y, zoom): (f64, f64, f64)) -> RECT {
    let (l, t) = ((w.x + d.dx - cam_x) * zoom, (w.y + d.dy - cam_y) * zoom);
    RECT {
        left: l.round() as i32,
        top: t.round() as i32,
        right: (l + d.w * zoom).round() as i32,
        bottom: (t + d.h * zoom).round() as i32,
    }
}

fn screen_rect(w: &Win, (cam_x, cam_y, zoom): (f64, f64, f64)) -> RECT {
    let l = (w.x - cam_x) * zoom;
    let t = (w.y - cam_y) * zoom;
    RECT {
        left: l.round() as i32,
        top: t.round() as i32,
        right: (l + w.w * zoom).round() as i32,
        bottom: (t + w.h * zoom).round() as i32,
    }
}

/// The part of a `w` x `h` window that `piece` shows, where the whole
/// window would fill `full` on screen.
fn source_rect(piece: RECT, full: RECT, w: f64, h: f64) -> RECT {
    let kx = w / (full.right - full.left).max(1) as f64;
    let ky = h / (full.bottom - full.top).max(1) as f64;
    let sx = |x: i32| ((x - full.left) as f64 * kx).round() as i32;
    let sy = |y: i32| ((y - full.top) as f64 * ky).round() as i32;
    RECT { left: sx(piece.left), top: sy(piece.top), right: sx(piece.right), bottom: sy(piece.bottom) }
}

/// The visible frame's screen rect (hit testing, unlike the thumbnail,
/// leaves out the invisible borders).
pub(super) fn vis_screen_rect(w: &Win, (cam_x, cam_y, zoom): (f64, f64, f64)) -> RECT {
    let (x, y, vw, vh) = w.vis();
    let (l, t) = ((x - cam_x) * zoom, (y - cam_y) * zoom);
    RECT { left: l as i32, top: t as i32, right: (l + vw * zoom) as i32, bottom: (t + vh * zoom) as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    #[test]
    fn source_follows_the_piece() {
        // A 1000 x 800 window shown at half size from (100, 100).
        let full = rect(100, 100, 600, 500);
        assert_eq!(source_rect(full, full, 1000.0, 800.0), rect(0, 0, 1000, 800));
        assert_eq!(source_rect(rect(400, 200, 600, 500), full, 1000.0, 800.0), rect(600, 200, 1000, 800));
    }
}
