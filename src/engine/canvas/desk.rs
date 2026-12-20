//! The desktop's files on the canvas (see `crate::desk`), Show Desktop, and
//! the system changes behind the desktop and takeover mode.
//!
//! Desktop files are hit and dragged here in canvas coordinates, from the
//! background window (at 1:1) and the overlay (moving or browsing) alike.
//! A press on one gives the keyboard to the engine's own window, as a click
//! on the desktop does to Explorer: F2, Delete, Enter and the rest then
//! arrive as plain key messages.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::desk::{self, Cell, Grid, ItemView, Op, Outcome, View};
use crate::engine::{keys, snap, wins};
use crate::shared::{EDGE_B, EDGE_L, EDGE_R, EDGE_T};

use super::{cursor, Canvas, CORNER, GRIP, SNAP_REACH};

/// Timer: a slow second click on a selected file's name renames it.
pub const TIMER_DESK_RENAME: usize = 61;
/// Pointer travel (screen px) before a press on a file drags it.
const DRAG_SLOP: f64 = 4.0;

struct Item {
    path: PathBuf,
    key: String,
    name: String,
    cell: Cell,
    selected: bool,
}

/// A press on a file, maybe becoming a drag.
struct Press {
    key: String,
    from: (f64, f64),
    moved: f64,
    /// It was the only one selected before this press (a slow second
    /// click renames).
    was_alone: bool,
    /// How far the selection is dragged, canvas pixels.
    drag: (f64, f64),
}

/// The desktop box being dragged by its title bar.
struct Grab {
    /// Where the pointer pressed, on screen.
    from: (f64, f64),
    /// Where the pointer took hold, in canvas pixels from the box's corner.
    off: (f64, f64),
    /// The box before the drag.
    start: [f64; 4],
    /// Whether it has been moved at all (else it was a click).
    moved: bool,
    /// The snap guides to draw while it is lined up with a window.
    guides: Vec<snap::Guide>,
}

/// The desktop box being resized by an edge or corner.
struct Sizing {
    /// `EDGE_*` bits.
    edges: u8,
    from: (f64, f64),
    /// The box before the drag.
    start: [f64; 4],
    moved: bool,
}

/// Where Show Desktop flew from.
struct Back {
    cam: (f64, f64, f64),
    overview: bool,
    /// The 1:1 spot and window the overview (or the camera at 1:1) was on,
    /// so leaving the overview after coming back still steps into the window
    /// it was opened from, and a trip from 1:1 gives that window the keyboard
    /// back.
    origin: (f64, f64),
    entered: Option<windows::Win32::Foundation::HWND>,
}

#[derive(Default)]
pub(super) struct DeskState {
    items: Vec<Item>,
    store: Option<desk::Store>,
    press: Option<Press>,
    grab: Option<Grab>,
    sizing: Option<Sizing>,
    /// The last press on a file: when, where, which (for double clicks).
    clicked: Option<(Instant, (f64, f64), String)>,
    /// A slow second click is waiting out the double-click time.
    rename_armed: Option<String>,
    renaming: Option<String>,
    back: Option<Back>,
    watching: bool,
    /// `(icons hidden, takeover)` as last applied.
    applied: Option<(bool, bool)>,
}

impl Canvas {
    pub(super) fn desk_on(&self) -> bool {
        let cfg = self.cfg();
        cfg.desktop_on_canvas && cfg.canvas && !self.paused && !self.quitting
    }

