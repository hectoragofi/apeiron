//! What is in front of what, and what belongs to what.
//!
//! The canvas's list (`wins`, topmost first) is the one truth about the
//! order of windows. Handing windows the keyboard, sliding them about and
//! apps themselves all shuffle the real order while the overlay hides it,
//! so every landing puts the real windows in the order the canvas showed
//! (`restack`).
//!
//! Two kinds of window belong to another one:
//!
//! - A **sheet** is a small window an app opens on top of its own window
//!   without tying the two together: a sign-in page, a permission prompt.
//!   It's an ordinary window on the canvas, but it stays in front of the
//!   window it came from and moves with it, until it's dragged off.
//! - A **dialog** is owned by its window as far as Windows is concerned
//!   (Open, Save, "Save changes?"). Windows keeps it in front, but doesn't
//!   move it along, so the canvas does, and draws it on the overlay.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::engine::{snap, wins};

use super::thumbs::Thumb;
use super::{Canvas, Win};

/// Apps move their windows when they get round to it. This long after we
/// asked, a window still at a spot it was on its way from hasn't been moved
/// by the user.
const IN_FLIGHT: Duration = Duration::from_millis(1500);
/// A sheet covers at most this much of the window it opened on...
const SHEET_AREA: f64 = 0.5;
/// ...and opens at least this much inside it.
const SHEET_INSIDE: f64 = 0.8;
/// Dragged so that less than this is still on its window, it's a window of
/// its own again.
const SHEET_HOLD: f64 = 0.5;
/// Looks at whether the real windows took their order before the overlay
/// goes anyway.
pub(super) const RESTACK_TRIES: u8 = 3;
/// Between those looks.
pub(super) const RESTACK_WAIT_MS: u32 = 30;

/// The spots a real window was asked to leave lately, so one that hasn't
/// moved yet isn't mistaken for one the user put there.
#[derive(Clone, Default)]
pub(super) struct Flight(Vec<(RECT, Instant)>);

impl Flight {
    /// The window is asked to leave `from`.
    pub(super) fn leaves(&mut self, from: RECT, now: Instant) {
        self.0.retain(|&(r, t)| r != from && now.saturating_duration_since(t) < IN_FLIGHT);
        self.0.push((from, now));
    }

    /// Whether a window found at `r` is only still on its way.
    pub(super) fn covers(&self, r: &RECT, now: Instant) -> bool {
        self.0.iter().any(|(o, t)| o == r && now.saturating_duration_since(*t) < IN_FLIGHT)
    }
}

/// A dialog of a canvas window.
pub(super) struct Dialog {
    pub(super) hwnd: HWND,
    /// Its window rect, from the owner's window rect's corner.
    pub(super) dx: f64,
    pub(super) dy: f64,
    pub(super) w: f64,
    pub(super) h: f64,
    placed: Option<RECT>,
    flight: Flight,
    /// As `Win::thumbs`.
    pub(super) thumbs: Vec<(HWND, isize, Option<Thumb>)>,
}

impl Canvas {
    // ---- order ---------------------------------------------------------------

    /// Puts the real windows in the canvas's order. Only the ones out of
    /// place are touched. The moves are queued to the apps, so whether they
    /// took is for the next call to see: false once there's nothing to do.
    pub(super) fn restack(&mut self) -> bool {
        // Always-on-top windows have a band of their own, and an ordinary
        // one put behind one of them would join it.
        let want: Vec<isize> = self.wins.iter().filter(|w| !wins::is_topmost(w.hwnd)).map(Win::id).collect();
        let have: Vec<isize> = wins::z_order().into_iter().map(|h| h.0 as isize).filter(|id| want.contains(id)).collect();
        let moves = order_moves(&have, &want);
        let Some(overlay) = self.displays.first().map(|d| d.overlay).filter(|_| !moves.is_empty()) else { return false };
        for &(id, under) in &moves {
            let h = HWND(id as *mut _);
            match under {
                Some(above) => wins::put_under(h, HWND(above as *mut _)),
                None => wins::raise_under(h, overlay),
            }
        }
        true
    }

