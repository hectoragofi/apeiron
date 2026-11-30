//! The title and buttons of a picture-in-picture tile, over the top of the
//! tile under the mouse. The tile (a DWM thumbnail in a window of the
//! engine's) covers anything drawn in it, so this is a small window of its
//! own laid over it. It never takes the mouse: every click goes to the tile
//! underneath, and the engine says which button the cursor is on
//! (`Snapshot::pip_hover`), drawn lit here.

use gpui::*;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, RGN_AND};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::motion::{fade, FAST};
use super::theme;
use crate::shared::{Shared, Snapshot, PIP_BACK, PIP_CLOSE};

/// The bar across the top of a tile and its round buttons, logical px. The
/// engine hit-tests the same layout.
pub const BAR_H: f32 = 36.;
pub const BUTTON: f32 = 24.;
/// From the tile's left and right edges.
pub const BUTTON_INSET: f32 = 8.;
/// The tile's own corners (Windows 11 rounds small windows this much).
const RADIUS: f64 = 8.;
const ICONS: &str = "Segoe Fluent Icons";
const SHADE: u32 = 0x0000006b;
const KNOB: u32 = 0xffffff24;
const KNOB_LIT: u32 = 0xffffff4d;

pub struct PipBarView {
    shared: Shared,
}

fn button(icon: &'static str, lit: bool) -> Div {
    div()
        .size(px(BUTTON))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::color_a(if lit { KNOB_LIT } else { KNOB }))
        .font_family(ICONS)
        .text_size(px(10.))
        .text_color(theme::color(0xffffff))
        .child(icon)
}

impl Render for PipBarView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.shared.snap();
        let root = div().size_full();
        let Some((id, part)) = snap.pip_hover else { return root };
        let Some(p) = snap.pips.iter().find(|p| p.info.id == id) else { return root };
        let title = if p.info.title.is_empty() { p.info.exe.clone() } else { p.info.title.clone() };
        let bar = div()
            .size_full()
            .bg(theme::color_a(SHADE))
            .flex()
            .items_center()
            .px(px(BUTTON_INSET))
            .gap(px(8.))
            .child(button("\u{E8A7}", part == PIP_BACK))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(theme::color(0xffffff))
                    .child(div().min_w_0().truncate().child(SharedString::from(title))),
            )
            .child(button("\u{E8BB}", part == PIP_CLOSE));
        root.child(fade(bar, ("pip-bar", id as u64), FAST, 1.))
    }
}

pub struct PipBar {
    pub handle: WindowHandle<PipBarView>,
    pub hwnd: isize,
    /// Rect it was put at (this thread's coordinates) while the overlay
    /// was or wasn't up: the overlay coming re-stacks the tiles over it.
    placed: Option<((i32, i32, i32, i32), bool)>,
    shown: bool,
}

/// Whether a bar is wanted: the mouse rests on a tile.
pub fn wanted(snap: &Snapshot) -> bool {
    bar_for(snap).is_some()
}

fn bar_for(snap: &Snapshot) -> Option<(f64, f64, f64, f64)> {
    let (id, _) = snap.pip_hover?;
    let p = snap.pips.iter().find(|p| p.info.id == id && p.resting)?;
    Some(p.tile)
}

pub fn open(cx: &mut App, shared: &Shared) -> Option<PipBar> {
    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(320.), px(BAR_H)));
    let shared = shared.clone();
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
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            },
            move |_, cx| cx.new(|_| PipBarView { shared }),
        )
        .map_err(|e| log!("couldn't open the picture in picture bar: {e}"))
        .ok()?;
    let hwnd = handle
        .update(cx, |_, window, cx| {
            window.on_window_should_close(cx, |_, _| false);
            super::hwnd_of(window)
        })
        .ok()??;
    let h = HWND(hwnd as *mut _);
    super::strips::restyle(h);
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        // Over its tile, and never in the way of the mouse.
        SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | WS_EX_TOPMOST.0 | WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) as isize);
        let _ = SetLayeredWindowAttributes(h, Default::default(), 255, LWA_ALPHA);
    }
    Some(PipBar { handle, hwnd, placed: None, shown: false })
}

impl PipBar {
    /// Shows it over the top of the tile under the mouse, or hides it.
    /// Returns whether it's up. Runs outside any GPUI update.
    pub fn place(&mut self, snap: &Snapshot) -> bool {
        let hwnd = HWND(self.hwnd as *mut _);
        let Some((x, y, w, _)) = bar_for(snap) else {
            if self.shown {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                self.shown = false;
            }
            return false;
        };
        // This thread may see DPI-scaled coordinates; the engine's are physical.
        let k = super::screen_size().0 as f64 / snap.screen_w.max(1.0);
        // Sized for the display the tile is on, as the engine hit-tests it.
        let on = snap.monitors.iter().find(|m| m.contains((x + w / 2.0, y)));
        let s = on.map_or(super::primary_dpi() as f64 / 96.0, |m| m.scale) * k;
        let rect = ((x * k).round() as i32, (y * k).round() as i32, (w * k).round() as i32, (BAR_H as f64 * s).round() as i32);
        let want = (rect, snap.overlay_visible);
        unsafe {
            if self.placed != Some(want) || !self.shown {
                let (l, t) = super::place(hwnd, HWND_TOPMOST, rect.0, rect.1, rect.2, rect.3);
                let r = (RADIUS * s).round() as i32;
                // Rounded at the top like the tile, square below.
                let rgn = CreateRoundRectRgn(l, t, l + rect.2 + 1, t + rect.3 + 2 * r + 1, 2 * r, 2 * r);
                let cut = CreateRectRgn(l, t, l + rect.2, t + rect.3);
                let _ = CombineRgn(Some(rgn), Some(rgn), Some(cut), RGN_AND);
                let _ = DeleteObject(cut.into());
                let _ = SetWindowRgn(hwnd, Some(rgn), true);
                self.placed = Some(want);
            }
            if !self.shown {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
        true
    }
}
