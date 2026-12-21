//! Picture in picture: any window shrinks into a small live tile floating
//! in a corner of the screen, above everything (the overview and maximized
//! windows too), never taking the keyboard. With several displays a tile
//! rests in the work area of the display it was made or dropped on.
//!
//! A tile is a small window of the engine's own showing the real window as
//! a DWM thumbnail. The real window leaves the canvas meanwhile and waits
//! off screen, parked like a hidden tab (rescue and the watchdog bring it
//! back if Apeiron dies). Not quite all of it, though: browsers and other
//! Chromium apps stop painting once no part of their window is on a screen
//! or uncovered, which would freeze the tile. So it's kept topmost with only
//! its bottom-right pixel (normally in its invisible resize border) on a
//! display's top-left corner, under a one-pixel window of ours that
//! takes the mouse there. The topmost flag goes back as it was when the
//! window leaves its tile; it's recorded so a rescue puts it back too.
//!
//! Tiles move on springs. Dragged and let go, one rests in the corner it's
//! nearest (or thrown at), stacking with the tiles already there; pushed
//! past a side edge it tucks away with a sliver showing. Clicking it flies
//! the window back to its spot on the canvas and steps in. Tiles aren't
//! kept across restarts.

use std::sync::Once;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::engine::wins;
use crate::shared::{Monitor, PipSnap, WinInfo, PIP_BACK, PIP_BODY, PIP_CLOSE};
use crate::ui::pip as chrome;

use super::pip_math::{self, Area, Corner, Rect, Rest, Spring};
use super::thumbs::vis_screen_rect;
use super::{cursor, Canvas, Win};

/// Sizes in logical pixels (times the screen's scale).
const DEFAULT_W: f64 = 320.0;
const MIN_W: f64 = 180.0;
const MAX_W: f64 = 640.0;
/// Of the work area, at most.
const MAX_W_SHARE: f64 = 0.45;
const MAX_H_SHARE: f64 = 0.5;
const MARGIN: f64 = 16.0;
const GAP: f64 = 12.0;
/// How much of a tucked tile still shows.
const SLIVER: f64 = 18.0;
/// The mouse moves this far with the button down before it's a drag.
const DRAG_SLOP: f64 = 4.0;
/// A wheel notch scales a tile by e^this.
const WHEEL_STEP: f64 = 0.1;
/// Fastest a thrown tile starts its spring, px/s.
const MAX_THROW: f64 = 3000.0;
/// A drag whose last move is older than this lets go standing still.
const THROW_STALE: Duration = Duration::from_millis(60);
const MAX_TILES: usize = 8;
/// Tucked tiles are dimmed a little.
const TUCKED_ALPHA: f64 = 165.0;

#[derive(Default)]
pub(super) struct PipState {
    tiles: Vec<Pip>,
    /// The tile under the mouse and the part of it.
    hover: Option<(isize, u8)>,
    /// Bumped as tiles arrive in a corner (the newest stacks outermost).
    seq: u64,
    /// The one-pixel window covering the parked windows' visible pixel.
    cap: isize,
    last_step: Option<Instant>,
    /// Windows we made topmost, mirrored to disk for a rescue.
    raised: std::collections::HashSet<isize>,
}

pub(super) struct Pip {
    win: Win,
    tile: HWND,
    thumb: isize,
    /// The work area of the display it rests on.
    area: Area,
    rest: Rest,
    order: u64,
    /// Resting width, physical pixels; the height follows the aspect.
    width: f64,
    /// The window's visible frame, width over height.
    aspect: f64,
    x: Spring,
    y: Spring,
    w: Spring,
    alpha: Spring,
    drag: Option<TileDrag>,
    /// Going back to the canvas: `true` steps in (flies to it and gives it
    /// the keyboard), `false` just puts it back.
    leaving: Option<bool>,
    was_topmost: bool,
    /// `TrackMouseEvent` is watching for the mouse to leave.
    tracking: bool,
    /// What the tile window and thumbnail were last told.
    applied: Option<(i32, i32, i32, i32, u8)>,
    moving: bool,
}

struct TileDrag {
    press: (f64, f64),
    /// The cursor's offset from the tile's top-left.
    grab: (f64, f64),
    part: u8,
    moved: bool,
    vel: (f64, f64),
    last: ((f64, f64), Instant),
}

impl Pip {
    fn id(&self) -> isize {
        self.win.id()
    }

    fn rect(&self) -> Rect {
        (self.x.pos, self.y.pos, self.w.pos, self.w.pos / self.aspect)
    }

    fn tucked(&self) -> bool {
        matches!(self.rest, Rest::Tucked(..))
    }

    fn settled(&self) -> bool {
        self.x.settled() && self.y.settled() && self.w.settled() && self.alpha.settled()
    }