    /// Window `id` goes to the front of the canvas's order, its sheets still
    /// in front of it.
    pub(super) fn bring_forward(&mut self, id: isize) {
        let group = self.with_sheets(vec![id]);
        let (mut front, rest): (Vec<Win>, Vec<Win>) = std::mem::take(&mut self.wins).into_iter().partition(|w| group.contains(&w.id()));
        front.extend(rest);
        self.wins = front;
        self.dirty = true;
    }

    /// Coming to rest framing window `i`, with nothing picked by hand: what
    /// gets the keyboard, and with it the front. Something lying on top of
    /// `i` is what the user sees there, so it must not end up behind.
    pub(super) fn front_of(&self, i: usize) -> usize {
        let rects: Vec<snap::Rect> = self.wins.iter().map(Win::vis).collect();
        topmost_over(&rects, i)
    }

    /// Where window `h`, not in the list yet, belongs in it by the real
    /// order.
    pub(super) fn depth_of(&self, h: HWND) -> usize {
        let z = wins::z_order();
        let Some(at) = z.iter().position(|&o| o == h) else { return 0 };
        let below = |w: &Win| z.iter().position(|&o| o == w.hwnd).is_some_and(|k| k > at);
        self.wins.iter().position(below).unwrap_or(self.wins.len())
    }

    // ---- sheets ----------------------------------------------------------------

    /// The window that new window `h`, at real rect `r`, opened on top of,
    /// and where that one really is.
    pub(super) fn sheet_owner(&self, h: HWND, r: &RECT) -> Option<(isize, RECT)> {
        // Every Store app's frame belongs to one shared process.
        if wins::class_name(h) == "ApplicationFrameWindow" {
            return None;
        }
        let pid = wins::process_of(h);
        self.wins
            .iter()
            .filter(|w| w.hwnd != h && wins::process_of(w.hwnd) == pid)
            .filter_map(|w| Some((w.id(), wins::window_rect(w.hwnd)?)))
            .find(|(_, o)| opens_on(as_rect(r), as_rect(o)))
    }

    pub(super) fn add_sheet(&mut self, sheet: isize, on: isize) {
        self.sheets.retain(|s| s.0 != sheet);
        log!("a small window opened on its app's window; keeping them together");
        self.sheets.push((sheet, on));
    }

    /// The window `id` is a sheet of, while it still lies on it.
    pub(super) fn sheet_on(&self, id: isize) -> Option<isize> {
        let &(_, on) = self.sheets.iter().find(|s| s.0 == id)?;
        let (sheet, under) = (self.index(id)?, self.index(on)?);
        holds(self.wins[sheet].vis(), self.wins[under].vis()).then_some(on)
    }

    /// `ids` and every sheet lying on any of them.
    pub(super) fn with_sheets(&self, mut ids: Vec<isize>) -> Vec<isize> {
        let mut k = 0;
        while k < ids.len() {
            for &(sheet, on) in &self.sheets {
                if on == ids[k] && !ids.contains(&sheet) && self.sheet_on(sheet).is_some() {
                    ids.push(sheet);
                }
            }
            k += 1;
        }
        ids
    }

    /// The window at the bottom of the pile `id` is a sheet on (itself if
    /// it's none).
    pub(super) fn sheet_root(&self, id: isize) -> isize {
        let mut at = id;
        // No more steps than there are sheets, should they ever go in a ring.
        for _ in 0..self.sheets.len() {
            match self.sheet_on(at) {
                Some(on) => at = on,
                None => break,
            }
        }
        at
    }

