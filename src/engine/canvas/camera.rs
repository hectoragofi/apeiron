//! The camera: where it rests after a gesture, flying it to a window or to
//! fit them all, and the animation that gets it there.

use std::time::Instant;

use windows::Win32::Foundation::{HWND, RECT};

use crate::engine::{snap, wins};
use crate::settings::Settings;

use super::{cursor, Canvas, Win, ANIM_SECS, FIT_MARGIN, FLICK_MIN, MAX_ZOOM, MIN_ZOOM, SNAP, SNAP_REACH, WARMUP_FRAMES};

/// A window gliding between canvas positions: (id, from, to).
pub(super) type WinMove = (isize, (f64, f64), (f64, f64));

pub(super) struct Anim {
    from: (f64, f64, f64),
    pub(super) to: (f64, f64, f64),
    start: Instant,
    /// Hand control back to real windows when done.
    pub(super) commit: bool,
    focus: Option<HWND>,
    /// Windows that move on the canvas during the animation (tidy).
    pub(super) moves: Vec<WinMove>,
    /// Where to glide next once this one is done: `(x, y, zoom, commit,
    /// focus)`.
    pub(super) then: Option<(f64, f64, f64, bool, Option<HWND>)>,
    /// Finished, but the commit waits for resting fingers to lift.
    held: bool,
    /// Frames to wait before the clock starts: the overlay has only just
    /// been shown and its first frame isn't on screen yet.
    warmup: u8,
    /// The commit waits until then (a step-in click: a second click on the
    /// way in is a double-click, never the app's).
    pub(super) not_before: Option<Instant>,
}

impl Canvas {
    /// Motion has stopped: glide out the flick, then hand back to real
    /// windows if we're near 1:1, otherwise stay zoomed out. The smart
    /// camera (each part a setting) bends where it comes to rest.
    pub(super) fn settle(&mut self, vx: f64, vy: f64) {
        let cfg = self.cfg();
        let tx = self.cam_x - vx * cfg.flick / self.zoom;
        let ty = self.cam_y - vy * cfg.flick / self.zoom;
        // Near 1:1 always means "back to the windows", from the overview too;
        // a search stays up until it's answered or closed.
        let near_one = (self.zoom - 1.0).abs() < SNAP;
        let smart = self.search.is_none();
        if smart && cfg.magnetic_flick && vx.hypot(vy) * cfg.flick > FLICK_MIN {
            if let Some(i) = self.flick_target(tx, ty) {
                let z = if near_one { 1.0 } else { self.zoom };
                let (mx, my, mw, mh) = self.active_monitor().1.rect();
                let (cx, cy) = snap::centred(self.wins[i].vis(), (mw / z, mh / z));
                let (x, y) = (cx - mx / z, cy - my / z);
                if near_one {
                    let h = self.wins[i].hwnd;
                    self.animate_to(x, y, 1.0, true, Some(h));
                } else {
                    self.animate_to(x, y, z, false, None);
                    if !self.overview {
                        self.enter_overview();
                    }
                }
                return;
            }
        }
        if near_one && smart {
            self.land(tx, ty, None);
            return;
        }
        let (x, y, z) = match smart.then(|| self.rest_zoomed_out(tx, ty, &cfg)).flatten() {
            Some(rest) => rest,
            None => (tx, ty, self.zoom),
        };
        self.animate_to(x, y, z, false, None);
        if !self.overview {
            self.enter_overview();
        }
    }

