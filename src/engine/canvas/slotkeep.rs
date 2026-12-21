//! Layout slots on the canvas (see `crate::slots`): saving the whole
//! arrangement into one of nine slots, and putting one back. A restore
//! glides every window that's still open to its saved spot while the
//! camera zooms out to show it, then lands where the camera was; apps
//! closed since are started again, and their windows take their spots
//! when they appear.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::engine::{keys, procinfo, wins};
use crate::layout::{assign_by, unix_now, WinKey};
use crate::shared::UiEvent;
use crate::slots::{self, Slot, SlotWin, SLOTS};

use super::camera::WinMove;
use super::resize::resize_window;
use super::{Canvas, Win};

/// Apps started again by a restore have this long to show their windows.
const RELAUNCH_WAIT: Duration = Duration::from_secs(60);

/// Saved windows whose apps were started again, waiting to appear.
pub(super) struct SlotWait {
    wins: Vec<SlotWin>,
    /// The slot's camera, for placing them with the canvas off.
    camera: (f64, f64),
    until: Instant,
}

impl Canvas {
    /// Tells the keyboard hook and the UI which slots are saved.
    pub(super) fn slots_changed(&mut self) {
        keys::set_saved_slots(self.slots.mask());
        self.shared.emit(UiEvent::LayoutsChanged);
    }

    /// Saves the layout as it is into slot `n` (1 to 9), or the next free one.
    pub(super) fn save_slot(&mut self, n: Option<u8>) {
        let n = n.filter(|n| (1..=SLOTS).contains(n)).unwrap_or_else(|| self.slots.next_free());
        // Where the canvas rests at 1:1: in the overview, where Esc goes.
        let camera = if self.shown { self.origin } else { (self.cam_x, self.cam_y) };
        let focused = if self.shown { self.focused } else { Some(unsafe { GetForegroundWindow() }.0 as isize) };
        // Windows in picture in picture are saved at the spot they go back to.
        let all: Vec<&Win> = self.wins.iter().chain(&self.tabbed).chain(&self.away).chain(self.pip_wins()).collect();
        let windows: Vec<SlotWin> = all
            .iter()
            .map(|w| {
                let p = procinfo::of_window(w.hwnd);
                SlotWin {
                    key: w.key(),
                    x: w.x,
                    y: w.y,
                    w: w.w,
                    h: w.h,
                    maximized: w.maximized || unsafe { IsZoomed(w.hwnd) }.as_bool(),
                    normal: w.normal.or_else(|| unsafe { IsZoomed(w.hwnd) }.as_bool().then(|| wins::normal_size(w.hwnd)).flatten()),
                    path: p.path,
                    aumid: p.aumid,
                    args: slots::args_of(&p.cmdline),
                }
            })
            .collect();
        let focused = focused.and_then(|id| all.iter().position(|w| w.id() == id));
        let tabs = self.saved_groups().into_iter().map(|(_, t)| t).collect();
        let name = slots::default_name(&windows);
        log!("layout saved to slot {n}: {} windows ({name})", windows.len());
        self.slots.put(Slot { n, name, saved: unix_now(), camera, windows, tabs, focused });
        self.slots.save();
        self.slots_changed();
    }

    pub(super) fn delete_slot(&mut self, n: u8) {
        if self.slots.remove(n) {
            self.slots.save();
            self.slots_changed();
            log!("layout slot {n} deleted");
        }
    }