    /// While idle: a window with sheets came to the front (clicked, say),
    /// which put it over them; they go back in front, without taking the
    /// keyboard from it.
    pub(super) fn lift_sheets(&mut self, id: isize) {
        let Some(overlay) = self.displays.first().map(|d| d.overlay) else { return };
        let group = self.with_sheets(vec![id]);
        if group.len() < 2 {
            return;
        }
        let z = wins::z_order();
        let depth = |id: isize| z.iter().position(|h| h.0 as isize == id);
        // Lowest first, so they keep their own order.
        let mut buried: Vec<isize> = group[1..].iter().copied().filter(|&s| depth(s) > depth(id)).collect();
        buried.sort_by_key(|&s| std::cmp::Reverse(depth(s)));
        for s in buried {
            wins::raise_under(HWND(s as *mut _), overlay);
        }
    }

    /// Window `id` goes to the front of the overlay too, right away.
    pub(super) fn raise_on_overlay(&mut self, id: isize) {
        let before: Vec<isize> = self.wins.iter().map(Win::id).collect();
        self.bring_forward(id);
        let Some(last) = (0..before.len()).rev().find(|&k| self.wins[k].id() != before[k]) else { return };
        self.register_from(last);
        self.update_view();
    }

    pub(super) fn prune_sheets(&mut self) {
        let here = |id: isize| self.wins.iter().chain(&self.away).chain(&self.tabbed).any(|w| w.id() == id);
        let kept: Vec<(isize, isize)> = self.sheets.iter().copied().filter(|&(a, b)| here(a) && here(b)).collect();
        self.sheets = kept;
    }

    // ---- dialogs ---------------------------------------------------------------

    /// The canvas window that `h` is a dialog of (or of a dialog of).
    pub(super) fn owner_of(&self, h: HWND) -> Option<usize> {
        wins::owners(h).into_iter().find_map(|o| self.index(o.0 as isize))
    }

    /// While idle: a window that isn't on the canvas itself came to the
    /// front. If it's a dialog out of sight with its window, go there.
    pub(super) fn dialog_came_up(&mut self, h: HWND, switching: bool) {
        let Some(i) = self.owner_of(h).filter(|_| wins::is_dialog(h)) else { return };
        let owner = self.wins[i].id();
        let prev = self.focused.replace(owner);
        self.dirty = true;
        // As with windows: one just getting the focus back never drags the
        // camera along, but one that has just come up is asking something.
        if switching || (prev == Some(owner) && !self.appeared_lately(h.0 as isize)) {
            return;
        }
        if wins::window_rect(h).is_some_and(|r| !wins::reachable(h, &r)) {
            log!("a dialog came up off screen; flying to it");
            self.focus_window(owner);
        }
    }

    /// Finds the dialogs of every canvas window again. Returns the windows
    /// that have a new one.
    pub(super) fn find_dialogs(&mut self) -> Vec<isize> {
        let now = Instant::now();
        let mut found: Vec<Vec<Dialog>> = self.wins.iter().map(|_| Vec::new()).collect();
        let mut fresh = Vec::new();
        // Topmost first, as `wins` is.
        for h in wins::z_order() {
            if !wins::is_dialog(h) {
                continue;
            }
            let Some(i) = self.owner_of(h) else { continue };
            let owner = self.wins[i].hwnd;
            // One that's on the canvas in its own right.
            if self.index(h.0 as isize).is_some() {
                continue;
            }
            let (Some(r), Some(o)) = (wins::window_rect(h), wins::window_rect(owner)) else { continue };
            let (w, hgt) = ((r.right - r.left) as f64, (r.bottom - r.top) as f64);
            if w < 2.0 || hgt < 2.0 {
                continue;
            }
            let known = self.wins[i].dialogs.iter().position(|d| d.hwnd == h).map(|k| self.wins[i].dialogs.remove(k));
            let mut d = match known {
                Some(d) => d,
                None => {
                    fresh.push(owner.0 as isize);
                    Dialog { hwnd: h, dx: 0.0, dy: 0.0, w, h: hgt, placed: None, flight: Flight::default(), thumbs: Vec::new() }
                }
            };
            // Where we put it (or still on its way there): its place by its
            // owner stands, even if parking clamped where it really is.
            if d.placed != Some(r) && !d.flight.covers(&r, now) {
                (d.dx, d.dy) = ((r.left - o.left) as f64, (r.top - o.top) as f64);
                d.placed = None;
            }
            (d.w, d.h) = (w, hgt);
            found[i].push(d);
        }
        for (w, dialogs) in self.wins.iter_mut().zip(found) {
            for mut gone in std::mem::replace(&mut w.dialogs, dialogs) {
                super::thumbs::drop_thumbs(&mut gone.thumbs);
            }
        }
        fresh
    }