    /// Glide to zoom 1 from camera `(tx, ty)` at the current zoom, keeping
    /// the point under the cursor fixed, then hand back to real windows.
    /// With no window to focus given, it frames (and focuses) the one it
    /// lands on, if that's on.
    pub(super) fn land(&mut self, tx: f64, ty: f64, focus: Option<HWND>) {
        let p = cursor();
        let (mx, my, mw, mh) = self.monitor_at(p).1.rect();
        let (wx, wy) = (tx + p.0 / self.zoom, ty + p.1 / self.zoom);
        let (mut x, mut y, mut focus) = (wx - p.0, wy - p.1, focus);
        if focus.is_none() && self.search.is_none() && self.cfg().land_framed {
            // The desktop's box frames like a window (with nothing to focus).
            let mut rects = self.vis_rects();
            rects.extend(self.desk_rect());
            if let Some(((fx, fy), i)) = snap::framing(&rects, (x + mx, y + my, mw, mh)) {
                (x, y, focus) = (fx - mx, fy - my, self.wins.get(i).map(|w| w.hwnd));
            }
        }
        self.animate_to(x, y, 1.0, true, focus);
    }

    /// The window a flick toward camera `(tx, ty)` should stop on.
    fn flick_target(&self, tx: f64, ty: f64) -> Option<usize> {
        let (mx, my, mw, mh) = self.active_monitor().1.rect();
        let (vw, vh) = (mw / self.zoom, mh / self.zoom);
        let from = (self.cam_x + (mx + mw / 2.0) / self.zoom, self.cam_y + (my + mh / 2.0) / self.zoom);
        let travel = (tx - self.cam_x, ty - self.cam_y);
        let reach = (travel.0.hypot(travel.1) * 3.0).max(vw.max(vh) * 1.5);
        snap::flick_target(&self.vis_rects(), from, travel, reach)
    }

    /// Where a zoomed-out camera headed for `(tx, ty)` rests instead: fitting
    /// the window or group a pinch nearly fits, or centred on the groups
    /// mostly in view. As `(x, y, zoom)`.
    fn rest_zoomed_out(&self, tx: f64, ty: f64, cfg: &Settings) -> Option<(f64, f64, f64)> {
        let rects = self.vis_rects();
        let all = snap::hull(&rects)?;
        let groups: Vec<snap::Rect> =
            snap::clusters(&rects, snap::CLUSTER_GAP).iter().map(|g| snap::bbox(&rects, g)).collect();
        let (mx, my, mw, mh) = self.active_monitor().1.rect();
        let ov = if self.wins.len() <= 1 { (mx, my, mw, mh) } else { wins::overview_rect(&self.monitors_vec()) };
        if cfg.zoom_fit {
            // A pinch zooms about the cursor, so that's what it's after.
            let p = cursor();
            let at = (tx + p.0 / self.zoom, ty + p.1 / self.zoom);
            let desk: Vec<snap::Rect> = self.desk_rect().into_iter().collect();
            let local: Vec<snap::Rect> =
                rects.iter().chain(&groups).chain(&desk).copied().filter(|&r| snap::contains(r, at)).collect();
            if let Some((r, z)) = snap::zoom_fit(&local, self.zoom, (mw, mh), FIT_MARGIN, MIN_ZOOM, 1.0 - SNAP) {
                let (x, y) = snap::centred(r, (mw / z, mh / z));
                return Some((x - mx / z, y - my / z, z));
            }
            if let Some((r, z)) = snap::zoom_fit(&[all], self.zoom, (ov.2, ov.3), FIT_MARGIN, MIN_ZOOM, 1.0 - SNAP) {
                let (x, y) = snap::centred(r, (ov.2 / z, ov.3 / z));
                return Some((x - ov.0 / z, y - ov.1 / z, z));
            }
        }
        if cfg.overview_snap {
            let (rx, ry, rw, rh) = ov;
            let view = (tx + rx / self.zoom, ty + ry / self.zoom, rw / self.zoom, rh / self.zoom);
            if let Some(((x, y), _)) = snap::framing(&groups, view) {
                return Some((x - rx / self.zoom, y - ry / self.zoom, self.zoom));
            }
        }
        None
    }

    fn vis_rects(&self) -> Vec<snap::Rect> {
        self.wins.iter().map(Win::vis).collect()
    }