    /// Puts the layout saved in slot `n` back.
    pub(super) fn restore_slot(&mut self, n: u8) {
        let Some(slot) = self.slots.get(n).cloned() else { return };
        if self.paused || self.quitting {
            return;
        }
        log!("restoring layout slot {n} ({})", slot.name);
        if self.search.is_some() {
            self.close_search();
        }
        if self.menu.is_some() {
            self.close_menu();
        }
        if !self.cfg().canvas {
            self.restore_flat(&slot);
            return;
        }
        if !self.shown {
            self.begin();
        }
        if !self.shown {
            return;
        }
        self.drag = None;
        self.selected.clear();

        // Which saved window each open one is: on the canvas, hidden tabs,
        // then minimized ones (those keep their spot for when they're back),
        // and ones in picture in picture (open, so never started again).
        let ids: Vec<isize> = self.wins.iter().chain(&self.tabbed).chain(&self.away).chain(self.pip_wins()).map(Win::id).collect();
        let keys: Vec<WinKey> =
            self.wins.iter().chain(&self.tabbed).chain(&self.away).chain(self.pip_wins()).map(Win::key).collect();
        let mut id_of: Vec<Option<isize>> = vec![None; slot.windows.len()];
        for (k, j) in slots::match_windows(&slot, &keys).into_iter().enumerate() {
            if let Some(j) = j {
                id_of[j] = Some(ids[k]);
            }
        }
        // Tabs now that weren't when it was saved: windows of their own again.
        for (j, id) in id_of.iter().enumerate() {
            let Some(id) = *id else { continue };
            if self.tab_group(id).is_some() && !slot.tabs.iter().any(|t| t.members.contains(&slot.windows[j].key)) {
                self.detach(id, None);
            }
        }
        self.restore_slot_tabs(&slot, &id_of);

        let mut moves: Vec<WinMove> = Vec::new();
        for (j, sw) in slot.windows.iter().enumerate() {
            let Some(id) = id_of[j] else { continue };
            if let Some(i) = self.index(id) {
                let zoomed = unsafe { IsZoomed(self.wins[i].hwnd) }.as_bool();
                if zoomed && !sw.maximized {
                    self.let_go(i);
                }
                let w = &mut self.wins[i];
                w.maximized = sw.maximized;
                w.normal = sw.normal.or(w.normal).filter(|_| sw.maximized);
                if !zoomed && (w.w, w.h) != (sw.w, sw.h) && sw.w >= 1.0 && sw.h >= 1.0 {
                    (w.w, w.h) = (sw.w, sw.h);
                    resize_window(w);
                }
                if (w.x, w.y) != (sw.x, sw.y) {
                    moves.push((id, (w.x, w.y), (sw.x, sw.y)));
                }
            } else if let Some(w) = self.away.iter_mut().find(|w| w.id() == id) {
                (w.x, w.y) = (sw.x, sw.y);
            } else if let Some(w) = self.pip_win_mut(id) {
                // Its tile stays; it goes back to the saved spot.
                (w.x, w.y) = (sw.x, sw.y);
            }
        }

        // Apps closed since are started again.
        let found: Vec<bool> = id_of.iter().map(Option::is_some).collect();
        let missing: Vec<SlotWin> =
            slot.windows.iter().zip(&found).filter(|(_, f)| !**f).map(|(w, _)| w.clone()).collect();
        self.relaunch(&slot, &found, missing);

        let focus = slot.focused.and_then(|j| id_of.get(j).copied().flatten()).map(|id| HWND(id as *mut _));
        let (cx, cy) = slot.camera;
        // Zoom out to show the windows going home and where the camera is
        // headed, then land there.
        // What every display shows now and will show at the saved camera.
        let (sx, sy, sw, sh) = wins::virtual_bounds(&self.monitors_vec());
        let (vx, vy) = (self.cam_x + sx / self.zoom, self.cam_y + sy / self.zoom);
        let (vw, vh) = (sw / self.zoom, sh / self.zoom);
        let mut b = (vx.min(cx + sx), vy.min(cy + sy), (vx + vw).max(cx + sx + sw), (vy + vh).max(cy + sy + sh));
        for &(id, from, to) in &moves {
            if let Some(w) = self.wins.iter().find(|w| w.id() == id) {
                b = (b.0.min(from.0).min(to.0), b.1.min(from.1).min(to.1), b.2.max(from.0.max(to.0) + w.w), b.3.max(from.1.max(to.1) + w.h));
            }
        }
        let near = (cx - self.cam_x).abs() < self.sw * 0.25 && (cy - self.cam_y).abs() < self.sh * 0.25;
        if moves.is_empty() && near {
            self.animate_to(cx, cy, 1.0, true, focus);
            return;
        }
        let (fx, fy, fz) = self.frame(b);
        self.animate_to(fx, fy, fz.min(self.zoom), false, None);
        if let Some(a) = self.anim.as_mut() {
            a.moves = moves;
            a.then = Some((cx, cy, 1.0, true, focus));
        }
    }

    /// Tab groups saved in the slot whose windows are open come back
    /// together (those with windows still to start are left as they come).
    fn restore_slot_tabs(&mut self, slot: &Slot, id_of: &[Option<isize>]) {
        for t in &slot.tabs {
            // Each member is the first not yet used slot window with its key.
            let mut used = vec![false; slot.windows.len()];
            let members: Vec<Option<isize>> = t
                .members
                .iter()
                .map(|k| {
                    let j = (0..slot.windows.len()).find(|&j| !used[j] && slot.windows[j].key == *k)?;
                    used[j] = true;
                    id_of[j]
                })
                .collect();
            let ids: Vec<isize> = members.iter().flatten().copied().collect();
            if ids.len() < 2 {
                continue;
            }
            let together = self.tab_group(ids[0]).is_some_and(|g| ids.iter().all(|&id| self.tab_group(id) == Some(g)));
            if together {
                continue;
            }
            // Shown: the saved active tab if it's on the canvas, else any that is.
            let active = members.get(t.active).copied().flatten();
            let Some(show) = active.filter(|&id| self.index(id).is_some()).or_else(|| ids.iter().copied().find(|&id| self.index(id).is_some()))
            else {
                continue;
            };
            self.make_tabs(&ids, show, show);
        }
    }