    /// The desktop's spot on the canvas: wherever it was put, or where the
    /// screen was when it was first needed (recorded, so it stays put).
    pub(super) fn desk_region(&mut self) -> [f64; 4] {
        static CHECKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if let Some(r) = self.layout.region(desk::REGION) {
            // Once per run, with windows to judge by: a spot saved over
            // windows (the screen's own place on the canvas, before the
            // files were kept clear of them) moves clear of them.
            if !self.wins.is_empty() && !CHECKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                if let Some(clear) = self.desk_clear_of_windows(r) {
                    self.layout.set_region(desk::REGION, clear);
                    self.layout.save();
                    return clear;
                }
            }
            return r;
        }
        // Windows already sit where the screen was, so the files would be
        // drawn over them: put the desktop clear of everything instead.
        let r = [0.0, 0.0, self.sw, self.sh];
        let r = self.desk_clear_of_windows(r).unwrap_or(r);
        self.layout.set_region(desk::REGION, r);
        r
    }

    /// Where the desktop region `r` should go to be clear of the windows,
    /// or `None` if it already is.
    fn desk_clear_of_windows(&self, r: [f64; 4]) -> Option<[f64; 4]> {
        let overlaps = |a: [f64; 4], b: [f64; 4]| a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3];
        let live: Vec<[f64; 4]> = self.wins.iter().chain(&self.tabbed).map(|w| [w.x, w.y, w.w, w.h]).collect();
        // Judged by what is drawn: a box snapped flush to a window's visible
        // edge doesn't overlap it, whatever its invisible resize border does.
        let seen = self.wins.iter().chain(&self.tabbed).map(|w| {
            let (x, y, vw, vh) = w.vis();
            [x + 1.0, y + 1.0, vw - 2.0, vh - 2.0]
        });
        if !seen.into_iter().any(|t| overlaps(r, t)) {
            return None;
        }
        let mut taken = live;
        taken.extend(self.away.iter().map(|w| [w.x, w.y, w.w, w.h]));
        taken.extend(self.layout.regions().into_iter().filter(|g| *g != r));
        Some(super::ipc::free_spot(&taken, [self.cam_x, self.cam_y, self.sw, self.sh], r[2], r[3]))
    }

    fn desk_grid(&mut self) -> Grid {
        let s = self.scale();
        Grid::new(self.desk_region(), (desk::CELL_W * s, desk::CELL_H * s), desk::MARGIN * s)
    }

    // ---- the files ------------------------------------------------------------

    /// Reads the desktop folders again (on start, when they change, and when
    /// the feature is turned on) and republishes.
    pub fn desk_rescan(&mut self) {
        if !self.desk_on() {
            self.desk.items.clear();
            self.desk_publish();
            return;
        }
        if !self.desk.watching {
            self.desk.watching = true;
            desk::watch(self.hwnd.0 as isize, crate::engine::WM_APP_DESK);
        }
        let store = self.desk.store.get_or_insert_with(desk::Store::load);
        let found = desk::scan();
        let keys: Vec<String> = found.iter().map(|f| desk::key(&f.path)).collect();
        // Files already on show keep their cell; new ones go by the saved spots.
        let mut saved = store.cells.clone();
        for it in &self.desk.items {
            saved.insert(it.key.clone(), it.cell);
        }
        let grid = self.desk_grid();
        let cells = desk::arrange(&keys, &saved, &grid);
        let selected: Vec<String> = self.desk.items.iter().filter(|i| i.selected).map(|i| i.key.clone()).collect();
        self.desk.items = found
            .into_iter()
            .zip(keys)
            .zip(cells)
            .map(|((f, key), cell)| Item { selected: selected.contains(&key), path: f.path, name: f.name, key, cell })
            .collect();
        self.desk_publish();
    }

    fn desk_publish(&mut self) {
        let on = self.desk_on();
        let region = on.then(|| self.desk_region());
        let grid = self.desk_grid();
        let s = self.scale();
        let items = self
            .desk
            .items
            .iter()
            .map(|it| {
                let (x, y) = grid.pos(it.cell);
                ItemView {
                    key: it.key.clone(),
                    path: it.path.to_string_lossy().into_owned(),
                    name: it.name.clone(),
                    x,
                    y,
                    selected: it.selected,
                }
            })
            .collect();
        desk::publish(View {
            region,
            cell: grid.cell,
            icon: desk::ICON * s,
            items,
            drag: self.desk.press.as_ref().map_or((0.0, 0.0), |p| p.drag),
            renaming: self.desk.renaming.clone(),
        });
        self.dirty = true;
    }

    /// The file under screen point `p`: its icon and label, not the whole cell.
    fn desk_hit(&mut self, p: (f64, f64)) -> Option<usize> {
        if !self.desk_on() || self.desk.items.is_empty() {
            return None;
        }
        let grid = self.desk_grid();
        let (wx, wy) = (self.cam_x + p.0 / self.zoom, self.cam_y + p.1 / self.zoom);
        let inset = grid.cell.0 * 0.08;
        self.desk.items.iter().position(|it| {
            let (x, y) = grid.pos(it.cell);
            wx >= x + inset && wx < x + grid.cell.0 - inset && wy >= y && wy < y + grid.cell.1
        })
    }

    fn desk_selected(&self) -> Vec<PathBuf> {
        self.desk.items.iter().filter(|i| i.selected).map(|i| i.path.clone()).collect()
    }

    fn desk_clear_selection(&mut self) {
        if self.desk.items.iter().any(|i| i.selected) {
            self.desk.items.iter_mut().for_each(|i| i.selected = false);
            self.desk_publish();
        }
    }

    /// Left button down on the background window.
    pub(super) fn desk_bg_press(&mut self, p: (f64, f64), additive: bool, clicks: usize) {
        if self.menu.is_some() {
            self.close_menu();
            return;
        }
        if self.desk_press(p, additive) {
            return;
        }
        if clicks == 2 {
            self.toggle_overview();
        } else {
            self.desk_clear_selection();
        }
    }

    /// A press at screen point `p`: true if it was on a file (selected, and
    /// maybe the start of a drag or a double click that opens it).
    pub(super) fn desk_press(&mut self, p: (f64, f64), additive: bool) -> bool {
        self.desk_end_rename(true);
        let edges = self.desk_edge_at(p);
        if edges != 0 {
            let start = self.desk_region();
            self.desk.sizing = Some(Sizing { edges, from: p, start, moved: false });
            return true;
        }
        if self.desk_grab_start(p) {
            return true;
        }
        let Some(i) = self.desk_hit(p) else { return false };
        self.stop_timer(TIMER_DESK_RENAME);
        self.desk.rename_armed = None;
        let key = self.desk.items[i].key.clone();
        let now = Instant::now();
        let double = self.desk.clicked.as_ref().is_some_and(|(t, at, k)| {
            let (dx, dy) = unsafe { (GetSystemMetrics(SM_CXDOUBLECLK) as f64, GetSystemMetrics(SM_CYDOUBLECLK) as f64) };
            *k == key && now.duration_since(*t).as_millis() <= unsafe { GetDoubleClickTime() } as u128
                && (p.0 - at.0).abs() <= dx && (p.1 - at.1).abs() <= dy
        });
        self.desk.clicked = (!double).then(|| (now, p, key.clone()));
        if double {
            self.desk.press = None;
            desk::defer(Op::Open(self.desk_selected()));
            return true;
        }
        let selected = self.desk.items.iter().filter(|i| i.selected).count();
        let was_alone = self.desk.items[i].selected && selected == 1;
        if additive {
            self.desk.items[i].selected = !self.desk.items[i].selected;
        } else if !self.desk.items[i].selected {
            self.desk.items.iter_mut().for_each(|i| i.selected = false);
            self.desk.items[i].selected = true;
        }
        self.desk.press = Some(Press { key, from: p, moved: 0.0, was_alone, drag: (0.0, 0.0) });
        // The keyboard comes here, as it goes to the desktop when it's clicked.
        if !self.shown {
            wins::activate(self.hwnd);
        }
        self.desk_publish();
        true
    }

    /// The lines to draw while the desktop box is dragged into line with a
    /// window.
    pub(super) fn desk_guides(&self) -> Vec<snap::Guide> {
        self.desk.grab.as_ref().map_or(Vec::new(), |g| g.guides.clone())
    }

    /// The desktop box as a rectangle, when it is on the canvas.
    pub(super) fn desk_rect(&self) -> Option<snap::Rect> {
        if !self.desk_on() {
            return None;
        }
        self.layout.region(desk::REGION).map(|[x, y, w, h]| (x, y, w, h))
    }

    /// Whether screen point `p` is on the desktop box's body in the overview
    /// (and no window is over it there).
    pub(super) fn desk_body_at(&self, p: (f64, f64)) -> bool {
        if !self.shown || self.zoom >= 0.95 || self.hit(p).is_some() {
            return false;
        }
        let Some(r) = self.desk_rect() else { return false };
        let (wx, wy) = (self.cam_x + p.0 / self.zoom, self.cam_y + p.1 / self.zoom);
        snap::contains(r, (wx, wy))
    }

    /// Flies to the desktop at 1:1, remembering where from so Show Desktop
    /// can go back (a click on a window's thumbnail goes to it likewise).
    pub(super) fn desk_fly(&mut self) {
        self.desk_clear_selection();
        let r = self.desk_region();
        let (cx, cy) = self.centre_on((r[0], r[1], r[2], r[3]));
        self.desk.back = Some(Back {
            cam: (self.cam_x, self.cam_y, self.zoom),
            overview: self.overview,
            origin: self.origin,
            entered: self.entered,
        });
        self.animate_to(cx, cy, 1.0, true, None);
    }

    /// The overlay went away mid-drag (Esc, a desktop switch): the box goes
    /// back to where it was.
    pub(super) fn desk_drop_grab(&mut self) {
        if let Some(g) = self.desk.grab.take() {
            self.layout.set_region(desk::REGION, g.start);
            self.desk_publish();
        }
        if let Some(z) = self.desk.sizing.take() {
            self.layout.set_region(desk::REGION, z.start);
            self.desk_relayout();
            self.desk_publish();
        }
    }

    /// The edges being dragged, for the pointer's shape.
    pub(super) fn desk_sizing_edges(&self) -> Option<u8> {
        self.desk.sizing.as_ref().map(|z| z.edges)
    }

    /// The desktop box's edge or corner under `p` (`EDGE_*` bits), as for a
    /// window: a band either side of the frame. Nothing where a window is.
    pub(super) fn desk_edge_at(&mut self, p: (f64, f64)) -> u8 {
        if !self.desk_on() || !self.shown || self.zoom >= 0.95 || self.hit(p).is_some() {
            return 0;
        }
        let r = self.desk_region();
        let z = self.zoom;
        let (l, t) = ((r[0] - self.cam_x) * z, (r[1] - self.cam_y) * z);
        let (rr, b) = (l + r[2] * z, t + r[3] * z);
        if p.0 < l - GRIP || p.0 > rr + GRIP || p.1 < t - GRIP || p.1 > b + GRIP || rr - l < 4.0 * GRIP || b - t < 4.0 * GRIP {
            return 0;
        }
        let side = |v: f64, a: f64, b: f64| {
            if (v - a).abs() <= GRIP {
                1
            } else if (v - b).abs() <= GRIP {
                2
            } else {
                0
            }
        };
        let (h_edge, v_edge) = (side(p.0, l, rr), side(p.1, t, b));
        if h_edge == 0 && v_edge == 0 {
            return 0;
        }
        // On a side, near enough a corner grabs the corner.
        let horiz = if h_edge != 0 { h_edge } else if p.0 - l <= CORNER { 1 } else if rr - p.0 <= CORNER { 2 } else { 0 };
        let vert = if v_edge != 0 { v_edge } else if p.1 - t <= CORNER { 1 } else if b - p.1 <= CORNER { 2 } else { 0 };
        [0, EDGE_L, EDGE_R][horiz] | [0, EDGE_T, EDGE_B][vert]
    }

    /// Lays the files out on the box's grid again (after it was resized):
    /// each keeps its cell if that's still on the grid.
    fn desk_relayout(&mut self) {
        let grid = self.desk_grid();
        let keys: Vec<String> = self.desk.items.iter().map(|i| i.key.clone()).collect();
        let saved: HashMap<String, Cell> = self.desk.items.iter().map(|i| (i.key.clone(), i.cell)).collect();
        let cells = desk::arrange(&keys, &saved, &grid);
        let store = self.desk.store.get_or_insert_with(desk::Store::load);
        for (it, cell) in self.desk.items.iter_mut().zip(cells) {
            it.cell = cell;
            store.cells.insert(it.key.clone(), cell);
        }
        store.save();
    }

    /// A press on the desktop box's title bar (drawn above it on the
    /// overview) starts dragging the whole box.
    fn desk_grab_start(&mut self, p: (f64, f64)) -> bool {
        if !self.desk_on() || !self.shown || self.zoom >= 0.95 {
            return false;
        }
        let r = self.desk_region();
        let (wx, wy) = (self.cam_x + p.0 / self.zoom, self.cam_y + p.1 / self.zoom);
        let bar = desk::BAR_H * self.scale_at(p) / self.zoom;
        if wx < r[0] || wx > r[0] + r[2] || wy < r[1] - bar || wy > r[1] {
            return false;
        }
        self.desk.grab = Some(Grab { from: p, off: (wx - r[0], wy - r[1]), start: r, moved: false, guides: Vec::new() });
        true
    }

    /// The pointer moved with the button down: true while a press on a file
    /// (or the title bar) is being handled here.
    pub(super) fn desk_move(&mut self, p: (f64, f64)) -> bool {
        if let Some((e, start, from, moved)) = self.desk.sizing.as_ref().map(|z| (z.edges, z.start, z.from, z.moved)) {
            if !moved && (p.0 - from.0).abs() + (p.1 - from.1).abs() < DRAG_SLOP {
                return true;
            }
            let z = self.zoom;
            let (dx, dy) = ((p.0 - from.0) / z, (p.1 - from.1) / z);
            // Never smaller than two cells each way (or the files won't fit).
            let s = self.scale();
            let min = ((2.0 * desk::CELL_W + 2.0 * desk::MARGIN) * s, (2.0 * desk::CELL_H + 2.0 * desk::MARGIN) * s);
            let (mut x, mut y, mut w, mut h) = (start[0], start[1], start[2], start[3]);
            if e & EDGE_L != 0 {
                w = (start[2] - dx).max(min.0);
                x = start[0] + start[2] - w;
            } else if e & EDGE_R != 0 {
                w = (start[2] + dx).max(min.0);
            }
            if e & EDGE_T != 0 {
                h = (start[3] - dy).max(min.1);
                y = start[1] + start[3] - h;
            } else if e & EDGE_B != 0 {
                h = (start[3] + dy).max(min.1);
            }
            let r = [x.round(), y.round(), w.round(), h.round()];
            // Room for every file, or it doesn't get smaller.
            let grid = desk::Grid::new(r, (desk::CELL_W * s, desk::CELL_H * s), desk::MARGIN * s);
            if (grid.cols as usize) * (grid.rows as usize) >= self.desk.items.len() {
                self.layout.set_region(desk::REGION, r);
            }
            if let Some(z) = self.desk.sizing.as_mut() {
                z.moved = true;
            }
            self.desk_publish();
            self.dirty = true;
            self.queue_view();
            return true;
        }
        if let Some((off, base, from, moved)) = self.desk.grab.as_ref().map(|g| (g.off, g.start, g.from, g.moved)) {
            // A click's jitter isn't a drag.
            if !moved && (p.0 - from.0).abs() + (p.1 - from.1).abs() < DRAG_SLOP {
                return true;
            }
            let (wx, wy) = (self.cam_x + p.0 / self.zoom, self.cam_y + p.1 / self.zoom);
            let mut r = (wx - off.0, wy - off.1, base[2], base[3]);
            // Like a window: lines up with the others around it (not with
            // Alt held).
            let free = unsafe { GetKeyState(VK_MENU.0 as i32) } < 0;
            let mut guides = Vec::new();
            if self.cfg().window_snap && !free {
                let others: Vec<snap::Rect> = self.wins.iter().map(|w| w.vis()).collect();
                let ((nx, ny), g) = snap::align(r, &others, self.cfg().gap, SNAP_REACH / self.zoom);
                (r.0, r.1, guides) = (r.0 + nx, r.1 + ny, g);
            }
            let r = [r.0.round(), r.1.round(), r.2, r.3];
            self.layout.set_region(desk::REGION, r);
            if let Some(g) = self.desk.grab.as_mut() {
                g.moved = true;
                g.guides = guides;
            }
            self.desk_publish();
            self.dirty = true;
            self.queue_view();
            return true;
        }
        let zoom = self.zoom;
        let Some(press) = self.desk.press.as_mut() else { return false };
        press.moved = (p.0 - press.from.0).abs() + (p.1 - press.from.1).abs();
        if press.moved < DRAG_SLOP {
            return true;
        }
        press.drag = ((p.0 - press.from.0) / zoom, (p.1 - press.from.1) / zoom);
        // At 1:1, dragged over an app's window: hand the files to it.
        if !self.shown && self.over_app() {
            let paths = self.desk_selected();
            self.desk.press = None;
            self.desk.clicked = None;
            desk::defer(Op::DragOut(paths));
        }
        self.desk_publish();
        true
    }

    /// Whether the pointer is over a window that isn't Apeiron's.
    fn over_app(&self) -> bool {
        let (x, y) = cursor();
        unsafe {
            let h = WindowFromPoint(POINT { x: x as i32, y: y as i32 });
            let root = GetAncestor(h, GA_ROOT);
            if root.0.is_null() || self.displays.iter().any(|d| root == d.bg || root == d.overlay) {
                return false;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(root, Some(&mut pid));
            pid != std::process::id()
        }
    }

    /// The button came up: true if it ends a press on a file.
    pub(super) fn desk_up(&mut self) -> bool {
        if let Some(z) = self.desk.sizing.take() {
            // Grown over windows: nothing pushes them, so it goes back.
            let r = self.desk_region();
            if z.moved && self.desk_clear_of_windows(r).is_some() {
                self.layout.set_region(desk::REGION, z.start);
            }
            self.desk_relayout();
            self.layout.save();
            self.desk_publish();
            self.dirty = true;
            self.queue_view();
            return true;
        }
        if let Some(g) = self.desk.grab.take() {
            // Dropped on windows: nothing pushes the box, so it goes back.
            let r = self.desk_region();
            if self.desk_clear_of_windows(r).is_some() {
                self.layout.set_region(desk::REGION, g.start);
            }
            self.layout.save();
            self.desk_publish();
            self.dirty = true;
            self.queue_view();
            // Just a click on the bar: go to the desktop, as a click on a
            // window goes to it.
            if !g.moved {
                self.desk_fly();
            }
            return true;
        }
        let Some(press) = self.desk.press.take() else { return false };
        if press.moved >= DRAG_SLOP {
            let grid = self.desk_grid();
            let cells: Vec<Cell> = self.desk.items.iter().map(|i| i.cell).collect();
            let moving: Vec<usize> = (0..self.desk.items.len()).filter(|&i| self.desk.items[i].selected).collect();
            let landed = desk::drop_cells(&grid, &cells, &moving, press.drag);
            let store = self.desk.store.get_or_insert_with(desk::Store::load);
            for (it, cell) in self.desk.items.iter_mut().zip(landed) {
                it.cell = cell;
                store.cells.insert(it.key.clone(), cell);
            }
            store.save();
            self.desk.clicked = None;
        } else if press.was_alone {
            self.desk.rename_armed = Some(press.key);
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_DESK_RENAME, GetDoubleClickTime(), None);
            }
        }
        self.desk_publish();
        true
    }

    /// The slow second click's wait is over: rename, unless it became a
    /// double click or something else happened meanwhile.
    pub(super) fn desk_rename_timer(&mut self) {
        self.stop_timer(TIMER_DESK_RENAME);
        let Some(key) = self.desk.rename_armed.take() else { return };
        if self.desk.press.is_none() {
            self.desk_start_rename(&key);
        }
    }

    /// Right click: the shell's own menu for a file under `p`. True if there
    /// was one.
    pub(super) fn desk_context(&mut self, p: (f64, f64)) -> bool {
        self.desk_end_rename(true);
        let Some(i) = self.desk_hit(p) else { return false };
        if !self.desk.items[i].selected {
            self.desk.items.iter_mut().for_each(|i| i.selected = false);
            self.desk.items[i].selected = true;
        }
        self.desk.press = None;
        self.desk_publish();
        let (x, y) = cursor();
        desk::defer(Op::Menu(self.desk_selected(), (x as i32, y as i32)));
        true
    }

    /// A key typed while the engine's window has the keyboard (a file was
    /// clicked). True if it was for the desktop.
    pub fn desk_key(&mut self, vk: u16) -> bool {
        if !self.desk_on() || self.desk.renaming.is_some() {
            return false;
        }
        let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let sel = self.desk_selected();
        match VIRTUAL_KEY(vk) {
            VK_F2 => {
                if let Some(it) = self.desk.items.iter().find(|i| i.selected) {
                    let key = it.key.clone();
                    self.desk_start_rename(&key);
                }
            }
            VK_DELETE if !sel.is_empty() => desk::defer(Op::Delete(sel, held(VK_SHIFT))),
            VK_RETURN if !sel.is_empty() => desk::defer(Op::Open(sel)),
            VK_ESCAPE => self.desk_clear_selection(),
            VK_A if held(VK_CONTROL) => {
                self.desk.items.iter_mut().for_each(|i| i.selected = true);
                self.desk_publish();
            }
            VK_C if held(VK_CONTROL) && !sel.is_empty() => desk::defer(Op::Copy(sel, false)),
            VK_X if held(VK_CONTROL) && !sel.is_empty() => desk::defer(Op::Copy(sel, true)),
            _ => return false,
        }
        true
    }

    // ---- renaming ---------------------------------------------------------------

    fn desk_start_rename(&mut self, key: &str) {
        let Some(i) = self.desk.items.iter().position(|it| it.key == key) else { return };
        let grid = self.desk_grid();
        let (x, y) = grid.pos(self.desk.items[i].cell);
        let s = self.scale();
        let z = self.zoom;
        // The label sits under the icon; the box covers it, a little wider.
        let top = y + (6.0 + desk::ICON + 4.0) * s;
        let sx = |cx: f64| ((cx - self.cam_x) * z) as i32;
        let sy = |cy: f64| ((cy - self.cam_y) * z) as i32;
        let pad = grid.cell.0 * 0.15;
        let font = (12.0 * s * z).round() as i32;
        let r = RECT { left: sx(x - pad), top: sy(top), right: sx(x + grid.cell.0 + pad), bottom: sy(top) + font * 2 };
        self.select_only(i);
        if desk::start_edit(self.hwnd, crate::engine::WM_APP_DESK_RENAME, r, &self.desk.items[i].name, font) {
            self.desk.renaming = Some(key.to_string());
            self.desk_publish();
        }
    }

    fn select_only(&mut self, i: usize) {
        for (k, it) in self.desk.items.iter_mut().enumerate() {
            it.selected = k == i;
        }
    }

    /// The edit box was closed: Enter or clicking away (`commit`), or Esc.
    pub fn desk_rename_done(&mut self, commit: bool) {
        self.desk_end_rename(commit);
    }

    fn desk_end_rename(&mut self, commit: bool) {
        let Some(key) = self.desk.renaming.take() else { return };
        let typed = desk::edit_text();
        desk::end_edit();
        if let (true, Some(typed), Some(i)) = (commit, typed, self.desk.items.iter().position(|it| it.key == key)) {
            let it = &self.desk.items[i];
            if let Some(to) = desk::rename(&it.path, &it.name, &typed) {
                // Same cell under the new name.
                let new_key = desk::key(&to);
                let cell = it.cell;
                let store = self.desk.store.get_or_insert_with(desk::Store::load);
                store.cells.remove(&key);
                store.cells.insert(new_key.clone(), cell);
                store.save();
                let it = &mut self.desk.items[i];
                (it.path, it.key) = (to, new_key);
                it.name = typed.trim().to_string();
            }
        }
        self.desk_publish();
    }

    /// A shell call finished (see `desk::run_pending`).
    pub fn desk_outcome(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Rename(path) => {
                let key = desk::key(&path);
                self.desk_start_rename(&key);
            }
            // Moved out, or nowhere: either way, as things are on disk now.
            Outcome::Dropped => self.desk_rescan(),
        }
    }

    // ---- Show Desktop -----------------------------------------------------------

    /// Flies to the desktop region at 1:1; again (still there) flies back to
    /// where it came from. Without the canvas it's Windows' own Win+D.
    pub fn show_desktop(&mut self) {
        let cfg = self.cfg();
        if !cfg.canvas || self.paused || !self.attached {
            wins::send_keys(&[VK_LWIN], VK_D);
            return;
        }
        let [x, y, w, h] = self.desk_region();
        let (tx, ty) = self.centre_on((x, y, w, h));
        let heading = self.anim.as_ref().map_or((self.cam_x, self.cam_y, self.zoom), |a| a.to);
        // There already: at 1:1 with the desktop wholly on a display (it
        // flies to the display under the pointer, which may since be another).
        let flown = (heading.0 - tx).abs() < 2.0 && (heading.1 - ty).abs() < 2.0;
        let there =
            (heading.2 - 1.0).abs() < 1e-3 && (flown || self.within_a_display((x - heading.0, y - heading.1, w, h)));
        if there {
            let Some(back) = self.desk.back.take() else { return };
            if !self.shown {
                self.begin();
            }
            let (bx, by, bz) = back.cam;
            // Still on the canvas (it may have closed meanwhile).
            let entered = back.entered.filter(|h| self.index(h.0 as isize).is_some());
            if back.overview {
                self.animate_to(bx, by, bz, false, None);
                if !self.overview {
                    self.enter_overview();
                }
                // `begin` and the flight here moved these to the desktop.
                self.origin = back.origin;
                self.entered = entered;
            } else {
                self.animate_to(bx, by, 1.0, true, entered);
            }
            return;
        }
        let overview = self.overview;
        if !self.shown {
            self.begin();
        }
        if !self.shown {
            return;
        }
        // After `begin`: from 1:1 these are where the camera and keyboard are
        // now; from the overview, where it was opened.
        self.desk.back = Some(Back { cam: heading, overview, origin: self.origin, entered: self.entered });
        self.search = None;
        self.minimized.clear();
        self.selected.clear();
        self.animate_to(tx, ty, 1.0, true, None);
    }

    /// Win+Tab or Win+D in takeover mode (`keys::TAKEOVER_*`).
    pub fn takeover_key(&mut self, which: usize) {
        match which {
            keys::TAKEOVER_TAB => self.toggle_overview(),
            keys::TAKEOVER_D => self.show_desktop(),
            _ => {}
        }
    }

    // ---- what changes outside Apeiron -------------------------------------------------

    /// Hides Explorer's desktop icons while ours are up, and applies
    /// takeover mode, as the settings and pause say. Everything changed is
    /// recorded first (see `crate::takeover`).
    pub(super) fn sync_system(&mut self) {
        let cfg = self.cfg();
        let live = self.attached && !self.quitting && !self.paused && cfg.canvas;
        let want = (live && cfg.desktop_on_canvas, live && cfg.takeover);
        keys::set_takeover(want.1);
        if self.desk.applied != Some(want) {
            self.desk.applied = Some(want);
            crate::takeover::apply(want.0, want.1);
            // Showing or hiding the files follows the same switch.
            self.desk_rescan();
        }
    }

    /// Pause from the tray: every window back on screen at 1:1 where the
    /// canvas has it, the overlay down, nothing left out of reach, and the
    /// system as it was.
    pub(super) fn all_back_on_screen(&mut self) -> usize {
        // Picture in picture tiles go first: their windows back at their
        // spots, placed with the rest.
        self.release_pips();
        if self.shown {
            self.cancel_anim();
            self.drag = None;
            if self.overview || self.search.is_some() {
                (self.cam_x, self.cam_y) = self.origin;
            }
            self.commit(None);
        }
        let mut n = 0;
        for w in &self.wins {
            let Some(r) = w.placed.or_else(|| wins::window_rect(w.hwnd)) else { continue };
            if !wins::reachable(w.hwnd, &r) {
                wins::send_home(w.hwnd, n, false);
                n += 1;
            }
        }
        n
    }
}
