//! The view behind both fullscreen windows: the backdrop (wallpaper or dot
//! grid), plus (on the overlay) labels, the hover ring and search, and (on
//! the desktop) the minimap; over the overlay it has a window of its own.
//!
//! The overlay forwards mouse and wheel input to the engine as `Command`s in
//! physical pixels.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::*;

use super::{backdrop, labels, minimap, search, theme};
use crate::shared::{EDGE_B, EDGE_L, EDGE_R, EDGE_T, Command, EngineHandle, Monitor, Shared, Snapshot, WinInfo};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Topmost, shown while the canvas is in motion or being browsed.
    Overlay,
    /// The desktop: always there, under every app.
    Background,
}

pub struct CanvasView {
    shared: Shared,
    engine: EngineHandle,
    role: Role,
    pub hwnd: isize,
    mon: Rc<Cell<Monitor>>,
    index: Rc<Cell<usize>>,
    pub focus: FocusHandle,
    /// The engine has been told the left button went down on the canvas and
    /// hasn't heard it come up yet.
    pressed: Rc<Cell<bool>>,
    /// The same for the middle button (panning).
    middle: Rc<Cell<bool>>,
    /// The same for the left button on the background (desktop files).
    left: Rc<Cell<bool>>,
    /// The wallpaper last painted, freed from the atlas once replaced.
    wallpaper: Option<Arc<crate::wallpaper::Wallpaper>>,
}

impl CanvasView {
    pub fn new(
        shared: Shared,
        engine: EngineHandle,
        role: Role,
        mon: Rc<Cell<Monitor>>,
        index: Rc<Cell<usize>>,
        cx: &mut Context<Self>,
    ) -> Self {
        CanvasView {
            shared,
            engine,
            role,
            hwnd: 0,
            mon,
            index,
            focus: cx.focus_handle(),
            pressed: Rc::new(Cell::new(false)),
            middle: Rc::new(Cell::new(false)),
            left: Rc::new(Cell::new(false)),
            wallpaper: None,
        }
    }
}

/// Where a window's rectangle falls on `mon`, in logical pixels.
pub fn win_bounds(snap: &Snapshot, w: &WinInfo, mon: Monitor, scale: f32) -> Bounds<Pixels> {
    let z = snap.zoom;
    let s = scale as f64;
    Bounds::new(
        point(
            px((((w.x - snap.cam_x) * z - mon.x as f64) / s) as f32),
            px((((w.y - snap.cam_y) * z - mon.y as f64) / s) as f32),
        ),
        size(px((w.w * z / s) as f32), px((w.h * z / s) as f32)),
    )
}

fn phys(p: Point<Pixels>, scale: f32, origin: (f64, f64)) -> (f64, f64) {
    (f32::from(p.x) as f64 * scale as f64 + origin.0, f32::from(p.y) as f64 * scale as f64 + origin.1)
}

/// A wheel event in a window whose top-left is at `origin` on screen.
pub(super) fn wheel_command(ev: &ScrollWheelEvent, scale: f32, origin: (f64, f64)) -> Command {
    // A mouse-wheel notch is 3 lines of 20 px = 60 px of pan.
    let d = ev.delta.pixel_delta(px(20.0));
    let precise = ev.delta.precise();
    let k = if precise { scale as f64 } else { 1.0 };
    let (x, y) = phys(ev.position, scale, origin);
    Command::Wheel {
        dx: f32::from(d.x) as f64 * k,
        dy: f32::from(d.y) as f64 * k,
        pinch: ev.modifiers.control,
        mouse: !precise,
        shift: ev.modifiers.shift,
        x,
        y,
    }
}