    fn step(&mut self, dt: f64) {
        if self.drag.as_ref().is_none_or(|d| !d.moved) {
            self.x.step(dt);
            self.y.step(dt);
        }
        self.w.step(dt);
        self.alpha.step(dt);
    }

    /// Moves the tile window and its thumbnail to where the springs are.
    fn apply(&mut self) {
        let (x, y, w, h) = self.rect();
        let a = self.alpha.pos.round().clamp(0.0, 255.0) as u8;
        let next = (x.round() as i32, y.round() as i32, (w.round() as i32).max(1), (h.round() as i32).max(1), a);
        if self.applied == Some(next) {
            return;
        }
        let resized = self.applied.is_none_or(|p| (p.2, p.3, p.4) != (next.2, next.3, next.4));
        self.applied = Some(next);
        unsafe {
            let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
            let _ = SetWindowPos(self.tile, None, next.0, next.1, next.2, next.3, flags);
        }
        if resized && self.thumb != 0 {
            let (l, t, r, b) = self.win.inset;
            let source = windows::Win32::Foundation::RECT {
                left: l.round() as i32,
                top: t.round() as i32,
                right: (self.win.w - r).round() as i32,
                bottom: (self.win.h - b).round() as i32,
            };
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_RECTSOURCE
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: windows::Win32::Foundation::RECT { left: 0, top: 0, right: next.2, bottom: next.3 },
                rcSource: source,
                opacity: a,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(self.thumb, &props);
            }
        }
    }
}

impl Canvas {
    pub(super) fn is_pipped(&self, id: isize) -> bool {
        self.pip.tiles.iter().any(|p| p.id() == id)
    }

    /// The windows in tiles, with the canvas spots they go back to.
    pub(super) fn pip_wins(&self) -> impl Iterator<Item = &Win> {
        self.pip.tiles.iter().map(|p| &p.win)
    }

    /// A window in a tile, to move the canvas spot it goes back to.
    pub(super) fn pip_win_mut(&mut self, id: isize) -> Option<&mut Win> {
        self.pip.tiles.iter_mut().find(|p| p.id() == id).map(|p| &mut p.win)
    }

    fn pip_at(&self, id: isize) -> Option<usize> {
        self.pip.tiles.iter().position(|p| p.id() == id)
    }

    fn pip_of_tile(&self, tile: HWND) -> Option<usize> {
        self.pip.tiles.iter().position(|p| p.tile == tile)
    }

    /// The shortcut: the window in front (in the overview, the one under
    /// the mouse or the one selected) goes into a tile. With none, the
    /// newest tile comes back.
    pub fn pip_key(&mut self) {
        if !self.attached || self.quitting || self.paused || !self.cfg().canvas {
            return;
        }
        let target = if self.shown {
            self.hovered.or(match self.selected.as_slice() {
                [id] => Some(*id),
                _ => None,
            })
        } else {
            let fg = unsafe { GetForegroundWindow() };
            [fg, wins::root_owner(fg)].into_iter().map(|h| h.0 as isize).find(|&id| self.index(id).is_some())
        };
        match target {
            Some(id) => self.picture_in_picture(id),
            None => {
                let newest = self.pip.tiles.iter().filter(|p| p.leaving.is_none()).max_by_key(|p| p.order).map(Pip::id);
                if let Some(id) = newest {
                    self.unpip(id, true);
                }
            }
        }
    }

    /// Whether canvas window `id` can go into a tile.
    pub(super) fn can_pip(&self, id: isize) -> bool {
        self.cfg().canvas && self.index(id).is_some() && self.tab_group(id).is_none() && self.pip.tiles.len() < MAX_TILES
    }