    /// Window `i` goes to real spot `(x, y)`: so do its dialogs.
    pub(super) fn carry_dialogs(&mut self, i: usize, x: i32, y: i32) {
        let now = Instant::now();
        for d in &mut self.wins[i].dialogs {
            let Some(at) = wins::window_rect(d.hwnd) else { continue };
            let nx = (x as f64 + d.dx).round().clamp(-30000.0, 30000.0) as i32;
            let ny = (y as f64 + d.dy).round().clamp(-30000.0, 30000.0) as i32;
            let to = RECT { left: nx, top: ny, right: nx + d.w as i32, bottom: ny + d.h as i32 };
            if at != to {
                d.flight.leaves(at, now);
                unsafe {
                    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
                    let _ = SetWindowPos(d.hwnd, None, nx, ny, 0, 0, flags);
                }
            }
            d.placed = Some(to);
            // Should we be killed, a rescue brings it back too.
            let id = d.hwnd.0 as isize;
            if wins::reachable(d.hwnd, &to) { self.parked.remove(&id) } else { self.parked.insert(id) };
        }
    }
}

fn as_rect(r: &RECT) -> snap::Rect {
    (r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64)
}

/// The least that has to move to get from order `have` to `want` (both
/// front to back, the same windows): each window to move, and the one it
/// goes right behind (None: the very front), in the order to do it.
fn order_moves(have: &[isize], want: &[isize]) -> Vec<(isize, Option<isize>)> {
    let want: Vec<isize> = want.iter().copied().filter(|id| have.contains(id)).collect();
    let pos: Vec<usize> = want.iter().filter_map(|id| have.iter().position(|h| h == id)).collect();
    // The longest run already in order stays put.
    let n = pos.len();
    let (mut len, mut prev) = (vec![1usize; n], vec![usize::MAX; n]);
    for i in 0..n {
        for j in 0..i {
            if pos[j] < pos[i] && len[j] + 1 > len[i] {
                (len[i], prev[i]) = (len[j] + 1, j);
            }
        }
    }
    let mut stays = vec![false; n];
    // (Of runs as long, the one nearest the front: raising takes a detour.)
    let mut at = (0..n).rev().max_by_key(|&i| len[i]).unwrap_or(usize::MAX);
    while at != usize::MAX {
        stays[at] = true;
        at = prev[at];
    }
    (0..n).filter(|&i| !stays[i]).map(|i| (want[i], i.checked_sub(1).map(|k| want[k]))).collect()
}

/// The front-most of the windows piled on rect `i`: whatever covers a real
/// part of it, whatever covers that, and so on up.
fn topmost_over(rects: &[snap::Rect], i: usize) -> usize {
    let mut at = i;
    while let Some(over) = (0..at).find(|&j| covers(rects[j], rects[at])) {
        at = over;
    }
    at
}

/// Whether `a` lies on `b`: most of it does, or it hides a good part of it.
/// Windows side by side that overlap by an edge don't count.
fn covers(a: snap::Rect, b: snap::Rect) -> bool {
    let o = snap::overlap(a, b);
    o > 0.5 * snap::area(a) || o > 0.25 * snap::area(b)
}