impl Render for CanvasView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let scale = window.scale_factor();
        let mon = self.mon.get();
        let origin = (mon.x as f64, mon.y as f64);
        let idx = self.index.get();
        let settings = self.shared.settings();
        // Taken before reading, so a publish from here on asks for a new frame.
        self.shared.redraw_taken();
        self.shared.frame_drawn();
        // A cheap clone; the engine can publish again while this frame builds.
        let snap = self.shared.snap();
        crate::wallpaper::follow(crate::wallpaper::Source::of(&settings));
        self.forget_old_wallpaper(window);
        let live: Vec<&WinInfo> =
            snap.windows.iter().chain(&snap.minimized).chain(&snap.away).chain(snap.tabs.iter().flat_map(|t| &t.tabs)).collect();
        crate::icons::prune(&live);
        crate::icons::free_gone(self.hwnd, window);

        let mut root = div()
            .size_full()
            .relative()
            .bg(theme::color(theme::BG))
            .child(backdrop::element(&snap, &settings, mon, scale))
            // The desktop's files lie on the canvas floor, under everything else.
            .children(super::desk::render(&snap, mon, scale));

        // On the desktop too: a mouse wheel zooms out into the canvas, a
        // touchpad scroll pans it.
        let engine = self.engine.clone();
        root = root.on_scroll_wheel(move |ev: &ScrollWheelEvent, _, _| {
            engine.send(wheel_command(ev, scale, origin));
        });
        // Middle drag pans, wherever it starts.
        let (pan, pan_move, middle_down, middle_move) =
            (self.engine.clone(), self.engine.clone(), self.middle.clone(), self.middle.clone());
        root = root
            .on_mouse_down(MouseButton::Middle, move |ev: &MouseDownEvent, _, _| {
                let (x, y) = phys(ev.position, scale, origin);
                middle_down.set(true);
                pan.send(Command::PanStart { x, y });
            })
            .child(middle_listener(self.middle.clone(), self.engine.clone()));
        if self.role == Role::Background {
            // The overlay sends every move itself.
            root = root.on_mouse_move(move |ev: &MouseMoveEvent, _, _| {
                if middle_move.get() {
                    let (x, y) = phys(ev.position, scale, origin);
                    pan_move.send(Command::MouseMove { x, y });
                }
            });
            // A press on the desktop: a desktop file (select, drag, open),
            // or empty canvas (a double click is the overview).
            let (press, left_down, left_move, dragged) =
                (self.engine.clone(), self.left.clone(), self.left.clone(), self.engine.clone());
            if snap.menu.is_none() {
                root = root.on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, _| {
                    let (x, y) = phys(ev.position, scale, origin);
                    left_down.set(true);
                    let additive = ev.modifiers.control || ev.modifiers.shift;
                    press.send(Command::DeskPress { x, y, additive, clicks: ev.click_count });
                });
            }
            root = root
                .on_mouse_move(move |ev: &MouseMoveEvent, _, _| {
                    if !left_move.get() {
                        return;
                    }
                    // The button came up somewhere we didn't hear about
                    // (a drag into an app takes the mouse).
                    if !ev.dragging() {
                        left_move.set(false);
                        dragged.send(Command::MouseUp);
                        return;
                    }
                    let (x, y) = phys(ev.position, scale, origin);
                    dragged.send(Command::MouseMove { x, y });
                })
                .child(release_listener(self.left.clone(), self.engine.clone()));
        }

        if self.role == Role::Overlay {
            let (down, moved, keys) = (self.engine.clone(), self.engine.clone(), self.engine.clone());
            let (pressed_down, pressed_move) = (self.pressed.clone(), self.pressed.clone());
            root = root
                .track_focus(&self.focus)
                .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, _| {
                    let (x, y) = phys(ev.position, scale, origin);
                    pressed_down.set(true);
                    let additive = ev.modifiers.control || ev.modifiers.shift;
                    down.send(Command::MouseDown { x, y, additive });
                })
                .on_mouse_move(move |ev: &MouseMoveEvent, _, _| {
                    // The button came up somewhere we didn't hear about.
                    if pressed_move.get() && !ev.dragging() {
                        pressed_move.set(false);
                        moved.send(Command::MouseUp);
                    }
                    let (x, y) = phys(ev.position, scale, origin);
                    moved.send(Command::MouseMove { x, y });
                })
                .on_key_down(move |ev: &KeyDownEvent, _, cx| search::on_key(ev, &keys, cx))
                .child(release_listener(self.pressed.clone(), self.engine.clone()));
            if settings.show_labels {
                root = root.children(labels::render(&snap, &settings, &self.engine, mon, scale));
            }
            root = root.children(labels::away(&snap, &self.engine, mon, scale));
            root = root.children(labels::sticks(&snap, mon, scale));
            root = root.children(labels::selection(&snap, mon, scale));
            root = root.children(labels::tab_drop(&snap, mon, scale));
            root = root.children(labels::tab_dragging(&snap, mon, scale));
            root = root.children(labels::hover(&snap, mon, scale));
            root = root.children(labels::marquee(&snap, mon, scale));
            root = root.children(labels::guides(&snap, mon, scale));
            root = root.children(labels::resize_preview(&snap, mon, scale));
            root = root.children(search::render(&snap, mon, idx == snap.search_monitor, &self.engine, scale));
        }
        // Right click, on the overlay or the desktop itself: what can be done here.
        let menu = self.engine.clone();
        root = root.on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, _| {
            let (x, y) = phys(ev.position, scale, origin);
            menu.send(Command::ContextMenu { x, y });
        });
        if self.role == Role::Background && snap.menu.is_some() {
            // A click on the desktop closes the menu.
            let close = self.engine.clone();
            root = root.on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, _| {
                let (x, y) = phys(ev.position, scale, origin);
                close.send(Command::MouseDown { x, y, additive: false });
            });
        }
        if self.role == Role::Overlay {
            // Corners are drawn by the overlay itself: GPUI shows an arrow.
            let e = snap.resize_edge;
            super::set_diag_cursor(match e {
                _ if e == EDGE_L | EDGE_T || e == EDGE_R | EDGE_B => super::DIAG_NWSE,
                _ if e == EDGE_R | EDGE_T || e == EDGE_L | EDGE_B => super::DIAG_NESW,
                _ => 0,
            });
            root = root.cursor(match e {
                0 => CursorStyle::Arrow,
                e if e & (EDGE_L | EDGE_R) != 0 && e & (EDGE_T | EDGE_B) == 0 => CursorStyle::ResizeLeftRight,
                e if e & (EDGE_L | EDGE_R) == 0 => CursorStyle::ResizeUpDown,
                _ => CursorStyle::Arrow,
            });
        }
        // Tab strips on the overlay while moving or browsing; while idle
        // they have windows of their own (see `strips`).
        if self.role == Role::Overlay {
            root = root.children(labels::tabs(&snap, &self.engine, mon, scale));
        }
        if settings.show_minimap && self.role == Role::Background && idx == 0 {
            root = root.children(minimap::render(&snap, &settings, &self.engine, scale));
        }
        root
    }
}