    /// Shrinks canvas window `id` into a tile in the nearest corner.
    pub(super) fn picture_in_picture(&mut self, id: isize) {
        if !self.can_pip(id) {
            return;
        }
        let Some(i) = self.index(id) else { return };
        self.close_menu();
        if self.live.is_some_and(|l| l.hwnd.0 as isize == id) {
            self.end_live();
        }
        self.unstick(&[id]);
        self.selected.retain(|&s| s != id);
        let mut w = self.wins.remove(i);
        Self::unregister(&mut w);
        let h = w.hwnd;
        // Where it's drawn right now: the tile starts exactly there.
        let start: Rect = if self.shown {
            let r = vis_screen_rect(&w, (self.cam_x, self.cam_y, self.zoom));
            (r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64)
        } else {
            if let Some(r) = wins::window_rect(h) {
                // Idle, the canvas mirrors the screen.
                (w.x, w.y) = (self.cam_x + r.left as f64, self.cam_y + r.top as f64);
            }
            let (x, y, vw, vh) = w.vis();
            (x - self.cam_x, y - self.cam_y, vw, vh)
        };
        let (_, _, vw, vh) = w.vis();
        let aspect = if vw > 0.0 && vh > 0.0 { vw / vh } else { 16.0 / 9.0 };
        let r = |v: f64| v.round() as i32;
        let Some(tile) = create_tile((r(start.0), r(start.1), r(start.2).max(1), r(start.3).max(1)), false) else {
            log!("couldn't open a picture in picture tile");
            self.wins.insert(i, w);
            return;
        };
        let thumb = unsafe { DwmRegisterThumbnail(tile, h) }.unwrap_or(0);
        let was_topmost = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0;
        log!("picture in picture: {}", w.exe);
        park(h, w.w, w.h);
        w.placed = None;
        self.parked.insert(id);
        wins::save_parked(&self.parked);
        if !was_topmost {
            self.pip.raised.insert(id);
            wins::save_raised(&self.pip.raised);
        }
        self.pip.seq += 1;
        // The corner nearest it, on the display it's drawn on.
        let centre = (start.0 + start.2 / 2.0, start.1 + start.3 / 2.0);
        let area = area_at(centre);
        let corner = pip_math::nearest_corner(area, centre);
        let mut p = Pip {
            win: w,
            tile,
            thumb,
            area,
            rest: Rest::Corner(corner),
            order: self.pip.seq,
            width: DEFAULT_W * self.scale_at(centre),
            aspect,
            x: Spring::at(start.0),
            y: Spring::at(start.1),
            w: Spring::at(start.2.max(1.0)),
            alpha: Spring::at(255.0),
            drag: None,
            leaving: None,
            was_topmost,
            tracking: false,
            applied: None,
            moving: true,
        };
        p.apply();
        unsafe {
            let _ = ShowWindow(tile, SW_SHOWNOACTIVATE);
        }
        self.pip.tiles.push(p);
        self.show_cap();
        self.raise_pips();
        self.relayout_pips();
        if self.hovered == Some(id) {
            self.hovered = None;
        }
        // The keyboard shouldn't stay with a window that's out of sight:
        // the next window on screen gets it.
        if !self.shown && unsafe { GetForegroundWindow() } == h {
            let next = self.wins.iter().find(|o| o.placed.is_some_and(|r| wins::reachable(o.hwnd, &r))).map(|o| o.hwnd);
            if let Some(next) = next {
                self.focused = Some(next.0 as isize);
                wins::activate(next);
            }
        }
        self.update_view();
    }

    /// Takes window `id` out of its tile, back to its spot on the canvas.
    /// `step_in`: the camera goes there and the window gets the keyboard;
    /// otherwise it's just put back where it was.
    pub(super) fn unpip(&mut self, id: isize, step_in: bool) {
        let Some(k) = self.pip_at(id) else { return };
        let p = &mut self.pip.tiles[k];
        if p.leaving == Some(true) || (p.leaving.is_some() && !step_in) {
            return;
        }
        p.drag = None;
        p.leaving = Some(step_in);
        let (x, y, vw, vh) = p.win.vis();
        let spot = (p.win.x, p.win.y, p.win.w, p.win.h);
        if self.pip.hover.is_some_and(|(h, _)| h == id) {
            self.pip.hover = None;
        }
        if step_in && self.cfg().canvas {
            // Already in full view where the camera rests: no flight needed.
            let seen = !self.shown && self.within_a_display((x - self.cam_x, y - self.cam_y, vw, vh));
            if !seen {
                let (tx, ty) = self.centre_on(spot);
                if !self.shown {
                    self.begin();
                }
                self.search = None;
                self.minimized.clear();
                self.animate_to(tx, ty, 1.0, true, None);
            }
        }
        self.relayout_pips();
        self.dirty = true;
    }

    /// Where a tile going back heads: its window's frame on screen where the
    /// camera is (or is going), and whether it fades away instead (put back
    /// somewhere out of sight).
    fn leave_rect(&self, p: &Pip, step_in: bool) -> (Rect, bool) {
        let (vx, vy, vw, vh) = p.win.vis();
        let (cx, cy, z) = match (self.shown, self.anim.as_ref()) {
            (true, Some(a)) => a.to,
            (true, None) => (self.cam_x, self.cam_y, self.zoom),
            (false, _) => (self.cam_x, self.cam_y, 1.0),
        };
        let r = ((vx - cx) * z, (vy - cy) * z, vw * z, vh * z);
        let seen = self.touches_a_display(r);
        (r, !seen && !step_in)
    }