    /// Where snapping pulls the windows in `group`: their bounds lined up
    /// with the other windows around them.
    pub(super) fn snap_group(&self, group: &[isize]) -> ((f64, f64), Vec<snap::Guide>) {
        let (mine, others): (Vec<&Win>, Vec<&Win>) = self.wins.iter().partition(|w| group.contains(&w.id()));
        let mine: Vec<snap::Rect> = mine.into_iter().map(Win::vis).collect();
        let others: Vec<snap::Rect> = others.into_iter().map(Win::vis).collect();
        match snap::hull(&mine) {
            Some(r) => snap::align(r, &others, self.cfg().gap, SNAP_REACH / self.zoom),
            None => ((0.0, 0.0), Vec::new()),
        }
    }

    /// Zoom out to fit every window, or back in if already zoomed out.
    pub(super) fn toggle_overview(&mut self) {
        if !self.cfg().canvas {
            return;
        }
        if self.overview {
            self.leave_overview();
            return;
        }
        // Everything is minimized: bring it back first. The windows show up
        // at 1:1 and the next press opens the overview with them in it.
        if !self.shown && self.wins.is_empty() && !wins::minimized_windows().is_empty() {
            self.revive_minimized();
            return;
        }
        if !self.shown && self.nothing_to_show() {
            return;
        }
        // Mid-gesture or settling counts as "not in the overview": zoom out
        // from wherever the camera is.
        self.begin();
        let moves = self.spread_overlaps();
        let Some(b) = self.bounds().map(|b| self.with_desk(b)) else { return };
        let (cx, cy, z) = self.frame(b);
        self.animate_to(cx, cy, z, false, None);
        if let Some(a) = self.anim.as_mut() {
            // The glides start from where the windows were.
            for &(id, from, _) in &moves {
                if let Some(w) = self.wins.iter_mut().find(|w| w.id() == id) {
                    (w.x, w.y) = from;
                }
            }
            a.moves = moves;
        }
        // Minimized windows have no live thumbnail: bring them back so the
        // overview shows every window.
        self.revive_minimized();
        self.enter_overview();
    }

    /// With no app windows an overview would be an empty screen-sized grid
    /// with nothing to click; don't bring the overlay up for it.
    pub(super) fn nothing_to_show(&self) -> bool {
        // While idle, `sync` keeps `wins` mirroring the screen.
        let empty = self.wins.is_empty();
        if empty {
            log!("no windows to show");
        }
        empty
    }

    /// Camera and zoom that show the canvas rect `b` with a margin.
    pub(super) fn fit(&self, b: (f64, f64, f64, f64)) -> (f64, f64, f64) {
        let (rx, ry, rw, rh) = if self.wins.len() <= 1 {
            self.active_monitor().1.rect()
        } else {
            wins::overview_rect(&self.monitors_vec())
        };
        fit_into(b, (rx + FIT_MARGIN, ry + FIT_MARGIN, rx + rw - FIT_MARGIN, ry + rh - FIT_MARGIN))
    }

    /// Like `fit`, but below the search panel while searching.
    pub(super) fn frame(&self, b: (f64, f64, f64, f64)) -> (f64, f64, f64) {
        match self.search {
            Some(_) => fit_into(b, self.search_area()),
            None => self.fit(b),
        }
    }

    /// Zoom back to 1:1 where the overlay first came up, into the window
    /// it came up over.
    pub(super) fn leave_overview(&mut self) {
        if !self.shown {
            return;
        }
        let (x, y) = self.origin;
        let back = self.entered.filter(|h| self.index(h.0 as isize).is_some());
        self.animate_to(x, y, 1.0, true, back);
    }

    /// A click on window `i` in the overview, at `p`: step into it where it
    /// is. Clicked again on its way in (a double-click), it's brought to
    /// the middle instead.
    pub(super) fn click_window(&mut self, i: usize, p: (f64, f64)) {
        let (id, now) = (self.wins[i].id(), Instant::now());
        let (time, reach) = double_click();
        let double = self.last_click.is_some_and(|(w, t, q)| {
            w == id && now - t <= time && (p.0 - q.0).abs() <= reach.0 && (p.1 - q.1).abs() <= reach.1
        });
        if double {
            self.last_click = None;
            self.focus(i);
            return;
        }
        self.last_click = Some((id, now, p));
        self.step_in(i, p);
        if let Some(a) = self.anim.as_mut().filter(|a| a.commit) {
            a.not_before = Some(now + time);
        }
    }

