//! Window labels (app icon + title above each window when zoomed out) and
//! the hover ring.
//!
//! Both are drawn outside the window's rectangle because the DWM thumbnail
//! covers everything GPUI draws inside it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui::*;

use super::canvas_view::win_bounds;
use super::motion::{self, fade, rise, FAST, NORMAL};
use super::theme;
use crate::icons;
use crate::settings::Settings;
use crate::shared::{Command, EngineHandle, Mode, Monitor, Snapshot, WinInfo};

/// Labels appear below this zoom; closer in, title bars are readable.
const LABEL_ZOOM: f64 = 0.75;
const LABEL_H: f32 = 22.0;
/// Space between a label and the top of its window.
const LABEL_GAP: f32 = 4.0;
/// Height a label takes above its window, logical pixels.
pub const LABEL_ROOM: f32 = LABEL_H + LABEL_GAP;
/// Narrower windows get no label, and below `TEXT_MIN_W` only the icon.
const LABEL_MIN_W: f32 = 22.0;
const TEXT_MIN_W: f32 = 64.0;
/// Opacity of labels of windows that don't match the search.
const DIMMED: f32 = 0.3;

/// Labels above every window, when zoomed out far enough.
pub fn render(snap: &Snapshot, _settings: &Settings, engine: &EngineHandle, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if !snap.overlay_visible || snap.zoom >= LABEL_ZOOM {
        return out;
    }
    let screen = size(px((mon.w as f64 / scale as f64) as f32), px((mon.h as f64 / scale as f64) as f32));
    let matching = snap.search.as_ref().map(|s| &s.results);
    // Bottom-most first, so where labels overlap the upper window's wins.
    for w in snap.windows.iter().rev() {
        // A tab group's strip stands in for its label.
        if snap.tabs.iter().any(|t| t.active == w.id) {
            continue;
        }
        let dim = matching.is_some_and(|m| !m.contains(&w.id));
        out.extend(label(snap, w, engine, mon, scale, screen, dim));
    }
    out
}

/// The ring around the window a click would open, while browsing. Shown
/// whether or not labels are on; the selected search result has its own.
pub fn hover(snap: &Snapshot, mon: Monitor, scale: f32) -> Option<AnyElement> {
    let browsing = matches!(snap.mode, Mode::Overview | Mode::Search);
    let selected = snap.search.as_ref().and_then(|s| s.results.get(s.selected).copied());
    if !snap.overlay_visible || !browsing || snap.hovered == selected {
        return None;
    }
    let w = snap.windows.iter().find(|w| Some(w.id) == snap.hovered)?;
    Some(fade(hover_ring(snap, w, mon, scale), ("hover", w.id as u64), FAST, 1.).into_any_element())
}

fn label(
    snap: &Snapshot,
    w: &WinInfo,
    engine: &EngineHandle,
    mon: Monitor,
    scale: f32,
    screen: Size<Pixels>,
    dim: bool,
) -> Option<AnyElement> {
    let b = win_bounds(snap, w, mon, scale);
    let width = f32::from(b.size.width);
    let top = b.origin.y - px(LABEL_H + LABEL_GAP);
    let off_screen = b.origin.x > screen.width
        || b.origin.x + b.size.width < px(0.)
        || top > screen.height
        || top + px(LABEL_H) < px(0.);
    if width < LABEL_MIN_W || off_screen {
        return None;
    }
    // Small windows get a slightly smaller label, so it never dwarfs them.
    let compact = width < 160.0;
    let icon_size = if compact { 14.0 } else { 16.0 };
    // On a pill of its own, so it reads over any wallpaper.
    let mut pill = div()
        .h_full()
        .max_w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(if width >= TEXT_MIN_W { 6. } else { 3. }))
        .rounded(px(6.))
        .bg(theme::color_a(theme::LABEL_BG))
        .overflow_hidden()
        .child(app_icon(w, icon_size));
    if width >= TEXT_MIN_W {
        let color = if w.focused { theme::TEXT } else { theme::TEXT_DIM };
        pill = pill.child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(if compact { 11. } else { 12. }))
                .text_color(theme::color(color))
                .child(SharedString::from(w.title.clone())),
        );
    }
    let mut row = div().absolute().left(b.origin.x).top(top).w(b.size.width).h(px(LABEL_H)).flex().gap(px(4.)).child(pill);
    // The thumbnails are drawn over all this, but clicks don't know: an x
    // that's under another window isn't there.
    let x = Bounds::new(point(b.origin.x + b.size.width - px(LABEL_H), top), size(px(LABEL_H), px(LABEL_H)));
    let hidden = snap.windows.iter().any(|o| o.id != w.id && win_bounds(snap, o, mon, scale).intersects(&x));
    if width >= TEXT_MIN_W && !hidden {
        row = row.child(div().flex_1()).child(close_button(w.id, engine));
    }
    let to = if dim { DIMMED } else { 1. };
    Some(rise(row, ("label", w.id as u64), NORMAL, top, 4., to).into_any_element())
}