    /// Sets where every resting tile goes: stacked in its corner or tucked.
    pub(super) fn relayout_pips(&mut self) {
        if self.pip.tiles.is_empty() {
            return;
        }
        // A display's work area may have changed or gone: each tile rests
        // on the one nearest where it was.
        for p in &mut self.pip.tiles {
            p.area = area_at(centre(p.area));
        }
        let scales: Vec<f64> = self.pip.tiles.iter().map(|p| self.scale_at(centre(p.area))).collect();
        for (p, &s) in self.pip.tiles.iter_mut().zip(&scales) {
            let max_w = (MAX_W * s).min((p.area.2 - p.area.0) * MAX_W_SHARE);
            let max_h = (p.area.3 - p.area.1) * MAX_H_SHARE;
            p.width = pip_math::fit_width(p.width, p.aspect, MIN_W * s, max_w, max_h);
        }
        let targets: Vec<Option<(Rect, bool)>> =
            self.pip.tiles.iter().map(|p| p.leaving.map(|step_in| self.leave_rect(p, step_in))).collect();
        // Each display's corners stack on their own.
        let mut areas: Vec<(Area, f64)> = Vec::new();
        for (p, &s) in self.pip.tiles.iter().zip(&scales) {
            if !areas.iter().any(|&(a, _)| a == p.area) {
                areas.push((p.area, s));
            }
        }
        for (area, s) in areas {
            let (margin, gap) = (MARGIN * s, GAP * s);
            for corner in [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight] {
                let mut here: Vec<usize> = (0..self.pip.tiles.len())
                    .filter(|&k| {
                        let p = &self.pip.tiles[k];
                        p.area == area
                            && p.rest == Rest::Corner(corner)
                            && p.leaving.is_none()
                            && p.drag.as_ref().is_none_or(|d| !d.moved)
                    })
                    .collect();
                here.sort_by_key(|&k| self.pip.tiles[k].order);
                let sizes: Vec<(f64, f64)> =
                    here.iter().map(|&k| (self.pip.tiles[k].width, self.pip.tiles[k].width / self.pip.tiles[k].aspect)).collect();
                for (&k, (x, y)) in here.iter().zip(pip_math::stack(area, margin, gap, corner, &sizes)) {
                    let p = &mut self.pip.tiles[k];
                    (p.x.target, p.y.target, p.w.target, p.alpha.target) = (x, y, p.width, 255.0);
                }
            }
        }
        for ((p, target), s) in self.pip.tiles.iter_mut().zip(targets).zip(scales) {
            let (margin, sliver) = (MARGIN * s, SLIVER * s);
            match (target, p.rest) {
                // Shrinks a little about its middle as it fades out.
                (Some((_, true)), _) if p.alpha.target != 0.0 => {
                    let (x, y, w, h) = p.rect();
                    let k = 0.85;
                    (p.x.target, p.y.target) = (x + w * (1.0 - k) / 2.0, y + h * (1.0 - k) / 2.0);
                    (p.w.target, p.alpha.target) = (w * k, 0.0);
                }
                (Some((_, true)), _) => {}
                (Some((r, _)), _) => {
                    (p.x.target, p.y.target, p.w.target, p.alpha.target) = (r.0, r.1, r.2.max(1.0), 255.0);
                }
                (None, Rest::Tucked(side, y)) => {
                    let h = p.width / p.aspect;
                    let y = pip_math::tucked_y(p.area, margin, y, h);
                    p.rest = Rest::Tucked(side, y);
                    p.x.target = pip_math::tucked_x(p.area, side, p.width, sliver);
                    (p.y.target, p.w.target, p.alpha.target) = (y, p.width, TUCKED_ALPHA);
                }
                (None, Rest::Corner(_)) => {}
            }
        }
        self.ticker.start();
    }

    /// Once per frame: moves the tiles along their springs and lands the
    /// ones that have arrived back. Whether any still need frames.
    pub(super) fn step_pips(&mut self) -> bool {
        if self.pip.tiles.is_empty() {
            self.pip.last_step = None;
            return false;
        }
        let now = Instant::now();
        let dt = self.pip.last_step.map_or(1.0 / 144.0, |t| now.saturating_duration_since(t).as_secs_f64()).min(0.05);
        self.pip.last_step = Some(now);
        // A tile going back follows the camera to its window's spot.
        if self.pip.tiles.iter().any(|p| p.leaving.is_some()) {
            self.relayout_pips();
        }
        let mut busy = false;
        let mut land = Vec::new();
        let ready_to_step_in = !self.shown;
        for p in &mut self.pip.tiles {
            p.step(dt);
            p.apply();
            let moving = !p.settled() || p.drag.is_some();
            if p.moving && !moving {
                // At rest: its title and buttons can show.
                self.dirty = true;
            }
            p.moving = moving;
            busy |= moving;
            let faded = p.alpha.pos < 3.0 && p.alpha.target == 0.0;
            match p.leaving {
                Some(true) if !moving && ready_to_step_in => land.push(p.id()),
                Some(false) if !moving || faded => land.push(p.id()),
                Some(_) => busy = true,
                None => {}
            }
        }
        for id in &land {
            self.land_pip(*id);
        }
        busy || !land.is_empty()
    }