    /// Starts again the apps of `missing` (the slot's windows not found).
    fn relaunch(&mut self, slot: &Slot, found: &[bool], missing: Vec<SlotWin>) {
        let launches = slots::relaunches(slot, found);
        if launches.is_empty() {
            return;
        }
        for (target, args) in launches {
            log!("restore: starting {target}");
            crate::apps::launch_with(target, args);
        }
        self.slot_wait = Some(SlotWait { wins: missing, camera: slot.camera, until: Instant::now() + RELAUNCH_WAIT });
    }

    /// The canvas is off: windows go straight to their saved screen spots
    /// (as they were with the slot's camera).
    fn restore_flat(&mut self, slot: &Slot) {
        let ids: Vec<isize> = self.wins.iter().map(Win::id).collect();
        let keys: Vec<WinKey> = self.wins.iter().map(Win::key).collect();
        let mut found = vec![false; slot.windows.len()];
        for (k, j) in slots::match_windows(slot, &keys).into_iter().enumerate() {
            let Some(j) = j else { continue };
            found[j] = true;
            let sw = &slot.windows[j];
            let h = HWND(ids[k] as *mut _);
            place_real(h, sw, slot.camera);
        }
        let missing = slot.windows.iter().zip(&found).filter(|(_, f)| !**f).map(|(w, _)| w.clone()).collect();
        self.relaunch(slot, &found, missing);
    }

    /// Windows that just opened (`ids`) that a restore started their app
    /// for take their saved spots. With `real`, the real windows are moved
    /// there too (idle); otherwise only the canvas (the overlay is up and
    /// the next landing places them). Returns the ones taken.
    pub(super) fn claim_relaunched(&mut self, ids: &[isize], real: bool) -> Vec<isize> {
        let canvas = self.cfg().canvas;
        let Some(wait) = self.slot_wait.as_mut() else { return Vec::new() };
        if Instant::now() > wait.until {
            self.slot_wait = None;
            return Vec::new();
        }
        let here: Vec<usize> = ids.iter().filter_map(|&id| self.wins.iter().position(|w| w.id() == id)).collect();
        if here.is_empty() {
            return Vec::new();
        }
        let keys: Vec<WinKey> = here.iter().map(|&i| self.wins[i].key()).collect();
        let got = assign_by(&wait.wins, |w| &w.key, &keys);
        let camera = wait.camera;
        let mut taken: Vec<(usize, SlotWin)> = Vec::new();
        let mut claimed: Vec<usize> = got.iter().flatten().copied().collect();
        claimed.sort_unstable();
        for (k, j) in got.into_iter().enumerate() {
            if let Some(j) = j {
                taken.push((here[k], wait.wins[j].clone()));
            }
        }
        for j in claimed.into_iter().rev() {
            wait.wins.remove(j);
        }
        if wait.wins.is_empty() {
            self.slot_wait = None;
        }
        let mut out = Vec::new();
        for (i, sw) in taken {
            let h = self.wins[i].hwnd;
            out.push(self.wins[i].id());
            if !canvas {
                place_real(h, &sw, camera);
                continue;
            }
            let w = &mut self.wins[i];
            (w.x, w.y) = (sw.x, sw.y);
            if sw.w >= 1.0 && sw.h >= 1.0 && !unsafe { IsZoomed(h) }.as_bool() {
                (w.w, w.h) = (sw.w, sw.h);
                resize_window(w);
            }
            w.maximized = sw.maximized;
            if real {
                let changed = self.place_one(i, false);
                if changed {
                    wins::save_parked(&self.parked);
                }
            }
            log!("restore: a window that was started again took its saved spot");
        }
        if !out.is_empty() {
            self.dirty = true;
            if self.shown {
                self.update_view();
            }
        }
        out
    }
}

/// Moves real window `h` to where `sw` was on screen with camera `cam`.
fn place_real(h: HWND, sw: &SlotWin, cam: (f64, f64)) {
    let (x, y) = ((sw.x - cam.0).round() as i32, (sw.y - cam.1).round() as i32);
    let (w, hgt) = (sw.w.round() as i32, sw.h.round() as i32);
    if w < 1 || hgt < 1 {
        return;
    }
    unsafe {
        if IsZoomed(h).as_bool() && !sw.maximized {
            let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE);
        }
        let _ = SetWindowPos(h, None, x, y, w, hgt, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
    if sw.maximized {
        let r = RECT { left: x, top: y, right: x + w, bottom: y + hgt };
        wins::maximize_at(h, &r, sw.normal);
    }
}