/// A soft ring just outside the window under the mouse.
fn hover_ring(snap: &Snapshot, w: &WinInfo, mon: Monitor, scale: f32) -> Div {
    ring(snap, w, mon, scale, theme::color_a(HOVER))
}

/// A 2 px ring hugging the window's visible edge from outside (the
/// thumbnail covers anything drawn inside it), its corners following the
/// window's own rounded ones.
fn ring(snap: &Snapshot, w: &WinInfo, mon: Monitor, scale: f32, color: Hsla) -> Div {
    let b = win_bounds(snap, w, mon, scale);
    let out = px(2.);
    let radius = px((8.0 * snap.zoom) as f32 / scale) + out;
    div()
        .absolute()
        .left(b.origin.x - out)
        .top(b.origin.y - out)
        .w(b.size.width + out * 2.)
        .h(b.size.height + out * 2.)
        .rounded(radius)
        .border_2()
        .border_color(color)
}

/// Rings around the selected windows.
pub fn selection(snap: &Snapshot, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    if !snap.overlay_visible {
        return Vec::new();
    }
    let color = theme::color(theme::ACCENT);
    snap.windows
        .iter()
        .filter(|w| snap.selected.contains(&w.id))
        .map(|w| fade(ring(snap, w, mon, scale, color), ("sel", w.id as u64), FAST, 1.).into_any_element())
        .collect()
}

/// The outline of the size a window is being resized to.
pub fn resize_preview(snap: &Snapshot, mon: Monitor, scale: f32) -> Option<AnyElement> {
    let (l, t, r, b) = snap.resize_preview?;
    let (l, t, r, b) = (l - mon.x as f64, t - mon.y as f64, r - mon.x as f64, b - mon.y as f64);
    let at = |v: f64| px(v as f32 / scale);
    let out = px(2.);
    let radius = px((8.0 * snap.zoom) as f32 / scale) + out;
    Some(
        div()
            .absolute()
            .left(at(l) - out)
            .top(at(t) - out)
            .w(at(r - l) + out * 2.)
            .h(at(b - t) + out * 2.)
            .rounded(radius)
            .border_2()
            .border_color(theme::color(theme::ACCENT))
            .into_any_element(),
    )
}

/// The selection box being drawn.
pub fn marquee(snap: &Snapshot, mon: Monitor, scale: f32) -> Option<AnyElement> {
    let (l, t, r, b) = snap.marquee?;
    let (l, t, r, b) = (l - mon.x as f64, t - mon.y as f64, r - mon.x as f64, b - mon.y as f64);
    let at = |v: f64| px(v as f32 / scale);
    let mut fill = theme::color(theme::ACCENT);
    fill.a = 0.12;
    Some(
        div()
            .absolute()
            .left(at(l))
            .top(at(t))
            .w(at(r - l))
            .h(at(b - t))
            .rounded(px(3.))
            .bg(fill)
            .border_1()
            .border_color(theme::color(theme::ACCENT))
            .into_any_element(),
    )
}

/// The lines a dragged window is snapping to.
pub fn guides(snap: &Snapshot, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    let at = |v: f64| px(v as f32 / scale);
    let (mx, my) = (mon.x as f64, mon.y as f64);
    snap.guides
        .iter()
        .map(|&(x0, y0, x1, y1)| {
            let (l, t) = (x0.min(x1) - mx, y0.min(y1) - my);
            div()
                .absolute()
                .left(at(l))
                .top(at(t))
                .w(at((x1 - x0).abs()).max(px(1.)))
                .h(at((y1 - y0).abs()).max(px(1.)))
                .bg(theme::color(theme::ACCENT))
                .into_any_element()
        })
        .collect()
}