    /// The tile has arrived back: its window takes its place again.
    pub(super) fn land_pip(&mut self, id: isize) {
        let Some(k) = self.pip_at(id) else { return };
        let p = self.pip.tiles.remove(k);
        let step_in = p.leaving == Some(true);
        let h = p.win.hwnd;
        unsafe {
            if p.thumb != 0 {
                let _ = DwmUnregisterThumbnail(p.thumb);
            }
        }
        restore_topmost(h, p.was_topmost);
        self.pip.raised.remove(&id);
        wins::save_raised(&self.pip.raised);
        let mut w = p.win;
        w.placed = None;
        w.thumbs.clear();
        self.wins.insert(0, w);
        if self.shown {
            // On the overlay it's a thumbnail again; the next commit
            // places it.
            self.register(0);
        } else {
            let w = &mut self.wins[0];
            let x = (w.x - self.cam_x).round().clamp(-30000.0, 30000.0) as i32;
            let y = (w.y - self.cam_y).round().clamp(-30000.0, 30000.0) as i32;
            let mut flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            if wins::is_hung(h) {
                flags |= SWP_ASYNCWINDOWPOS;
            }
            unsafe {
                let _ = SetWindowPos(h, None, x, y, 0, 0, flags);
            }
            let r = windows::Win32::Foundation::RECT { left: x, top: y, right: x + w.w as i32, bottom: y + w.h as i32 };
            w.placed = Some(r);
            if wins::reachable(h, &r) {
                self.parked.remove(&id);
            } else {
                self.parked.insert(id);
            }
            if step_in {
                self.focused = Some(id);
                wins::activate(h);
            }
        }
        // Gone once the real window is where it was drawn.
        unsafe {
            let _ = DestroyWindow(p.tile);
        }
        if self.pip.tiles.is_empty() {
            self.hide_cap();
        }
        wins::save_parked(&self.parked);
        self.relayout_pips();
        self.update_view();
    }

    /// Every tile goes, its window back at its spot at once (quitting, or
    /// the canvas turned off).
    pub(super) fn release_pips(&mut self) {
        let ids: Vec<isize> = self.pip.tiles.iter().map(Pip::id).collect();
        for id in ids {
            if let Some(k) = self.pip_at(id) {
                self.pip.tiles[k].leaving = Some(false);
            }
            self.land_pip(id);
        }
        self.pip.hover = None;
    }

    /// Windows that closed or were minimized or hidden by their app while
    /// in a tile: the tile goes (a minimized one keeps its canvas spot).
    pub(super) fn prune_pips(&mut self) {
        let gone: Vec<usize> = (0..self.pip.tiles.len())
            .rev()
            .filter(|&k| {
                let h = self.pip.tiles[k].win.hwnd;
                unsafe { !IsWindow(Some(h)).as_bool() || IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() }
            })
            .collect();
        if gone.is_empty() {
            return;
        }
        for k in gone {
            let p = self.pip.tiles.remove(k);
            let h = p.win.hwnd;
            let id = p.id();
            unsafe {
                if p.thumb != 0 {
                    let _ = DwmUnregisterThumbnail(p.thumb);
                }
                let _ = DestroyWindow(p.tile);
            }
            self.pip.raised.remove(&id);
            if unsafe { IsWindow(Some(h)) }.as_bool() {
                restore_topmost(h, p.was_topmost);
                let mut w = p.win;
                w.placed = None;
                w.thumbs.clear();
                self.away.retain(|o| o.hwnd != h);
                self.away.insert(0, w);
            } else {
                self.parked.remove(&id);
            }
            if self.pip.hover.is_some_and(|(o, _)| o == id) {
                self.pip.hover = None;
            }
        }
        if self.pip.tiles.is_empty() {
            self.hide_cap();
        }
        wins::save_raised(&self.pip.raised);
        wins::save_parked(&self.parked);
        self.relayout_pips();
        self.dirty = true;
    }

    /// Window `h` came to the front: if it's in a tile (or a dialog of
    /// one), brought there some other way than the tile (Windows' Alt+Tab,
    /// the taskbar, the app itself), it comes back and is stepped into
    /// rather than left active off screen. False if it's no tile's.
    pub(super) fn pip_activated(&mut self, h: HWND) -> bool {
        let ids = [h.0 as isize, wins::root_owner(h).0 as isize];
        let Some(id) = ids.into_iter().find(|&id| self.is_pipped(id)) else { return false };
        if unsafe { GetForegroundWindow() } == h {
            log!("a window in picture in picture came to the front; bringing it back");
            self.unpip(id, true);
        }
        true
    }

