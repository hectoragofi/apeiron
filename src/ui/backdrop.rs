//! What the canvas shows behind the windows: a picture (the wallpaper or
//! one of your own) as one endless scene that drifts by slower than the
//! windows (parallax), a colour, a gradient, or a dot grid. Zooming out
//! blurs and dims it (as far as the settings say), so the windows stand out.
//!
//! All of it is a pure function of the snapshot's camera, so the overlay
//! and the background window paint the same pixels and the hand-off between
//! them never shows.

use gpui::prelude::FluentBuilder;
use gpui::*;

use super::theme;
use crate::settings::{Background, Settings};
use crate::shared::{Monitor, Snapshot};
use crate::wallpaper::{self, Wallpaper};

/// The wallpaper shrinks as `zoom ^ ZOOM_EXP`: zooming out pulls back from
/// it gently, so it still reads as the same place.
const ZOOM_EXP: f64 = 0.35;

/// Blur and dim are at their fullest from this zoom out.
const FULL_AT: f64 = 0.2;

/// Below this a crossfade layer isn't worth painting.
const INVISIBLE: f32 = 0.004;

/// How far the camera has zoomed out, for blur and dim: 0 at 1:1, easing
/// up to 1 at `FULL_AT` and beyond (on a log scale, so each halving of the
/// zoom counts the same).
pub fn zoom_amount(zoom: f64) -> f64 {
    if zoom.is_nan() {
        return 0.0;
    }
    if zoom <= FULL_AT {
        return 1.0;
    }
    let t = (zoom.ln() / FULL_AT.ln()).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Which two blur levels to show and how much of the upper one: for a
/// `strength` from 0 (sharp, level 0) to 1 (the most blurred of `levels`
/// pre-blurred copies), `(lower, upper, t)` where the upper level is laid
/// over the lower at opacity `t`. Levels are numbered from 0 (the sharp
/// picture) to `levels`.
pub fn blur_mix(strength: f64, levels: usize) -> (usize, usize, f32) {
    if levels == 0 || strength.is_nan() || strength <= 0.0 {
        return (0, 0, 0.0);
    }
    let p = strength.min(1.0) * levels as f64;
    let lower = (p.floor() as usize).min(levels);
    if lower == levels {
        return (levels, levels, 0.0);
    }
    (lower, lower + 1, (p - lower as f64) as f32)
}

/// The black laid over the background at this zoom, 0 to 1.
/// Whether the dot grid is on screen behind the windows: the dot grid
/// background with its dots on, or a picture background whose picture isn't
/// there (it falls back to the grid). Solid colours and gradients have none.
/// Windows dropped on the canvas settle onto the grid only while it shows.
pub fn grid_shown(settings: &Settings) -> bool {
    settings.show_grid
        && match settings.background {
            Background::DotGrid => true,
            Background::Wallpaper | Background::Image => wallpaper::current().is_none(),
            Background::Solid | Background::Gradient => false,
        }
}

pub fn dim_alpha(settings: &Settings, zoom: f64) -> f32 {
    (settings.bg_dim * zoom_amount(zoom)).clamp(0.0, 1.0) as f32
}

/// The backdrop, filling its parent (one display's window, `mon`): what
/// `settings` pick, blurred and dimmed for the snapshot's zoom.
pub fn element(snap: &Snapshot, settings: &Settings, mon: Monitor, scale: f32) -> Div {
    // Only the camera matters here; the window lists stay behind.
    let snap = &Snapshot {
        cam_x: snap.cam_x,
        cam_y: snap.cam_y,
        zoom: snap.zoom,
        screen_w: snap.screen_w,
        screen_h: snap.screen_h,
        ..Default::default()
    };
    let layer = || div().absolute().top_0().left_0().size_full();
    let amount = zoom_amount(snap.zoom);
    let picture = if settings.background.is_picture() { wallpaper::current() } else { None };
    let mut root = layer();
    root = match (settings.background, picture) {
        (_, Some(wp)) => {
            let (lower, upper, t) = blur_mix(settings.bg_blur * amount, wp.blurred.len());
            let paint_level = |level: usize| {
                let (snap, wp, parallax) = (snap.clone(), wp.clone(), settings.parallax);
                canvas(|_, _, _| (), move |bounds, _, window, _| paint_picture(bounds, window, &snap, mon, &wp, level, parallax, scale))
                    .absolute()
                    .size_full()
            };
            // The upper level alone once it's all but opaque.
            let base = if t > 1.0 - INVISIBLE { upper } else { lower };
            root.child(paint_level(base))
                .when(t > INVISIBLE && t <= 1.0 - INVISIBLE, |d| d.child(layer().opacity(t).child(paint_level(upper))))
        }
        (Background::Solid, _) => root.bg(theme::color(settings.bg_color)),
        (Background::Gradient, _) => root.bg(gradient(settings)),
        // The dot grid, and a picture that isn't there (yet).
        _ => {
            if settings.show_grid {
                let snap = snap.clone();
                root.child(
                    canvas(|_, _, _| (), move |bounds, _, window, _| {
                        paint_grid(bounds, window, snap.cam_x, snap.cam_y, snap.zoom, mon, scale)
                    })
                    .absolute()
                    .size_full(),
                )
            } else {
                root
            }
        }
    };
    let dim = dim_alpha(settings, snap.zoom);
    root.when(dim > INVISIBLE, |d| d.child(layer().bg(hsla(0.0, 0.0, 0.0, dim))))
}

/// The gradient background as GPUI paints it.
pub fn gradient(settings: &Settings) -> gpui::Background {
    linear_gradient(
        settings.bg_gradient_angle as f32,
        linear_color_stop(theme::color(settings.bg_gradient_from), 0.0),
        linear_color_stop(theme::color(settings.bg_gradient_to), 1.0),
    )
}

/// Paints the picture's mirror tiles at blur `level`: 0 is the sharp
/// picture, from its four quarters; above that the pre-blurred tiles.
#[allow(clippy::too_many_arguments)]
fn paint_picture(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    snap: &Snapshot,
    mon: Monitor,
    wp: &Wallpaper,
    level: usize,
    parallax: f64,
    scale: f32,
) {
    match level.checked_sub(1).and_then(|i| wp.blurred.get(i)) {
        Some(tile) => paint_blurred(bounds, window, snap, mon, wp, tile, parallax, scale),
        None => paint_wallpaper(bounds, window, snap, mon, wp, parallax, scale),
    }
}

/// One pre-blurred image per mirror tile, its wrapped border hanging
/// outside and clipped away like the sharp quarters'.
#[allow(clippy::too_many_arguments)]
fn paint_blurred(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    snap: &Snapshot,
    mon: Monitor,
    wp: &Wallpaper,
    tile: &std::sync::Arc<RenderImage>,
    parallax: f64,
    scale: f32,
) {
    let s = scale as f64;
    let at = |v: f64| px((v / s) as f32);
    let pad = wallpaper::PAD as f64;
    let size_px = tile.size(0);
    let texels = (size_px.width.0 as f64 - 2.0 * pad, size_px.height.0 as f64 - 2.0 * pad);
    for (x, y, w, h) in tiles_for(snap, mon, wp.w, wp.h, parallax) {
        let (r, b) = ((x + w).round(), (y + h).round());
        let (dx, dy) = (pad * (r - x) / texels.0, pad * (b - y) / texels.1);
        let image = Bounds::new(bounds.origin + point(at(x - dx), at(y - dy)), size(at(r - x + 2.0 * dx), at(b - y + 2.0 * dy)));
        let place = Bounds::new(bounds.origin + point(at(x), at(y)), size(at(r - x + 1.0), at(b - y + 1.0)));
        window.with_content_mask(Some(ContentMask { bounds: place }), |window| {
            let _ = window.paint_image(image, Corners::default(), tile.clone(), 0, false);
        });
    }
}

fn paint_wallpaper(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    snap: &Snapshot,
    mon: Monitor,
    wp: &Wallpaper,
    parallax: f64,
    scale: f32,
) {
    let s = scale as f64;
    let at = |v: f64| px((v / s) as f32);
    let (sw, sh) = (mon.w as f64, mon.h as f64);
    let pad = wallpaper::PAD as f64;
    for (x, y, w, h) in tiles_for(snap, mon, wp.w, wp.h, parallax) {
        // Quarter edges on whole pixels, so neighbours meet exactly.
        let xs = [x, (x + w / 2.0).round(), (x + w).round()];
        let ys = [y, (y + h / 2.0).round(), (y + h).round()];
        for (k, quad) in wp.quads.iter().enumerate() {
            let (l, r, t, b) = (xs[k % 2], xs[k % 2 + 1], ys[k / 2], ys[k / 2 + 1]);
            // Off-screen quarters are never painted, so never uploaded.
            if r <= 0.0 || b <= 0.0 || l >= sw || t >= sh {
                continue;
            }
            // Drawn with its border hanging outside its place and clipped
            // to it, so filtering at the edge only ever sees edge pixels.
            let s = quad.size(0);
            let texels = (s.width.0 as f64 - 2.0 * pad, s.height.0 as f64 - 2.0 * pad);
            let (dx, dy) = (pad * (r - l) / texels.0, pad * (b - t) / texels.1);
            let image = Bounds::new(bounds.origin + point(at(l - dx), at(t - dy)), size(at(r - l + 2.0 * dx), at(b - t + 2.0 * dy)));
            // One pixel over on the right and bottom: neighbouring clips
            // round to device pixels apart at fractional scaling, leaving a
            // hairline otherwise.
            let place = Bounds::new(bounds.origin + point(at(l), at(t)), size(at(r - l + 1.0), at(b - t + 1.0)));
            window.with_content_mask(Some(ContentMask { bounds: place }), |window| {
                let _ = window.paint_image(image, Corners::default(), quad.clone(), 0, false);
            });
        }
    }
}

/// Screen rects `(x, y, w, h)` in local physical pixels of the 2x2 mirror
/// tiles that cover `mon`, for a `pic_w` x `pic_h` picture.
///
/// The scene scrolls `parallax` times as far as the canvas does (measured
/// at the primary screen centre, so zooming about the centre doesn't slide
/// it), and at the canvas origin and zoom 1 the picture fills the primary
/// screen, centred, just like the real desktop, and tiles seamlessly across
/// neighbouring monitors.
fn tiles_for(snap: &Snapshot, mon: Monitor, pic_w: f64, pic_h: f64, parallax: f64) -> Vec<(f64, f64, f64, f64)> {
    let (sw, sh, z) = (snap.screen_w, snap.screen_h, snap.zoom);
    let (mw, mh) = (mon.w as f64, mon.h as f64);
    if pic_w <= 0.0 || pic_h <= 0.0 || z <= 0.0 {
        return Vec::new();
    }
    let k = z.powf(ZOOM_EXP);
    let (pw, ph) = (pic_w * k, pic_h * k);
    // Where the picture's top-left lands in virtual-screen coordinates, then
    // shifted into `mon`'s local coordinates.
    let x0 = (sw - pw) / 2.0 - parallax * (snap.cam_x * z + sw / 2.0 * (1.0 - z)) - mon.x as f64;
    let y0 = (sh - ph) / 2.0 - parallax * (snap.cam_y * z + sh / 2.0 * (1.0 - z)) - mon.y as f64;
    let (tw, th) = (pw * 2.0, ph * 2.0);
    let first = |origin: f64, step: f64| origin + ((-origin) / step).floor() * step;
    let mut out = Vec::new();
    let mut y = first(y0, th);
    while y < mh {
        let mut x = first(x0, tw);
        while x < mw {
            // Whole pixels, so zoom 1 maps texels to pixels one to one.
            out.push((x.round(), y.round(), tw, th));
            x += tw;
        }
        y += th;
    }
    out
}

#[cfg(test)]
fn tiles(snap: &Snapshot, pic_w: f64, pic_h: f64, parallax: f64) -> Vec<(f64, f64, f64, f64)> {
    let mon = Monitor { w: snap.screen_w as i32, h: snap.screen_h as i32, ..Default::default() };
    tiles_for(snap, mon, pic_w, pic_h, parallax)
}

/// Dot grid that moves with the camera, so empty canvas still reads as motion.
fn paint_grid(bounds: Bounds<Pixels>, window: &mut Window, cam_x: f64, cam_y: f64, zoom: f64, mon: Monitor, scale: f32) {
    let mut step = theme::GRID_STEP * zoom;
    while step < theme::GRID_MIN_STEP {
        step *= 2.0;
    }
    let s = scale as f64;
    let (w, h) = (f32::from(bounds.size.width) as f64 * s, f32::from(bounds.size.height) as f64 * s);
    let ox = (-cam_x * zoom - mon.x as f64).rem_euclid(step);
    let oy = (-cam_y * zoom - mon.y as f64).rem_euclid(step);
    let dot = theme::color(theme::DOT);
    let dot_size = px((theme::DOT_SIZE / s) as f32);
    let mut y = oy;
    while y < h {
        let mut x = ox;
        while x < w {
            let origin = bounds.origin + point(px((x.floor() / s) as f32), px((y.floor() / s) as f32));
            window.paint_quad(fill(Bounds::new(origin, size(dot_size, dot_size)), dot));
            x += step;
        }
        y += step;
    }
}

#[cfg(test)]
mod tests {
    use super::tiles;
    use crate::shared::Snapshot;

    fn snap(cam_x: f64, cam_y: f64, zoom: f64) -> Snapshot {
        Snapshot { cam_x, cam_y, zoom, screen_w: 1920.0, screen_h: 1080.0, ..Default::default() }
    }

    fn covers(t: &[(f64, f64, f64, f64)]) -> bool {
        let inside = |px: f64, py: f64| t.iter().any(|&(x, y, w, h)| px >= x && px < x + w && py >= y && py < y + h);
        [(0.0, 0.0), (1919.0, 0.0), (0.0, 1079.0), (1919.0, 1079.0), (960.0, 540.0)].iter().all(|&(x, y)| inside(x, y))
    }

    #[test]
    fn home_fills_the_screen_like_the_desktop() {
        let t = tiles(&snap(0.0, 0.0, 1.0), 1920.0, 1080.0, 0.35);
        assert_eq!(t, vec![(0.0, 0.0, 3840.0, 2160.0)]);
    }

    #[test]
    fn scrolls_a_fraction_of_the_pan() {
        let a = tiles(&snap(0.0, 0.0, 1.0), 1920.0, 1080.0, 0.5);
        let b = tiles(&snap(100.0, 0.0, 1.0), 1920.0, 1080.0, 0.5);
        let left = |t: &[(f64, f64, f64, f64)]| t.iter().map(|r| r.0).fold(f64::MAX, f64::min);
        assert_eq!(left(&a) - left(&b), 50.0);
    }

    #[test]
    fn always_covers_the_screen() {
        for (x, y, z) in [(0.0, 0.0, 1.0), (-12345.0, 678.0, 1.0), (5000.0, -9000.0, 0.3), (1e6, 1e6, 0.04)] {
            let t = tiles(&snap(x, y, z), 2560.0, 1440.0, 0.35);
            assert!(covers(&t), "{x} {y} {z}");
        }
    }

    #[test]
    fn zooming_about_the_centre_keeps_it_centred() {
        // Zoom 0.5 about the screen centre of home: the camera moves to
        // keep (960, 540) in the middle.
        let z = 0.5;
        let t = tiles(&snap(960.0 - 960.0 / z, 540.0 - 540.0 / z, z), 1920.0, 1080.0, 0.35);
        let k = z.powf(super::ZOOM_EXP);
        let (x, y, ..) = t.iter().copied().find(|r| r.0 <= 960.0 && r.1 <= 540.0 && r.0 + r.2 > 960.0 && r.1 + r.3 > 540.0).unwrap();
        // The picture (top-left quarter) is centred on the screen.
        assert!((x + 1920.0 * k / 2.0 - 960.0).abs() <= 1.0 && (y + 1080.0 * k / 2.0 - 540.0).abs() <= 1.0);
    }

    use super::{blur_mix, zoom_amount};

    #[test]
    fn no_blur_or_dim_at_one_to_one() {
        assert_eq!(zoom_amount(1.0), 0.0);
        assert_eq!(blur_mix(0.0, 3), (0, 0, 0.0));
        let s = crate::settings::Settings::default();
        assert_eq!(super::dim_alpha(&s, 1.0), 0.0);
    }

    #[test]
    fn zoom_amount_grows_as_you_zoom_out() {
        let zs = [1.0, 0.9, 0.7, 0.5, 0.35, 0.25, 0.2, 0.1, 0.04];
        let a: Vec<f64> = zs.iter().map(|&z| zoom_amount(z)).collect();
        assert!(a.windows(2).all(|w| w[1] >= w[0]), "{a:?}");
        assert!((0.001..0.05).contains(&a[1]), "barely any at 0.9: {}", a[1]);
        assert_eq!(zoom_amount(0.2), 1.0);
        assert_eq!(zoom_amount(0.04), 1.0);
        assert_eq!(zoom_amount(f64::NAN), 0.0);
    }

    #[test]
    fn blur_levels_crossfade_in_order() {
        // A third of the way: between sharp and the first level.
        let (lo, hi, t) = blur_mix(1.0 / 6.0, 3);
        assert_eq!((lo, hi), (0, 1));
        assert!((t - 0.5).abs() < 1e-6);
        // Exactly on a level: that level, nothing over it.
        let (lo, _, t) = blur_mix(0.5, 2);
        assert_eq!(lo, 1);
        assert!(t.abs() < 1e-6);
        // All the way and beyond: the most blurred level alone.
        assert_eq!(blur_mix(1.0, 3), (3, 3, 0.0));
        assert_eq!(blur_mix(5.0, 3), (3, 3, 0.0));
        // No levels: always sharp.
        assert_eq!(blur_mix(0.8, 0), (0, 0, 0.0));
    }

    #[test]
    fn blur_mix_is_continuous() {
        // Shown blur (level + t) never jumps as strength sweeps.
        let mut last = 0.0f64;
        for i in 0..=300 {
            let (lo, _, t) = blur_mix(i as f64 / 300.0, 3);
            let shown = lo as f64 + t as f64;
            assert!(shown >= last - 1e-6 && shown - last < 0.02, "{i}: {last} -> {shown}");
            last = shown;
        }
        assert!((last - 3.0).abs() < 1e-9);
    }

    #[test]
    fn secondary_monitor_tiles_meet_at_seam() {
        let s = snap(-300.0, 120.0, 0.7);
        let m1 = super::Monitor { x: 0, y: 0, w: 1920, h: 1080, ..Default::default() };
        let m2 = super::Monitor { x: 1920, y: 0, w: 1920, h: 1080, ..Default::default() };
        let t1 = super::tiles_for(&s, m1, 1920.0, 1080.0, 0.35);
        let t2 = super::tiles_for(&s, m2, 1920.0, 1080.0, 0.35);
        // Any tile spanning x=1920 on monitor 1 appears shifted by -1920 on monitor 2.
        let seam1: Vec<_> = t1.iter().filter(|r| r.0 < 1920.0 && r.0 + r.2 > 1920.0).map(|r| (r.0 - 1920.0, r.1)).collect();
        let seam2: Vec<_> = t2.iter().filter(|r| r.0 <= 0.0 && r.0 + r.2 > 0.0).map(|r| (r.0, r.1)).collect();
        assert!(!seam1.is_empty());
        assert_eq!(seam1, seam2);
    }
}