/// A small x beside the label that closes the window (the app may still
/// ask to save first).
fn close_button(id: isize, engine: &EngineHandle) -> AnyElement {
    let engine = engine.clone();
    div()
        .id(("close", id as u64))
        .flex_shrink_0()
        .size(px(LABEL_H))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(theme::color_a(theme::LABEL_BG))
        .text_size(px(12.))
        .text_color(theme::color(theme::TEXT_DIM))
        .hover(|s| s.bg(theme::color(CLOSE_HOVER)).text_color(theme::color(theme::TEXT)))
        .child("✕")
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            // Not a press on the canvas (that would start a selection box).
            cx.stop_propagation();
            engine.send(Command::CloseWindow(id));
        })
        .into_any_element()
}

/// Close button under the cursor: the system's close red.
const CLOSE_HOVER: u32 = 0xc42b1c;

/// Hover ring colour: white at low alpha.
const HOVER: u32 = 0xffffff60;

/// A window's app icon, or the initial of its app on a tile when it has none.
pub fn app_icon(w: &WinInfo, size: f32) -> AnyElement {
    if let Some(image) = icons::icon_for(w.id) {
        return img(image).size(px(size)).flex_shrink_0().into_any_element();
    }
    let name = if w.exe.is_empty() { &w.title } else { &w.exe };
    initial_icon(name, size)
}

/// An installed app's icon, in the same style as a window's.
pub fn launcher_icon(app: &crate::shared::AppInfo, size: f32) -> AnyElement {
    match icons::app_icon_for(&app.target) {
        Some(image) => img(image).size(px(size)).flex_shrink_0().into_any_element(),
        None => initial_icon(&app.name, size),
    }
}

/// Stands in until (or when there's no) icon: the name's first letter.
fn initial_icon(name: &str, size: f32) -> AnyElement {
    let initial = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    div()
        .size(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size / 4.))
        .bg(theme::color(theme::DOT))
        .text_size(px(size * 0.6))
        .text_color(theme::color(theme::TEXT))
        .child(SharedString::from(initial))
        .into_any_element()
}

/// Where minimized and hidden windows will come back: dashed outlines at
/// their spots, named, while zoomed out. Clicking one brings its window
/// back there; its ✕ forgets the spot.
pub fn away(snap: &Snapshot, engine: &EngineHandle, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    if !snap.overlay_visible || snap.zoom >= 0.999 {
        return Vec::new();
    }
    let dim = theme::color(theme::TEXT_DIM);
    let text = theme::color(theme::TEXT);
    // Live windows drawn over a spot take the click there (GPUI can't see
    // the thumbnails, so it would hand it to the placeholder).
    let covers: std::rc::Rc<Vec<Bounds<Pixels>>> =
        std::rc::Rc::new(snap.windows.iter().map(|w| super::canvas_view::win_bounds(snap, w, mon, scale)).collect());
    snap.away
        .iter()
        .map(|w| {
            let b = super::canvas_view::win_bounds(snap, w, mon, scale);
            let name = if w.title.is_empty() { w.exe.clone() } else { w.title.clone() };
            let (id, restore, forget) = (w.id, engine.clone(), engine.clone());
            let (covers, covers_x) = (covers.clone(), covers.clone());
            // Too small for a button: a click still restores it.
            let roomy = f32::from(b.size.width) >= 48.0 && f32::from(b.size.height) >= 36.0;
            let mut spot = div()
                .id(("away", id as u64))
                .absolute()
                .left(b.origin.x)
                .top(b.origin.y)
                .w(b.size.width)
                .h(b.size.height)
                .rounded(px((8.0 * snap.zoom) as f32 / scale).max(px(3.)))
                .border_1()
                .border_dashed()
                .border_color(dim.opacity(0.7))
                .bg(dim.opacity(0.06))
                .hover(|s| s.bg(text.opacity(0.12)).border_color(text.opacity(0.9)))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .p(px(6.))
                .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                    if covers.iter().any(|c| c.contains(&ev.position)) {
                        return;
                    }
                    // Not a press on the canvas (that would start a selection box).
                    cx.stop_propagation();
                    restore.send(Command::FocusWindow(id));
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(dim)
                        .child(div().max_w_full().truncate().child(SharedString::from(name)))
                        .child(div().text_size(px(11.)).opacity(0.7).child("Minimized · click to restore")),
                );
            if roomy {
                spot = spot.child(
                    div()
                        .id(("forget", id as u64))
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .bg(theme::color_a(theme::LABEL_BG))
                        .text_size(px(11.))
                        .text_color(dim)
                        .hover(|s| s.bg(theme::color(theme::ACCENT)).text_color(text))
                        .child("✕")
                        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                            if covers_x.iter().any(|c| c.contains(&ev.position)) {
                                return;
                            }
                            cx.stop_propagation();
                            forget.send(Command::ForgetAway(id));
                        }),
                );
            }
            fade(spot, ("awayfade", id as u64), NORMAL, 1.).into_any_element()
        })
        .collect()
}