fn opens_on(sheet: snap::Rect, on: snap::Rect) -> bool {
    snap::area(sheet) <= SHEET_AREA * snap::area(on) && snap::overlap(sheet, on) >= SHEET_INSIDE * snap::area(sheet)
}

fn holds(sheet: snap::Rect, on: snap::Rect) -> bool {
    snap::overlap(sheet, on) >= SHEET_HOLD * snap::area(sheet)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays the moves on `have`, as Windows would.
    fn play(have: &[isize], want: &[isize]) -> (Vec<isize>, usize) {
        let mut z = have.to_vec();
        let moves = order_moves(have, want);
        for &(id, under) in &moves {
            z.retain(|&o| o != id);
            let at = under.map_or(0, |u| z.iter().position(|&o| o == u).unwrap() + 1);
            z.insert(at, id);
        }
        (z, moves.len())
    }

    #[test]
    fn windows_end_up_in_the_wanted_order() {
        let want = [1, 2, 3, 4];
        assert_eq!(play(&want, &want), (want.to_vec(), 0));
        // One window raised over the rest costs one move.
        assert_eq!(play(&[3, 1, 2, 4], &want), (want.to_vec(), 1));
        assert_eq!(play(&[2, 3, 4, 1], &want), (want.to_vec(), 1));
        assert_eq!(play(&[4, 3, 2, 1], &want).0, want.to_vec());
        assert_eq!(play(&[2, 4, 1, 3], &want).0, want.to_vec());
        assert_eq!(play(&[], &[]).1, 0);
    }

    #[test]
    fn a_window_that_closed_meanwhile_is_skipped() {
        assert_eq!(order_moves(&[3, 1], &[1, 2, 3]), vec![(3, Some(1))]);
    }

    #[test]
    fn landing_on_a_covered_window_picks_what_covers_it() {
        let browser = (0.0, 0.0, 1600.0, 1000.0);
        let sign_in = (550.0, 200.0, 500.0, 600.0);
        assert_eq!(topmost_over(&[sign_in, browser], 1), 0);
        // On top already.
        assert_eq!(topmost_over(&[browser, sign_in], 0), 0);
        // Beside it, or overlapping by an edge: not in the way.
        let beside = (1590.0, 0.0, 1600.0, 1000.0);
        assert_eq!(topmost_over(&[beside, browser], 1), 1);
        // A prompt on the sign-in window on the browser.
        let prompt = (900.0, 300.0, 300.0, 200.0);
        assert_eq!(topmost_over(&[prompt, sign_in, browser], 2), 0);
    }

    #[test]
    fn small_windows_opening_on_their_app_are_sheets() {
        let browser = (100.0, 100.0, 1600.0, 900.0);
        assert!(opens_on((600.0, 250.0, 500.0, 650.0), browser));
        // A second browser window, and one opened beside the first.
        assert!(!opens_on((130.0, 130.0, 1600.0, 900.0), browser));
        assert!(!opens_on((1650.0, 200.0, 500.0, 650.0), browser));
        // Nudged half over the edge it's still a sheet; dragged off it isn't.
        assert!(holds((1400.0, 200.0, 500.0, 600.0), browser));
        assert!(!holds((1600.0, 200.0, 500.0, 600.0), browser));
    }

    #[test]
    fn a_window_on_its_way_hasnt_been_moved_by_hand() {
        let at = |l| RECT { left: l, top: 0, right: l + 100, bottom: 100 };
        let t0 = Instant::now();
        let mut f = Flight::default();
        f.leaves(at(0), t0);
        f.leaves(at(500), t0 + Duration::from_millis(200));
        let soon = t0 + Duration::from_millis(300);
        assert!(f.covers(&at(0), soon) && f.covers(&at(500), soon));
        assert!(!f.covers(&at(900), soon));
        assert!(!f.covers(&at(0), t0 + IN_FLIGHT));
    }
}