    /// Enter in the overview: step into the window under the pointer.
    pub fn enter_key(&mut self) {
        let Some(i) = self.hovered.and_then(|id| self.index(id)) else { return };
        if self.overview && self.shown && self.search.is_none() {
            self.step_in(i, cursor());
        }
    }

    /// Glide to 1:1 into window `i` where it is: the spot under `p` stays
    /// put, as far as the whole window still fits on the display under `p`,
    /// and the window gets the keyboard. Nothing is recentred.
    pub(super) fn step_in(&mut self, i: usize, p: (f64, f64)) {
        let w = &self.wins[i];
        if w.maximized {
            // A maximized window lands where maximized belongs.
            return self.focus(i);
        }
        let (vx, vy, vw, vh) = w.vis();
        let (x, y) = (self.cam_x + p.0 / self.zoom - p.0, self.cam_y + p.1 / self.zoom - p.1);
        // Kept on the display under the pointer: its left edge is at
        // screen `mx`, so the camera is `mx` short of where that edge shows.
        let (mx, my, mw, mh) = self.monitor_at(p).1.rect();
        let (x, y) = (keep_in(x + mx, vx, vw, mw) - mx, keep_in(y + my, vy, vh, mh) - my);
        let h = w.hwnd;
        self.animate_to(x, y, 1.0, true, Some(h));
    }

    /// Windows gliding to new canvas spots (`(id, from, to)`) alongside the
    /// camera's current motion, or on their own if it's still.
    pub(super) fn glide_windows(&mut self, moves: Vec<WinMove>) {
        if moves.is_empty() {
            return;
        }
        if self.anim.is_none() {
            self.animate_to(self.cam_x, self.cam_y, self.zoom, false, None);
        }
        match self.anim.as_mut() {
            Some(a) => a.moves.extend(moves),
            None => {
                for (id, _, to) in moves {
                    if let Some(w) = self.wins.iter_mut().find(|w| w.id() == id) {
                        (w.x, w.y) = to;
                    }
                }
            }
        }
    }

    /// One frame of the windows a drag pushed aside easing after it.
    /// Returns whether any moved.
    pub(super) fn ease_pushes(&mut self) -> bool {
        if self.pushes.is_empty() {
            self.push_step = None;
            return false;
        }
        let now = Instant::now();
        let dt = self.push_step.map_or(1.0 / 120.0, |t| (now - t).as_secs_f64()).min(0.05);
        self.push_step = Some(now);
        let k = 1.0 - (-dt / PUSH_EASE).exp();
        let wins = &mut self.wins;
        self.pushes.retain(|&(id, (tx, ty))| {
            let Some(w) = wins.iter_mut().find(|w| w.id() == id) else { return false };
            (w.x, w.y) = (w.x + (tx - w.x) * k, w.y + (ty - w.y) * k);
            let done = (tx - w.x).abs() < 0.5 && (ty - w.y).abs() < 0.5;
            if done {
                (w.x, w.y) = (tx, ty);
            }
            !done
        });
        self.dirty = true;
        true
    }

    /// Pushed windows arrive at once (real windows are about to be placed).
    pub(super) fn finish_pushes(&mut self) {
        for (id, to) in std::mem::take(&mut self.pushes) {
            if let Some(w) = self.wins.iter_mut().find(|w| w.id() == id) {
                (w.x, w.y) = to;
            }
        }
        self.push_step = None;
    }