    /// Keeps the tiles above everything else that's topmost (the overlay
    /// above all): the cover pixel first, then the tiles.
    pub(super) fn raise_pips(&self) {
        if self.pip.tiles.is_empty() {
            return;
        }
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let cap = HWND(self.pip.cap as *mut _);
        unsafe {
            if !cap.0.is_null() {
                let _ = SetWindowPos(cap, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            }
            for p in &self.pip.tiles {
                let _ = SetWindowPos(p.tile, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            }
        }
    }

    /// The displays changed: parked windows keep their pixel on one, or
    /// they'd stop painting (or show, where Windows moved them).
    pub(super) fn repark_pips(&mut self) {
        if self.pip.tiles.is_empty() {
            return;
        }
        for p in &mut self.pip.tiles {
            // Another scale may have resized it.
            if let Some(r) = wins::window_rect(p.win.hwnd) {
                (p.win.w, p.win.h) = ((r.right - r.left) as f64, (r.bottom - r.top) as f64);
            }
            park(p.win.hwnd, p.win.w, p.win.h);
        }
        self.show_cap();
    }

    fn show_cap(&mut self) {
        let (vx, vy) = park_corner(&wins::monitor_infos());
        if self.pip.cap == 0 {
            self.pip.cap = create_tile((vx, vy, 1, 1), true).map_or(0, |h| h.0 as isize);
        }
        let cap = HWND(self.pip.cap as *mut _);
        if !cap.0.is_null() {
            unsafe {
                let _ = SetWindowPos(cap, Some(HWND_TOPMOST), vx, vy, 1, 1, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
    }

    fn hide_cap(&self) {
        if self.pip.cap != 0 {
            unsafe {
                let _ = ShowWindow(HWND(self.pip.cap as *mut _), SW_HIDE);
            }
        }
    }

    /// Windows in tiles as the search and Alt+Tab list them.
    pub(super) fn pip_infos(&self) -> Vec<WinInfo> {
        self.pip.tiles.iter().filter(|p| p.leaving.is_none()).map(|p| info(&p.win)).collect()
    }

    pub(super) fn pip_snaps(&self) -> Vec<PipSnap> {
        self.pip
            .tiles
            .iter()
            .map(|p| PipSnap {
                info: info(&p.win),
                tile: p.rect(),
                resting: !p.moving && p.drag.is_none() && p.leaving.is_none() && !p.tucked(),
                tucked: p.tucked(),
            })
            .collect()
    }

    pub(super) fn pip_hover(&self) -> Option<(isize, u8)> {
        self.pip.hover
    }

    // ---- the mouse on a tile ---------------------------------------------------

    /// Which part of tile `k` screen point `c` is on: a button in its top
    /// bar, or the rest of it.
    fn tile_part(&self, k: usize, c: (f64, f64)) -> u8 {
        let p = &self.pip.tiles[k];
        let (x, y, w, h) = p.rect();
        let s = self.scale_at((x + w / 2.0, y + h / 2.0));
        let (lx, ly) = (c.0 - x, c.1 - y);
        let (inset, size) = (chrome::BUTTON_INSET as f64 * s, chrome::BUTTON as f64 * s);
        let top = (chrome::BAR_H as f64 * s - size) / 2.0;
        if ly < top || ly >= top + size {
            return PIP_BODY;
        }
        if lx >= inset && lx < inset + size {
            PIP_BACK
        } else if lx >= w - inset - size && lx < w - inset {
            PIP_CLOSE
        } else {
            PIP_BODY
        }
    }

    /// Left button down on a tile; true to take the mouse until it's up.
    fn tile_down(&mut self, tile: HWND) -> bool {
        let Some(k) = self.pip_of_tile(tile) else { return false };
        if self.pip.tiles[k].leaving.is_some() {
            return false;
        }
        let c = cursor();
        let part = self.tile_part(k, c);
        let p = &mut self.pip.tiles[k];
        let grab = (c.0 - p.x.pos, c.1 - p.y.pos);
        p.drag = Some(TileDrag { press: c, grab, part, moved: false, vel: (0.0, 0.0), last: (c, Instant::now()) });
        true
    }

    /// The mouse moved over (or, holding the button, anywhere after) a
    /// tile. True if the tile should be told when the mouse leaves it.
    fn tile_move(&mut self, tile: HWND) -> bool {
        let Some(k) = self.pip_of_tile(tile) else { return false };
        let c = cursor();
        let slop = DRAG_SLOP * self.scale_at(c);
        let part = self.tile_part(k, c);
        let p = &mut self.pip.tiles[k];
        let id = p.id();
        let track = !std::mem::replace(&mut p.tracking, true);
        let Some(d) = p.drag.as_mut() else {
            let hover = (!p.moving && p.leaving.is_none() && !p.tucked()).then_some((id, part));
            if self.pip.hover != hover {
                self.pip.hover = hover;
                self.dirty = true;
            }
            return track;
        };
        let started = !d.moved && (c.0 - d.press.0).hypot(c.1 - d.press.1) > slop;
        if started {
            d.moved = true;
        }
        if !d.moved {
            return track;
        }
        let now = Instant::now();
        let dt = now.saturating_duration_since(d.last.1).as_secs_f64();
        if dt > 0.0005 {
            let v = ((c.0 - d.last.0 .0) / dt, (c.1 - d.last.0 .1) / dt);
            d.vel = (d.vel.0 * 0.35 + v.0 * 0.65, d.vel.1 * 0.35 + v.1 * 0.65);
            d.last = (c, now);
        }
        let (gx, gy) = d.grab;
        p.x.set(c.0 - gx);
        p.y.set(c.1 - gy);
        p.moving = true;
        p.apply();
        if started {
            // Out of its stack: the tiles left close the gap.
            self.pip.hover = None;
            self.dirty = true;
            self.relayout_pips();
        }
        track
    }

    /// The button came up: a click, or the end of a drag.
    fn tile_up(&mut self, tile: HWND) {
        let Some(k) = self.pip_of_tile(tile) else { return };
        let Some(d) = self.pip.tiles[k].drag.take() else { return };
        let id = self.pip.tiles[k].id();
        if !d.moved {
            match (self.pip.tiles[k].rest, d.part) {
                // A tucked tile clicked comes back out.
                (Rest::Tucked(side, _), _) => {
                    let corner = pip_math::untuck(self.pip.tiles[k].area, side, self.pip.tiles[k].rect());
                    self.pip.seq += 1;
                    let p = &mut self.pip.tiles[k];
                    (p.rest, p.order) = (Rest::Corner(corner), self.pip.seq);
                    self.relayout_pips();
                }
                (_, PIP_CLOSE) => self.unpip(id, false),
                _ => self.unpip(id, true),
            }
            return;
        }
        self.let_tile_go(k, d);
    }

    /// The mouse was taken away mid-drag: the tile settles where it's heading.
    fn tile_cancel(&mut self, tile: HWND) {
        let Some(k) = self.pip_of_tile(tile) else { return };
        let Some(d) = self.pip.tiles[k].drag.take() else { return };
        if d.moved {
            self.let_tile_go(k, d);
        }
    }

    fn let_tile_go(&mut self, k: usize, d: TileDrag) {
        let still = d.last.1.elapsed() > THROW_STALE;
        let cap = |v: f64| v.clamp(-MAX_THROW, MAX_THROW);
        let vel = if still { (0.0, 0.0) } else { (cap(d.vel.0), cap(d.vel.1)) };
        // It rests on the display it was let go over.
        let c = cursor();
        let area = area_at(c);
        let margin = MARGIN * self.scale_at(c);
        self.pip.seq += 1;
        let seq = self.pip.seq;
        let p = &mut self.pip.tiles[k];
        p.area = area;
        p.rest = pip_math::release(area, margin, p.rect(), vel);
        p.order = seq;
        (p.x.vel, p.y.vel) = vel;
        self.relayout_pips();
        self.dirty = true;
    }

    fn tile_leave(&mut self, tile: HWND) {
        let Some(k) = self.pip_of_tile(tile) else { return };
        self.pip.tiles[k].tracking = false;
        let id = self.pip.tiles[k].id();
        if self.pip.hover.is_some_and(|(h, _)| h == id) {
            self.pip.hover = None;
            self.dirty = true;
        }
    }

    /// The wheel over a tile resizes it, within limits.
    fn tile_wheel(&mut self, tile: HWND, delta: f64) {
        let Some(k) = self.pip_of_tile(tile) else { return };
        let p = &mut self.pip.tiles[k];
        if p.tucked() || p.leaving.is_some() || p.drag.is_some() {
            return;
        }
        p.width *= (delta / 120.0 * WHEEL_STEP).exp();
        self.pip.hover = None;
        self.relayout_pips();
        self.dirty = true;
    }
}

fn info(w: &Win) -> WinInfo {
    let (x, y, vw, vh) = w.vis();
    WinInfo { id: w.id(), title: w.title.clone(), exe: w.exe.clone(), x, y, w: vw, h: vh, focused: false }
}

/// The work area of the display at screen point `p` (or the nearest one),
/// as `(left, top, right, bottom)`.
fn area_at(p: (f64, f64)) -> Area {
    let r = wins::monitor_work_at(p);
    (r.left as f64, r.top as f64, r.right as f64, r.bottom as f64)
}

fn centre((l, t, r, b): Area) -> (f64, f64) {
    ((l + r) / 2.0, (t + b) / 2.0)
}

/// Where parked windows keep their one pixel: the top-left corner of the
/// display nearest the virtual screen's top-left. That corner is always on
/// a display, which the virtual screen's own corner isn't when displays are
/// staggered (and a window with no pixel on a display stops painting).
fn park_corner(mons: &[Monitor]) -> (i32, i32) {
    mons.iter().map(|m| (m.x, m.y)).min_by_key(|&(x, y)| (i64::from(x) + i64::from(y), y)).unwrap_or((0, 0))
}

/// Puts `h` above other windows with only its bottom-right pixel on screen
/// (a display's top-left corner, see `park_corner`), so it keeps painting.
fn park(h: HWND, w: f64, hgt: f64) {
    let (vx, vy) = park_corner(&wins::monitor_infos());
    let (x, y) = (vx + 1 - w.round() as i32, vy + 1 - hgt.round() as i32);
    // Waits (unless hung), so the cover pixel raised next lands above it.
    let mut flags = SWP_NOSIZE | SWP_NOACTIVATE;
    if wins::is_hung(h) {
        flags |= SWP_ASYNCWINDOWPOS;
    }
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, 0, 0, flags);
    }
}

fn restore_topmost(h: HWND, was: bool) {
    if was {
        return;
    }
    let mut flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    if wins::is_hung(h) {
        flags |= SWP_ASYNCWINDOWPOS;
    }
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
    }
}

/// A tile window at `(x, y, w, h)`: borderless, topmost, never activating,
/// black under its thumbnail, rounded. `cap`: the invisible cover pixel
/// instead.
fn create_tile((x, y, w, h): (i32, i32, i32, i32), cap: bool) -> Option<HWND> {
    static CLASS: Once = Once::new();
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        CLASS.call_once(|| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(tile_proc),
                hInstance: instance.into(),
                lpszClassName: w!("ApeironPip"),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                ..Default::default()
            };
            RegisterClassW(&class);
        });
        let mut ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if cap {
            ex |= WS_EX_LAYERED;
        }
        let hwnd = CreateWindowExW(ex, w!("ApeironPip"), w!("Picture in picture"), WS_POPUP, x, y, w, h, None, None, Some(instance.into()), None)
            .map_err(|e| log!("couldn't create a tile window: {e}"))
            .ok()?;
        if cap {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
        } else {
            let round = DWMWCP_ROUND;
            let none = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const _ as *const _, 4);
        }
        Some(hwnd)
    }
}