/// A dashed accent outline around each group of windows stuck together.
pub fn sticks(snap: &Snapshot, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    if !snap.overlay_visible || snap.zoom >= 0.999 {
        return Vec::new();
    }
    let accent = theme::color(theme::ACCENT);
    snap.sticks
        .iter()
        .filter_map(|g| {
            let rects: Vec<_> = snap
                .windows
                .iter()
                .filter(|w| g.contains(&w.id))
                .map(|w| super::canvas_view::win_bounds(snap, w, mon, scale))
                .collect();
            if rects.len() < 2 {
                return None;
            }
            let l = rects.iter().map(|b| b.origin.x).fold(px(f32::MAX), |a, b| a.min(b));
            let t = rects.iter().map(|b| b.origin.y).fold(px(f32::MAX), |a, b| a.min(b));
            let r = rects.iter().map(|b| b.origin.x + b.size.width).fold(px(f32::MIN), |a, b| a.max(b));
            let bot = rects.iter().map(|b| b.origin.y + b.size.height).fold(px(f32::MIN), |a, b| a.max(b));
            let out = px(8.);
            Some(
                div()
                    .absolute()
                    .left(l - out)
                    .top(t - out)
                    .w(r - l + out * 2.)
                    .h(bot - t + out * 2.)
                    .rounded(px(10.))
                    .border_2()
                    .border_dashed()
                    .border_color(accent.opacity(0.8))
                    .into_any_element(),
            )
        })
        .collect()
}

/// The tab bar: attached to the top of its group's window, as wide as it,
/// this tall (logical pixels).
pub const STRIP_H: f32 = 32.0;
/// Its top corners, as round as a Windows 11 window's.
pub const BAR_RADIUS: f32 = 8.0;
/// Room at the right end of the bar for the + button.
pub const PLUS_W: f32 = 32.0;
/// Widest a tab gets: tabs are packed from the left, the + right after the
/// last one, rather than spread over a wide window.
pub const TAB_MAX_W: f32 = 220.0;

/// Where a maximized group's tucked bar comes down: centred near the top of
/// its window (left `l`, top `top`, `w` wide), at scale `s`, screen pixels.
pub fn tucked_bar_rect(l: f64, top: f64, w: f64, n: usize, s: f64) -> (f64, f64, f64, f64) {
    let room = (w - 2.0 * 160.0 * s).max(w * 0.5);
    let bw = ((n.max(1) as f64 * TAB_MAX_W as f64 + PLUS_W as f64) * s).min(room).max((160.0 * s).min(w)).round();
    ((l + (w - bw) / 2.0).round(), (top + 6.0 * s).round(), bw, (STRIP_H as f64 * s).round())
}

/// Each tab's width in a bar `width` wide holding `n` tabs (logical px).
pub fn tab_width(width: f32, n: usize) -> f32 {
    ((width - PLUS_W) / n.max(1) as f32).clamp(0., TAB_MAX_W)
}
/// The shown tab's segment sits this far in from its slot's sides and top,
/// flush with the bottom (it runs into the window); its corners nest inside
/// the bar's.
const SEG_INSET: f32 = 3.0;
const SEG_RADIUS: f32 = BAR_RADIUS - SEG_INSET;
/// Below this width per tab only icons show.
const TAB_TEXT_MIN_W: f32 = 76.0;
/// Labels of the tabs not shown.
const DIM_LABEL: f32 = 0.58;
/// The segment stretching to a newly shown tab: its leading edge gets
/// there first, the trailing one catches up.
const STRETCH: Duration = Duration::from_millis(210);
const LEAD: f32 = 0.6;
const FONT: &str = "Segoe UI Variable Text";
/// System blue, as macOS draws it on dark.
const BLUE: u32 = 0x0a84ff;

/// The bar's colours, following the system's app theme (light or dark).
#[derive(Clone, Copy)]
struct BarColors {
    bar: Hsla,
    seg: Hsla,
    hover: Hsla,
    text: Hsla,
    close_hover: Hsla,
}