    /// Outside the overview (e.g. the background's minimap) this brings the
    /// overlay up and lands back on real windows at 1:1.
    pub(super) fn fly_to(&mut self, x: f64, y: f64) {
        if !self.shown {
            self.begin();
        }
        if !self.shown {
            return;
        }
        let commit = !self.overview;
        let z = if commit { 1.0 } else { self.zoom };
        let (vx, vy, vw, vh) = wins::virtual_bounds(&self.monitors_vec());
        self.animate_to(x - (vx + vw / 2.0) / z, y - (vy + vh / 2.0) / z, z, commit, None);
    }

    /// Fly to a window and focus it; a minimized one offered by the search
    /// is restored instead, and a hidden tab is shown in its group first.
    pub(super) fn focus_window(&mut self, id: isize) {
        if self.add_pick(id) {
            return;
        }
        if self.is_pipped(id) {
            self.unpip(id, true);
            return;
        }
        if !self.shown {
            self.begin();
        }
        if self.is_hidden_tab(id) {
            self.switch_tab(id);
        }
        if let Some(i) = self.index(id) {
            self.focus(i);
        } else if self.minimized.iter().any(|w| w.id == id) || self.away.iter().any(|w| w.id() == id) {
            self.search = None;
            self.minimized.clear();
            self.restore_minimized(HWND(id as *mut _));
        }
    }

    // ---- animation and hiding ---------------------------------------------------

    /// Once per composed frame while the ticker runs: steps the animation,
    /// follows a resize, applies input queued since the last frame, then
    /// stops the ticker once nothing needs frames.
    pub(super) fn tick(&mut self) {
        let started = self.trace.begin();
        let pushed = self.ease_pushes();
        self.step();
        if pushed || self.pacer.pending() {
            self.update_view();
        }
        let pips = self.step_pips();
        let busy = self.anim.is_some() || self.resizing.is_some() || pips || !self.pushes.is_empty();
        let holding = (self.gesture.engaged && self.fingers_down()) || self.drag.is_some();
        if !self.pacer.keep_going(busy, holding, Instant::now()) {
            self.ticker.stop();
            self.trace.stopped();
            return;
        }
        self.trace.end(started, &self.shared);
    }

    fn step(&mut self) {
        // Fingers on the pad own the camera; nothing may fight them.
        if self.gesture.engaged {
            self.cancel_anim();
            return;
        }
        let down = self.fingers_down();
        if self.resizing.is_some() {
            self.follow_resize();
        }
        let Some(a) = self.anim.as_ref() else { return };
        if a.held && down {
            return;
        }
        if a.warmup > 0 {
            if let Some(a) = self.anim.as_mut() {
                a.warmup -= 1;
                a.start = Instant::now();
            }
            return;
        }
        let t = (a.start.elapsed().as_secs_f64() / ANIM_SECS).min(1.0);
        let e = 1.0 - (1.0 - t).powi(3);
        let lerp = |a: f64, b: f64| a + (b - a) * e;
        self.cam_x = lerp(a.from.0, a.to.0);
        self.cam_y = lerp(a.from.1, a.to.1);
        // Interpolate zoom in log space so it feels even across scales.
        self.zoom = (a.from.2.ln() + (a.to.2.ln() - a.from.2.ln()) * e).exp();
        for &(id, from, to) in &a.moves {
            if let Some(w) = self.wins.iter_mut().find(|w| w.id() == id) {
                w.x = lerp(from.0, to.0);
                w.y = lerp(from.1, to.1);
            }
        }
        self.update_view();
        if t >= 1.0 {
            let early = self.anim.as_ref().is_some_and(|a| a.commit && a.not_before.is_some_and(|t| Instant::now() < t));
            if early {
                return;
            }
            if down && self.anim.as_ref().is_some_and(|a| a.commit) {
                // Resting fingers may still become a gesture: don't move the
                // real windows and drop the overlay from under them. Wait at
                // the end until they lift or take over.
                if let Some(a) = self.anim.as_mut() {
                    a.held = true;
                }
                return;
            }
            if let Some(a) = self.anim.take() {
                if a.commit {
                    self.commit(a.focus);
                } else if let Some((x, y, z, commit, focus)) = a.then {
                    self.animate_to(x, y, z, commit, focus);
                } else if std::mem::take(&mut self.launch_tidy) {
                    self.leave_overview();
                }
            }
        }
    }