impl CanvasView {
    /// Frees the previous wallpaper's atlas space after the user picks a new one.
    fn forget_old_wallpaper(&mut self, window: &mut Window) {
        let now = crate::wallpaper::current();
        let same = match (&self.wallpaper, &now) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            if let Some(old) = self.wallpaper.take() {
                for quad in old.quads.iter().chain(&old.blurred) {
                    let _ = window.drop_image(quad.clone());
                }
            }
            self.wallpaper = now;
        }
    }
}

/// Sends `MouseUp` when the middle button comes up anywhere after a pan
/// started here.
fn middle_listener(middle: Rc<Cell<bool>>, engine: EngineHandle) -> impl IntoElement {
    canvas(|_, _, _| (), move |_, _, window, _| {
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, _| {
            if phase == DispatchPhase::Bubble && ev.button == MouseButton::Middle && middle.get() {
                middle.set(false);
                engine.send(Command::MouseUp);
            }
        });
    })
    .absolute()
    .size_full()
}

/// Sends `MouseUp` wherever the button is released: the overlay's own
/// handler misses releases over the search panel (it occludes the canvas)
/// and outside the window.
fn release_listener(pressed: Rc<Cell<bool>>, engine: EngineHandle) -> impl IntoElement {
    canvas(|_, _, _| (), move |_, _, window, _| {
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, _| {
            if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left && pressed.get() {
                pressed.set(false);
                engine.send(Command::MouseUp);
            }
        });
    })
    .absolute()
    .size_full()
}