fn bar_colors() -> BarColors {
    if light_theme() {
        BarColors {
            bar: theme::color(0xe3e3e6),
            seg: theme::color(0xf9f9fa),
            hover: theme::color_a(0x0000000b),
            text: theme::color(0x1c1c1e),
            close_hover: theme::color_a(0x00000014),
        }
    } else {
        BarColors {
            bar: theme::color(0x1a1a1c),
            seg: theme::color(0x2c2c2f),
            hover: theme::color_a(0xffffff0a),
            text: theme::color(0xf2f2f4),
            close_hover: theme::color_a(0xffffff1c),
        }
    }
}

/// The colour behind the tabs (the bar's window fills with it too).
pub fn bar_bg() -> Hsla {
    bar_colors().bar
}

/// Whether apps are in light mode (Settings > Personalization > Colors),
/// looked up at most every couple of seconds.
pub fn light_theme() -> bool {
    static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, light)) = *c {
        if at.elapsed() < Duration::from_secs(2) {
            return light;
        }
    }
    let light = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_u32("AppsUseLightTheme"))
        .is_ok_and(|v| v != 0);
    *c = Some((Instant::now(), light));
    light
}

/// Where a group's tab bar goes on the overlay: on top of its spot, as wide
/// as it. None when it would be off screen or too narrow.
fn strip_bounds(snap: &Snapshot, spot: (f64, f64, f64, f64), mon: Monitor, scale: f32) -> Option<Bounds<Pixels>> {
    let (sw, sh) = ((mon.w as f64 / scale as f64) as f32, (mon.h as f64 / scale as f64) as f32);
    let s = snap.zoom / scale as f64;
    let x = (((spot.0 - snap.cam_x) * snap.zoom - mon.x as f64) / scale as f64) as f32;
    let y = (((spot.1 - snap.cam_y) * snap.zoom - mon.y as f64) / scale as f64) as f32;
    let w = (spot.2 * s) as f32;
    let top = y - STRIP_H;
    let off = x > sw || x + w < 0. || top > sh || top + STRIP_H < 0.;
    (!off && w >= LABEL_MIN_W).then(|| Bounds::new(point(px(x), px(top)), size(px(w), px(STRIP_H))))
}

/// The tab bar on top of each tab group, at any zoom, on the overlay (on
/// the desktop each has a window of its own, see `strips`). Click to show,
/// drag to reorder, split or take out, right click for more.
pub fn tabs(snap: &Snapshot, engine: &EngineHandle, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    let matching = snap.search.as_ref().map(|s| &s.results);
    let mut out = Vec::new();
    for group in &snap.tabs {
        if !snap.windows.iter().any(|w| w.id == group.active) || group.tabs.is_empty() {
            continue;
        }
        let Some(b) = strip_bounds(snap, group.spot, mon, scale) else { continue };
        let bar = strip_bar(snap, group, f32::from(b.size.width), engine, scale, (mon.x as f64, mon.y as f64))
            .absolute()
            .left(b.origin.x)
            .top(b.origin.y);
        let to = if matching.is_some_and(|m| !m.contains(&group.active)) { DIMMED } else { 1. };
        // Keyed by the group (its first window), not the shown tab, so a
        // switch doesn't replay it.
        out.push(fade(bar, ("strip", group_key(group)), NORMAL, to).into_any_element());
    }
    out
}

/// Where window thumbnails cover the overlay, screen pixels. They're drawn
/// over the tab bars there, but a click on one would still reach the bar.
#[derive(Clone)]
struct Covers {
    rects: Rc<Vec<(f64, f64, f64, f64)>>,
    scale: f32,
    origin: (f64, f64),
}

impl Covers {
    fn new(snap: &Snapshot, scale: f32, origin: (f64, f64)) -> Covers {
        let on_screen = |w: &WinInfo| {
            let (x, y) = ((w.x - snap.cam_x) * snap.zoom, (w.y - snap.cam_y) * snap.zoom);
            (x, y, x + w.w * snap.zoom, y + w.h * snap.zoom)
        };
        let rects = if snap.overlay_visible { snap.windows.iter().map(on_screen).collect() } else { Vec::new() };
        Covers { rects: Rc::new(rects), scale, origin }
    }

    /// The press at `p` landed on a window, not on what's under it.
    fn hides(&self, p: Point<Pixels>) -> bool {
        let x = f32::from(p.x) as f64 * self.scale as f64 + self.origin.0;
        let y = f32::from(p.y) as f64 * self.scale as f64 + self.origin.1;
        self.rects.iter().any(|&(l, t, r, b)| x >= l && x < r && y >= t && y < b)
    }
}

/// A tab group's identity for element ids: its first window.
pub fn group_key(group: &crate::shared::TabsSnap) -> u64 {
    group.tabs.iter().map(|t| t.id).min().unwrap_or(0) as u64
}