    pub(super) fn focus(&mut self, i: usize) {
        let w = &self.wins[i];
        let (mut tx, mut ty) = self.centre_on((w.x, w.y, w.w, w.h));
        // A maximized window lands exactly where maximized belongs.
        if w.maximized {
            let (x, y) = ((w.x - tx).round() as i32, (w.y - ty).round() as i32);
            let r = RECT { left: x, top: y, right: x + w.w as i32, bottom: y + w.h as i32 };
            if let Some((x, y)) = wins::maximized_home(&r) {
                (tx, ty) = (w.x - x as f64, w.y - y as f64);
            }
        }
        let h = w.hwnd;
        self.animate_to(tx, ty, 1.0, true, Some(h));
    }

    /// A window just placed in its slot: glide out to show where it went
    /// in the layout (unless it's already in view), then land on it at 1:1
    /// and hand it the keyboard. `from` is where it opened, if it should be
    /// seen sliding from there into its slot on the way.
    pub(super) fn show_new(&mut self, i: usize, from: Option<(f64, f64)>) {
        let w = &self.wins[i];
        let (id, h, to, rect) = (w.id(), w.hwnd, (w.x, w.y), (w.x, w.y, w.w, w.h));
        let (tx, ty) = self.centre_on(rect);
        let seen = self.displays.iter().any(|d| {
            let (mx, my, mw, mh) = d.mon.rect();
            let (vx, vy) = (self.cam_x + mx / self.zoom, self.cam_y + my / self.zoom);
            let (vw, vh) = (mw / self.zoom, mh / self.zoom);
            rect.0 >= vx && rect.1 >= vy && rect.0 + rect.2 <= vx + vw && rect.1 + rect.3 <= vy + vh
        });
        let (mx, my, mw, mh) = self.active_monitor().1.rect();
        let view = (
            self.cam_x + mx / self.zoom,
            self.cam_y + my / self.zoom,
            self.cam_x + (mx + mw) / self.zoom,
            self.cam_y + (my + mh) / self.zoom,
        );
        if seen && from.is_none() {
            self.animate_to(tx, ty, 1.0, true, Some(h));
        } else {
            let b = (view.0.min(rect.0), view.1.min(rect.1), view.2.max(rect.0 + rect.2), view.3.max(rect.1 + rect.3));
            let (fx, fy, fz) = self.frame(b);
            self.animate_to(fx, fy, fz, false, None);
        }
        let Some(a) = self.anim.as_mut() else { return };
        if !a.commit {
            a.then = Some((tx, ty, 1.0, true, Some(h)));
        }
        if let Some(from) = from {
            a.moves = vec![(id, from, to)];
            if let Some(w) = self.wins.get_mut(i) {
                (w.x, w.y) = from;
            }
        }
    }

    /// Camera at zoom 1 that centres the canvas rect `(x, y, w, h)` on the
    /// active monitor, or pins its top-left if it's bigger than the monitor.
    pub(super) fn centre_on(&self, (x, y, w, h): (f64, f64, f64, f64)) -> (f64, f64) {
        let (mx, my, mw, mh) = self.active_monitor().1.rect();
        let (cx, cy) = snap::centred((x, y, w, h), (mw, mh));
        (cx - mx, cy - my)
    }

    pub(super) fn animate_to(&mut self, x: f64, y: f64, z: f64, commit: bool, focus: Option<HWND>) {
        // Tabs only: the camera never moves.
        if !self.shown {
            return;
        }
        self.cancel_anim();
        // New motion: the overlay must stay up for it.
        self.cancel_hide();
        if commit {
            // Where we'll rest at 1:1, so a later Esc comes back here rather
            // than undoing this move.
            self.origin = (x, y);
        }
        self.anim = Some(Anim {
            from: (self.cam_x, self.cam_y, self.zoom),
            to: (x, y, z),
            start: Instant::now(),
            commit,
            focus,
            moves: Vec::new(),
            then: None,
            held: false,
            warmup: if self.fresh { WARMUP_FRAMES } else { 0 },
            not_before: None,
        });
        self.fresh = false;
        self.ticker.start();
    }