/// Not in the `windows` features this crate uses.
const WM_MOUSELEAVE: u32 = 0x02A3;

/// Tiles (and the cover pixel) live on the engine thread; their mouse goes
/// straight to the canvas.
unsafe extern "system" fn tile_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use crate::engine::with_canvas;
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            if with_canvas(|c| c.tile_down(hwnd)) == Some(true) {
                let _ = SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if with_canvas(|c| c.tile_move(hwnd)) == Some(true) {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_canvas(|c| c.tile_leave(hwnd));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            // Before the capture goes, so losing it isn't taken for a cancel.
            with_canvas(|c| c.tile_up(hwnd));
            let _ = ReleaseCapture();
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            with_canvas(|c| c.tile_cancel(hwnd));
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16;
            with_canvas(|c| c.tile_wheel(hwnd, delta as f64));
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::park_corner;
    use crate::shared::Monitor;

    fn mon(x: i32, y: i32, w: i32, h: i32) -> Monitor {
        Monitor { x, y, w, h, work_x: x, work_y: y, work_w: w, work_h: h, scale: 1.0, primary: x == 0 && y == 0 }
    }

    #[test]
    fn parked_pixel_is_always_on_a_display() {
        assert_eq!(park_corner(&[mon(0, 0, 1920, 1080)]), (0, 0));
        // Side by side, the left one further left: its corner.
        assert_eq!(park_corner(&[mon(0, 0, 1920, 1080), mon(-2560, -180, 2560, 1440)]), (-2560, -180));
        // Staggered: the virtual screen's corner (0, -1080) is on neither.
        let corner = park_corner(&[mon(0, 0, 1920, 1080), mon(1920, -1080, 1920, 1080)]);
        assert!(corner == (0, 0) || corner == (1920, -1080));
        assert_eq!(park_corner(&[]), (0, 0));
    }
}