/// Which tab the pointer is on (fading in), and which it just left (fading
/// out), with a count that restarts their fades.
#[derive(Default)]
struct Hover {
    on: Option<isize>,
    left: Option<isize>,
    count: u64,
}

thread_local! {
    static TAB_HOVER: RefCell<Hover> = RefCell::new(Hover::default());
    /// Per group: the slot its segment comes from and the one it's at, and
    /// how many times it has moved.
    static SEGMENT: RefCell<HashMap<u64, (usize, usize, u64)>> = RefCell::new(HashMap::new());
}

fn set_hover(id: isize, on: bool) {
    TAB_HOVER.with(|h| {
        let mut h = h.borrow_mut();
        if on && h.on != Some(id) {
            h.left = h.on.take();
            h.on = Some(id);
            h.count += 1;
        } else if !on && h.on == Some(id) {
            h.left = h.on.take();
            h.count += 1;
        }
    });
}

/// Where the segment of the shown tab at slot `at` comes from (the slot it
/// was at before), and a count for its animation.
fn segment_move(key: u64, at: usize) -> (usize, u64) {
    SEGMENT.with(|m| {
        let mut m = m.borrow_mut();
        let e = m.entry(key).or_insert((at, at, 0));
        if e.1 != at {
            *e = (e.1, at, e.2 + 1);
        }
        (e.0, e.2)
    })
}

/// The raised shape of the slot at `l`, `tw` wide: in from the sides and
/// top, flush with the bottom.
fn slot_shape(l: f32, tw: f32) -> Div {
    div()
        .absolute()
        .left(px(l + SEG_INSET))
        .top(px(SEG_INSET))
        .w(px((tw - 2. * SEG_INSET).max(0.)))
        .h(px(STRIP_H - SEG_INSET))
        .rounded_t(px(SEG_RADIUS))
}

/// The tab bar itself, `width` logical pixels wide, unplaced: equal tabs
/// filling it and a + at the end, the shown tab (both, when split) raised
/// into the window below. `origin` is where it sits on screen in physical
/// pixels (its own window, or 0 on the fullscreen ones), so clicks report
/// screen points.
pub fn strip_bar(
    snap: &Snapshot,
    group: &crate::shared::TabsSnap,
    width: f32,
    engine: &EngineHandle,
    scale: f32,
    origin: (f64, f64),
) -> Div {
    let c = bar_colors();
    let covers = Covers::new(snap, scale, origin);
    let dragged = snap.tab_drag.as_ref().map(|d| d.id);
    let n = group.tabs.len().max(1);
    let tw = tab_width(width, n);
    let text = tw >= TAB_TEXT_MIN_W;
    let key = group_key(group);
    let mut bar = div()
        .relative()
        .w(px(width))
        .h(px(STRIP_H))
        .flex_shrink_0()
        .rounded_t(px(BAR_RADIUS))
        .bg(c.bar)
        .font_family(FONT)
        .overflow_hidden();
    let slot = |id: isize| group.tabs.iter().position(|t| t.id == id);
    let shown = |id: isize| id == group.active || Some(id) == group.split;
    // A soft fill under the pointer, faded in and out.
    let (on, left, count) = TAB_HOVER.with(|h| {
        let h = h.borrow();
        (h.on, h.left, h.count)
    });
    for (id, show) in [(on, true), (left, false)] {
        let Some((id, k)) = id.filter(|&id| !shown(id)).and_then(|id| Some((id, slot(id)?))) else { continue };
        let fill = c.hover;
        let anim = motion::timed(FAST).with_easing(ease_out_quint());
        let key = ("tabhover", motion::key(id, count * 2 + show as u64));
        bar = bar.child(slot_shape(k as f32 * tw, tw).with_animation(key, anim, move |el, t| {
            let mut f = fill;
            f.a *= if show { t } else { 1. - t };
            el.bg(f)
        }));
    }
    // The shown tab's segment: one piece that stretches over to the next
    // shown tab.
    if let Some(at) = slot(group.active) {
        let (from, moves) = segment_move(key, at);
        let shape = slot_shape(at as f32 * tw, tw).bg(c.seg);
        let id = ("segment", motion::key(key as isize, moves));
        bar = bar.child(shape.with_animation(id, motion::timed(STRETCH), move |el, t| {
            let ease = |t: f32| 1. - (1. - t).powi(3);
            let (lead, trail) = (ease((t / LEAD).min(1.)), ease(t));
            let (a, b) = (from as f32 * tw, at as f32 * tw);
            let right = at >= from;
            let l = a + (b - a) * if right { trail } else { lead };
            let r = a + tw + (b - a) * if right { lead } else { trail };
            el.left(px(l + SEG_INSET)).w(px((r - l - 2. * SEG_INSET).max(0.)))
        }));
    }
    if let Some(k) = group.split.and_then(slot) {
        bar = bar.child(slot_shape(k as f32 * tw, tw).bg(c.seg));
    }
    let mut row = div().absolute().inset_0().flex().items_center();
    for t in &group.tabs {
        let faded = dragged == Some(t.id);
        row = row.child(tab(t, shown(t.id), text, faded, tw, engine, scale, origin, c, covers.clone()));
    }
    bar.child(row.child(plus(group.active, engine, c, covers)))
}