    /// Stops the animation where it is, except that windows on their way
    /// somewhere (tidy) land there, so an interrupted tidy is still tidy.
    pub(super) fn cancel_anim(&mut self) {
        let Some(a) = self.anim.take() else { return };
        self.launch_tidy = false;
        for (id, _, to) in a.moves {
            if let Some(w) = self.wins.iter_mut().find(|w| w.id() == id) {
                (w.x, w.y) = to;
            }
        }
    }

    pub(super) fn pan(&mut self, dx: f64, dy: f64) {
        self.cam_x -= dx / self.zoom;
        self.cam_y -= dy / self.zoom;
    }

    pub(super) fn zoom_about(&mut self, factor: f64, p: (f64, f64)) {
        let z = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let (wx, wy) = (self.cam_x + p.0 / self.zoom, self.cam_y + p.1 / self.zoom);
        self.zoom = z;
        self.cam_x = wx - p.0 / z;
        self.cam_y = wy - p.1 / z;
    }
}

/// Pushed windows close this much of the way to where they're going every
/// PUSH_EASE seconds (1 - 1/e), so a hard shove reads as weight.
const PUSH_EASE: f64 = 0.07;

/// Camera coordinate `cam` along one axis, moved as little as it takes to
/// show the span `lo .. lo + len` on a screen `screen` long (its start, if
/// it's longer than the screen).
fn keep_in(cam: f64, lo: f64, len: f64, screen: f64) -> f64 {
    if len >= screen {
        lo
    } else {
        cam.clamp(lo + len - screen, lo)
    }
}

/// The system's double-click time and how far apart (x, y; px) its two
/// clicks may be.
fn double_click() -> (std::time::Duration, (f64, f64)) {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXDOUBLECLK, SM_CYDOUBLECLK};
    unsafe {
        let ms = GetDoubleClickTime().clamp(200, 900);
        let (dx, dy) = (GetSystemMetrics(SM_CXDOUBLECLK).max(4), GetSystemMetrics(SM_CYDOUBLECLK).max(4));
        (std::time::Duration::from_millis(ms as u64), (dx as f64, dy as f64))
    }
}

/// Camera `(x, y, zoom)` that shows the canvas rect `(x0, y0, x1, y1)`
/// centred in the screen area `(l, t, r, b)`, never closer than 0.85.
fn fit_into((x0, y0, x1, y1): (f64, f64, f64, f64), (l, t, r, b): (f64, f64, f64, f64)) -> (f64, f64, f64) {
    let z = ((r - l) / (x1 - x0)).min((b - t) / (y1 - y0)).clamp(MIN_ZOOM, 0.85);
    ((x0 + x1) / 2.0 - (l + r) / 2.0 / z, (y0 + y1) / 2.0 - (t + b) / 2.0 / z, z)
}

#[cfg(test)]
mod tests {
    use super::keep_in;

    #[test]
    fn stepping_in_keeps_the_spot_but_shows_the_window() {
        // Already on screen: the camera stays where the click put it.
        assert_eq!(keep_in(100.0, 300.0, 800.0, 1920.0), 100.0);
        // Hanging off the right: just enough to bring its far edge in.
        assert_eq!(keep_in(0.0, 1500.0, 800.0, 1920.0), 380.0);
        // Off the left.
        assert_eq!(keep_in(400.0, 200.0, 800.0, 1920.0), 200.0);
        // Bigger than the screen: its start.
        assert_eq!(keep_in(-50.0, 0.0, 2500.0, 1920.0), 0.0);
    }
}
