//! The desktop's files, drawn on the canvas floor (see `crate::desk`): an
//! icon and a name per file, on the grid the engine lays out. Drawn by the
//! background and the overlay alike, under every window (on the overlay the
//! DWM thumbnails cover whatever GPUI draws).

use std::collections::HashSet;

use gpui::*;

use super::theme;
use crate::desk::{self, ItemView, View};
use crate::icons;
use crate::shared::{Monitor, Snapshot};

/// Below this on-screen icon size (logical px) only icons are drawn, and
/// below `MIN_ICON` nothing.
const MIN_LABELLED: f64 = 14.0;
const MIN_ICON: f64 = 3.0;
/// Selected files: a soft square behind the icon, the name on the accent.
const SELECTED_BG: u32 = 0xffffff30;
const SHADOW: u32 = 0x000000a0;
/// The desktop region's outline while zoomed out.
const OUTLINE: u32 = 0xffffff22;

/// Drawn into one display's window, `mon`.
pub fn render(snap: &Snapshot, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    let view = desk::view();
    let mut out = Vec::new();
    let Some(region) = view.region else { return out };
    // Canvas pixels to logical screen pixels, and the engine's own scale
    // (canvas pixels per logical pixel at zoom 1).
    let k = snap.zoom / scale as f64;
    let s = view.cell.0 / desk::CELL_W;
    let (sw, sh) = (mon.w as f64 / scale as f64, mon.h as f64 / scale as f64);
    let (mx, my) = (mon.x as f64 / scale as f64, mon.y as f64 / scale as f64);
    let to = |x: f64, y: f64| ((x - snap.cam_x) * k - mx, (y - snap.cam_y) * k - my);

    if snap.overlay_visible && snap.zoom < 0.95 {
        out.push(outline(region, to, k, s));
    }
    let icon = view.icon * k;
    if icon < MIN_ICON {
        return out;
    }
    let live: HashSet<&str> = view.items.iter().map(|i| i.path.as_str()).collect();
    icons::prune_files(&live);
    // Dragged ones last, so they pass over the others.
    let (moving, resting): (Vec<&ItemView>, Vec<&ItemView>) =
        view.items.iter().partition(|i| i.selected && view.drag != (0.0, 0.0));
    for it in resting.into_iter().chain(moving) {
        let (dx, dy) = if it.selected { view.drag } else { (0.0, 0.0) };
        let (x, y) = to(it.x + dx, it.y + dy);
        let (w, h) = (view.cell.0 * k, view.cell.1 * k);
        if x > sw || y > sh || x + w < 0.0 || y + h < 0.0 {
            continue;
        }
        out.extend(item(&view, it, (x, y), (w, h), icon, s * k));
    }
    out
}

/// One file: icon (on a soft square when selected) and its name below.
/// `u` is one logical pixel of the desktop at the current zoom.
fn item(view: &View, it: &ItemView, (x, y): (f64, f64), (w, _h): (f64, f64), icon: f64, u: f64) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let (ix, iy) = (x + (w - icon) / 2.0, y + 6.0 * u);
    let dragging = it.selected && view.drag != (0.0, 0.0);
    if it.selected {
        let pad = 4.0 * u;
        out.push(
            div()
                .absolute()
                .left(px((ix - pad) as f32))
                .top(px((iy - pad) as f32))
                .size(px((icon + 2.0 * pad) as f32))
                .rounded(px((6.0 * u) as f32))
                .bg(theme::color_a(SELECTED_BG))
                .into_any_element(),
        );
    }
    let picture = match icons::file_icon_for(&it.path) {
        Some(image) => img(image).size_full().into_any_element(),
        None => div().size_full().rounded(px((icon / 6.0) as f32)).bg(theme::color_a(theme::LABEL_BG)).into_any_element(),
    };
    out.push(
        div()
            .absolute()
            .left(px(ix as f32))
            .top(px(iy as f32))
            .size(px(icon as f32))
            .opacity(if dragging { 0.75 } else { 1.0 })
            .child(picture)
            .into_any_element(),
    );
    if icon < MIN_LABELLED || view.renaming.as_ref() == Some(&it.key) {
        return out;
    }
    let font = (12.0 * u) as f32;
    let (lx, ly, lw) = (x + 2.0 * u, y + (6.0 + desk::ICON + 4.0) * u, w - 4.0 * u);
    let name = SharedString::from(it.name.clone());
    let text = |color: Hsla| {
        div()
            .max_w(px(lw as f32))
            .text_center()
            .line_clamp(2)
            .text_size(px(font))
            .line_height(px(font * 1.25))
            .text_color(color)
            .child(name.clone())
    };
    let row = |dy: f32| {
        div().absolute().left(px(lx as f32)).top(px(ly as f32 + dy)).w(px(lw as f32)).flex().justify_center()
    };
    if it.selected {
        out.push(
            row(0.)
                .child(text(theme::color(0xffffff)).px(px((3.0 * u) as f32)).rounded(px((3.0 * u) as f32)).bg(theme::color(theme::ACCENT)))
                .opacity(if dragging { 0.75 } else { 1.0 })
                .into_any_element(),
        );
    } else {
        // A soft shadow under white text reads over any wallpaper.
        let off = (u as f32).max(0.5);
        out.push(row(off).child(text(theme::color_a(SHADOW))).into_any_element());
        out.push(row(0.).child(text(theme::color(0xffffff))).into_any_element());
    }
    out
}

/// A faint frame round the desktop region, with its name, when zoomed out.
fn outline(region: [f64; 4], to: impl Fn(f64, f64) -> (f64, f64), k: f64, s: f64) -> AnyElement {
    let [x, y, w, h] = region;
    let (l, t) = to(x, y);
    let caption = (k * s * 13.0).clamp(9.0, 13.0) as f32;
    div()
        .absolute()
        .left(px(l as f32))
        .top(px(t as f32))
        .w(px((w * k) as f32))
        .h(px((h * k) as f32))
        .rounded(px((14.0 * k * s) as f32))
        .border_1()
        .border_color(theme::color_a(OUTLINE))
        .child(
            // The title bar: grab it to move the whole desktop.
            div()
                .absolute()
                .left(px(0.))
                .top(px(-(desk::BAR_H as f32)))
                .w(px((w * k) as f32))
                .h(px(desk::BAR_H as f32))
                .flex()
                .items_center()
                .px(px(8.))
                .rounded(px(6.))
                .bg(theme::color_a(theme::LABEL_BG))
                .text_size(px(caption))
                .text_color(theme::color(theme::TEXT))
                .child("Desktop"),
        )
        .into_any_element()
}