#[allow(clippy::too_many_arguments)]
fn tab(
    w: &WinInfo,
    raised: bool,
    text: bool,
    faded: bool,
    tw: f32,
    engine: &EngineHandle,
    scale: f32,
    origin: (f64, f64),
    c: BarColors,
    covers: Covers,
) -> AnyElement {
    let (press, menu) = (engine.clone(), engine.clone());
    let id = w.id;
    let group = SharedString::from(format!("tab{id}"));
    // The icon, and the close button in its place while the pointer is on
    // the tab: the label never moves.
    let lead = div()
        .relative()
        .flex_shrink_0()
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .child(div().group_hover(group.clone(), |s| s.opacity(0.)).child(app_icon(w, 14.0)))
        .child(tab_close(id, group.clone(), engine, c, covers.clone()));
    let covers_menu = covers.clone();
    let mut el = div()
        .id(("tab", id as u64))
        .group(group)
        .w(px(tw))
        .flex_shrink_0()
        .h_full()
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(if text { 12. } else { 0. }))
        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
            if covers.hides(ev.position) {
                return;
            }
            cx.stop_propagation();
            let (x, y) = (f32::from(ev.position.x) * scale, f32::from(ev.position.y) * scale);
            press.send(Command::TabPress { id, x: x as f64 + origin.0, y: y as f64 + origin.1 });
        })
        .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
            if covers_menu.hides(ev.position) {
                return;
            }
            cx.stop_propagation();
            let (x, y) = (f32::from(ev.position.x) * scale, f32::from(ev.position.y) * scale);
            menu.send(Command::TabMenu { id, x: x as f64 + origin.0, y: y as f64 + origin.1 });
        })
        .on_hover(move |&on, window, _| {
            set_hover(id, on);
            window.refresh();
        })
        .child(lead);
    if !text {
        el = el.justify_center();
    }
    if faded {
        el = el.opacity(0.35);
    }
    if text {
        let name = if w.title.is_empty() { w.exe.clone() } else { w.title.clone() };
        let mut color = c.text;
        if !raised {
            color.a *= DIM_LABEL;
        }
        el = el.child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.5))
                .font_weight(if raised { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                .text_color(color)
                .child(SharedString::from(name)),
        );
    }
    el.into_any_element()
}

/// The close button: over the tab's icon, shown while the pointer is on
/// the tab, as Safari does.
fn tab_close(id: isize, group: SharedString, engine: &EngineHandle, c: BarColors, covers: Covers) -> AnyElement {
    let engine = engine.clone();
    let mut dim = c.text;
    dim.a *= 0.75;
    div()
        .id(("tabclose", id as u64))
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(SEG_RADIUS - 1.))
        .text_size(px(10.))
        .text_color(dim)
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .hover(move |s| s.bg(c.close_hover).text_color(c.text))
        .child("✕")
        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
            if covers.hides(ev.position) {
                return;
            }
            cx.stop_propagation();
            engine.send(Command::CloseWindow(id));
        })
        .into_any_element()
}

/// The + at the end of the bar: a new tab, picked from the search.
fn plus(active: isize, engine: &EngineHandle, c: BarColors, covers: Covers) -> AnyElement {
    let engine = engine.clone();
    let mut dim = c.text;
    dim.a *= DIM_LABEL;
    div()
        .id(("tabplus", active as u64))
        .flex_shrink_0()
        .w(px(PLUS_W))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(16.))
        .text_color(dim)
        .hover(move |s| s.text_color(c.text))
        .child("+")
        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
            if covers.hides(ev.position) {
                return;
            }
            cx.stop_propagation();
            engine.send(Command::AddTab(active));
        })
        .into_any_element()
}

/// The tab being dragged, and the word on what letting go does: frosted
/// dark glass with a hairline edge.
const GLASS: u32 = 0x1e1f24d6;
const HAIRLINE: u32 = 0xffffff1f;

/// A soft blue outline where something will land.
fn landing(l: Pixels, t: Pixels, w: Pixels, h: Pixels, radius: Pixels) -> Div {
    let mut fill = theme::color(BLUE);
    fill.a = 0.16;
    let mut edge = theme::color(BLUE);
    edge.a = 0.9;
    div().absolute().left(l).top(t).w(w).h(h).rounded(radius).bg(fill).border_2().border_color(edge)
}

/// Where a dragged window would land as a tab: an outline around the
/// window it joins and an "Add as tab" bar where its tab bar goes.
pub fn tab_drop(snap: &Snapshot, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    let Some(w) = snap.tab_drop.and_then(|id| snap.windows.iter().find(|w| w.id == id)) else { return Vec::new() };
    let wb = win_bounds(snap, w, mon, scale);
    let radius = px((8.0 * snap.zoom) as f32 / scale + 2.);
    let ring = landing(wb.origin.x - px(2.), wb.origin.y - px(2.), wb.size.width + px(4.), wb.size.height + px(4.), radius)
        .bg(transparent_black());
    let mut out = vec![fade(ring, ("droptarget", w.id as u64), FAST, 1.).into_any_element()];
    let spot = snap.tabs.iter().find(|t| t.active == w.id).map_or((w.x, w.y, w.w, w.h), |t| t.spot);
    if let Some(b) = strip_bounds(snap, spot, mon, scale) {
        out.push(
            landing(b.origin.x, b.origin.y, b.size.width, b.size.height, px(BAR_RADIUS))
                .rounded_b(px(0.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::color(theme::TEXT))
                .child("Add as tab")
                .with_animation(("addtab", w.id as u64), motion::timed(NORMAL).with_easing(ease_out_quint()), {
                    let top = b.origin.y;
                    move |el, t| el.top(top + px(4. * (1. - t))).opacity(t)
                })
                .into_any_element(),
        );
    }
    out
}

/// A tab being dragged: where it would land, and the tab itself under the
/// cursor with a word on what letting go does.
pub fn tab_dragging(snap: &Snapshot, mon: Monitor, scale: f32) -> Vec<AnyElement> {
    let Some(d) = snap.tab_drag.as_ref() else { return Vec::new() };
    let at = |v: f64| px(v as f32 / scale);
    let (mx, my) = (mon.x as f64, mon.y as f64);
    let mut out = Vec::new();
    if let Some((l, t, r, b)) = d.preview {
        let radius = px((10.0 * snap.zoom) as f32 / scale).max(px(6.));
        let k = motion::key(d.id, d.hint.len() as u64);
        out.push(fade(landing(at(l - mx), at(t - my), at(r - l), at(b - t), radius), ("landing", k), FAST, 1.).into_any_element());
    }
    let Some(w) = snap.tabs.iter().flat_map(|g| &g.tabs).find(|t| t.id == d.id) else { return out };
    let name = if w.title.is_empty() { w.exe.clone() } else { w.title.clone() };
    let pill = div()
        .w_full()
        .h(px(STRIP_H))
        .px(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(BAR_RADIUS))
        .bg(theme::color_a(0x2c2e35f2))
        .border_1()
        .border_color(theme::color_a(HAIRLINE))
        .shadow_lg()
        .child(app_icon(w, 14.0))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::color(theme::TEXT))
                .child(SharedString::from(name)),
        );
    let top = at(d.y - my) - px(STRIP_H / 2.);
    let mut card = div()
        .absolute()
        .left(at(d.x - mx) - px(90.))
        .top(top)
        .w(px(180.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .child(pill);
    if !d.hint.is_empty() {
        card = card.child(
            div()
                .px(px(10.))
                .py(px(3.))
                .rounded_full()
                .bg(theme::color_a(GLASS))
                .text_size(px(11.))
                .text_color(theme::color(theme::TEXT_DIM))
                .child(d.hint),
        );
    }
    out.push(rise(card, ("tabcard", d.id as u64), FAST, top, 6., 1.).into_any_element());
    out
}

/// The "Add as tab" bar: where a window will join a group's tabs.
pub fn add_tab_capsule() -> Div {
    landing(px(0.), px(0.), px(0.), px(0.), px(BAR_RADIUS))
        .rounded_b(px(0.))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::color(theme::TEXT))
        .child("Add as tab")
}
