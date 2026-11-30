//! The canvas background picture (the desktop wallpaper, or a picture file
//! of your own) as GPUI images, so the canvas can be painted as a single
//! continuous scene.
//!
//! A worker decodes and scales the picture once (and again only when the
//! picture changes) into the four quarters of a 2x2 mirror tile: the
//! picture, flipped left to right beside it, and both flipped upside down
//! below. Copies of that tile laid edge to edge meet seamlessly in every
//! direction. Only the unflipped quarter is full size (it's what the desktop
//! shows at rest); the flipped ones are half size, a quarter of the memory,
//! and only reach the GPU once scrolled into view. Each quarter carries a
//! border copied from its own edge and is clipped to its place when drawn,
//! so the GPU's filtering never reaches across an edge and draws a seam.
//!
//! GPUI can't blur, so the worker also makes a few small, pre-blurred
//! copies of the whole mirror tile (`Wallpaper::blurred`) for the backdrop
//! to crossfade between as you zoom out. They're blurred with wrap-around,
//! so they tile seamlessly too, and they're tiny: well under 1 MB together.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use gpui::RenderImage;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SystemParametersInfoW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETDESKWALLPAPER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

/// GPU textures stop at 16384 px.
const MAX_PICTURE: f64 = 16000.0;
/// Border (texels) around each quarter, copied from its edge.
pub const PAD: u32 = 2;

/// The pre-blurred copies, least blurred first: the picture shrunk by
/// `1 / div` and box-blurred (three passes, about a gaussian) by `radius`
/// texels. At full size that's roughly 20, 40 and 110 px of blur.
pub const LEVELS: [(u32, usize); 3] = [(8, 2), (16, 2), (32, 3)];

/// Where the background picture comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// No picture (a colour, a gradient or the dot grid): nothing is kept.
    None,
    /// The Windows desktop wallpaper.
    Desktop,
    /// A picture file.
    File(PathBuf),
}

impl Source {
    pub fn of(s: &crate::settings::Settings) -> Source {
        use crate::settings::Background;
        match s.background {
            Background::Wallpaper => Source::Desktop,
            Background::Image if !s.bg_image.trim().is_empty() => Source::File(PathBuf::from(s.bg_image.trim())),
            _ => Source::None,
        }
    }
}

pub struct Wallpaper {
    /// The 2x2 mirror tile's quarters, BGRA: the picture, flipped left to
    /// right, flipped upside down, and both; each with its `PAD` border.
    pub quads: [Arc<RenderImage>; 4],
    /// The whole mirror tile, ever more blurred (see `LEVELS`), each with a
    /// `PAD` border that wraps around.
    pub blurred: Vec<Arc<RenderImage>>,
    /// One picture's size on screen at zoom 1, filling the screen the way
    /// Windows' "Fill" does, in physical pixels.
    pub w: f64,
    pub h: f64,
}

struct Loader {
    current: Mutex<Option<Arc<Wallpaper>>>,
    source: Mutex<Source>,
    worker: Sender<()>,
}

static LOADER: OnceLock<Loader> = OnceLock::new();

/// Starts the worker and loads the picture from `source`; `loaded` is
/// called (on the worker) after every load, so the UI can redraw.
pub fn start(source: Source, loaded: impl Fn() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<()>();
    let spawned = std::thread::Builder::new().name("wallpaper".into()).spawn(move || {
        while rx.recv().is_ok() {
            // Changes come in bursts; one load covers them all.
            while rx.try_recv().is_ok() {}
            let t = Instant::now();
            let source = LOADER.get().map(|l| l.source.lock().unwrap_or_else(|e| e.into_inner()).clone());
            let next = match &source {
                Some(Source::Desktop) => desktop_path().and_then(|p| load(&p)).map(Arc::new),
                Some(Source::File(p)) => load(p).map(Arc::new),
                _ => None,
            };
            match &next {
                Some(wp) => {
                    let mb = |imgs: &[Arc<RenderImage>]| {
                        imgs.iter().map(|i| i.as_bytes(0).map_or(0, |b| b.len())).sum::<usize>() as f64 / 1e6
                    };
                    log!(
                        "background picture loaded in {} ms ({:.0}x{:.0}): {:.1} MB sharp, {:.2} MB blurred",
                        t.elapsed().as_millis(),
                        wp.w,
                        wp.h,
                        mb(&wp.quads),
                        mb(&wp.blurred)
                    );
                }
                None if source == Some(Source::None) => {}
                None => log!("no background picture to show; the canvas uses the dot grid"),
            }
            if let Some(loader) = LOADER.get() {
                *loader.current.lock().unwrap_or_else(|e| e.into_inner()) = next;
            }
            loaded();
        }
    });
    if let Err(e) = spawned {
        log!("warning: no wallpaper worker, the canvas uses the dot grid: {e}");
        return;
    }
    if LOADER.set(Loader { current: Mutex::new(None), source: Mutex::new(source), worker: tx }).is_ok() {
        reload();
    }
}

/// Loads from `source` from now on, if that's a change. Cheap to call often.
pub fn follow(source: Source) {
    let Some(loader) = LOADER.get() else { return };
    let mut cur = loader.source.lock().unwrap_or_else(|e| e.into_inner());
    if *cur != source {
        *cur = source;
        drop(cur);
        reload();
    }
}

/// Loads the picture again, e.g. after the user picked a new wallpaper.
pub fn reload() {
    if let Some(loader) = LOADER.get() {
        let _ = loader.worker.send(());
    }
}

/// The loaded wallpaper, if there is one.
pub fn current() -> Option<Arc<Wallpaper>> {
    LOADER.get()?.current.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The Windows desktop wallpaper's file, if it is a picture.
pub fn desktop_path() -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    // Empty for a solid colour.
    (len > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

fn decode(path: &Path) -> Option<image::DynamicImage> {
    // Windows often keeps a copy without an extension (TranscodedWallpaper),
    // so go by the content.
    image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| log!("background: can't open {}: {e}", path.display()))
        .ok()?
        .decode()
        .map_err(|e| log!("background: can't decode {}: {e}", path.display()))
        .ok()
}

/// A small BGRA copy of the picture at `path` that fits `w` x `h`, for
/// previews in the settings window.
pub fn thumbnail(path: &Path, w: u32, h: u32) -> Option<Arc<RenderImage>> {
    let picture = decode(path)?;
    let mut small = picture.thumbnail(w, h).into_rgba8();
    drop(picture);
    for p in small.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(small)])))
}

fn load(path: &Path) -> Option<Wallpaper> {
    let picture = decode(path)?;
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN) as f64, GetSystemMetrics(SM_CYSCREEN) as f64) };
    let (iw, ih) = (picture.width() as f64, picture.height() as f64);
    if iw < 1.0 || ih < 1.0 || sw < 1.0 || sh < 1.0 {
        return None;
    }
    let fill = (sw / iw).max(sh / ih);
    // Stored at most at the size it fills the screen with (zoom never goes
    // past 1); a smaller picture is left for the GPU to stretch.
    let k = fill.min(1.0).min(MAX_PICTURE / iw).min(MAX_PICTURE / ih);
    let mut rgba = picture.into_rgba8();
    if k < 1.0 {
        let (pw, ph) = (((iw * k).round() as u32).max(1), ((ih * k).round() as u32).max(1));
        rgba = image::imageops::resize(&rgba, pw, ph, image::imageops::FilterType::Triangle);
    }
    let (pw, ph) = rgba.dimensions();
    // GPUI uploads BGRA.
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
    let half = image::imageops::resize(&rgba, (pw / 2).max(1), (ph / 2).max(1), image::imageops::FilterType::Triangle);
    let quad = |img: &image::RgbaImage, fx: bool, fy: bool| {
        let (w, h) = img.dimensions();
        let px = padded(&flip(img.as_raw(), w as usize, h as usize, fx, fy), w as usize, h as usize, PAD as usize);
        image::RgbaImage::from_raw(w + 2 * PAD, h + 2 * PAD, px)
            .map(|i| Arc::new(RenderImage::new(vec![image::Frame::new(i)])))
    };
    let quads = [quad(&rgba, false, false)?, quad(&half, true, false)?, quad(&half, false, true)?, quad(&half, true, true)?];
    drop(half);
    let blurred = blurred_levels(&rgba);
    drop(rgba);
    // Shown at exactly its stored size when that's what fills the screen,
    // so zoom 1 is pixel for pixel.
    let (w, h) = if k == fill { (pw as f64, ph as f64) } else { (iw * fill, ih * fill) };
    Some(Wallpaper { quads, blurred, w, h })
}

/// The pre-blurred mirror tiles for `LEVELS`, each shrunk from the one
/// before (which is quick, and the shrinking itself softens it too).
fn blurred_levels(picture: &image::RgbaImage) -> Vec<Arc<RenderImage>> {
    let mut out = Vec::with_capacity(LEVELS.len());
    let mut small: Option<image::RgbaImage> = None;
    let (pw, ph) = picture.dimensions();
    for (div, radius) in LEVELS {
        let (w, h) = ((pw / div).max(2), (ph / div).max(2));
        let from = small.as_ref().unwrap_or(picture);
        let next = image::imageops::resize(from, w, h, image::imageops::FilterType::Triangle);
        let (w, h) = (w as usize, h as usize);
        let mut tile = mirror_tile(next.as_raw(), w, h);
        box_blur_wrap(&mut tile, 2 * w, 2 * h, radius, 3);
        let px = padded_wrap(&tile, 2 * w, 2 * h, PAD as usize);
        let side = |n: usize| (n + 2 * PAD as usize) as u32;
        if let Some(img) = image::RgbaImage::from_raw(side(2 * w), side(2 * h), px) {
            out.push(Arc::new(RenderImage::new(vec![image::Frame::new(img)])));
        }
        small = Some(next);
    }
    out
}

/// The 2x2 mirror tile of a `w` x `h` picture: it, flipped left to right
/// beside it, and both flipped upside down below; `2w` x `2h`.
fn mirror_tile(px: &[u8], w: usize, h: usize) -> Vec<u8> {
    let quarters =
        [flip(px, w, h, false, false), flip(px, w, h, true, false), flip(px, w, h, false, true), flip(px, w, h, true, true)];
    let mut out = Vec::with_capacity(px.len() * 4);
    for half in 0..2 {
        for row in 0..h {
            for q in &quarters[half * 2..half * 2 + 2] {
                out.extend_from_slice(&q[row * w * 4..][..w * 4]);
            }
        }
    }
    out
}

/// Blurs a `w` x `h` 4-byte-per-pixel picture in place with `passes` box
/// blurs of `radius`, wrapping around the edges (so a tile stays a tile).
fn box_blur_wrap(px: &mut [u8], w: usize, h: usize, radius: usize, passes: usize) {
    if w == 0 || h == 0 || radius == 0 {
        return;
    }
    let mut line = Vec::new();
    for _ in 0..passes {
        for y in 0..h {
            blur_line(px, y * w * 4, 4, w, radius, &mut line);
        }
        for x in 0..w {
            blur_line(px, x * 4, w * 4, h, radius, &mut line);
        }
    }
}

/// One box blur along `n` pixels starting at byte `start`, `stride` bytes apart.
fn blur_line(px: &mut [u8], start: usize, stride: usize, n: usize, radius: usize, line: &mut Vec<[u8; 4]>) {
    line.clear();
    line.extend((0..n).map(|i| {
        let o = start + i * stride;
        [px[o], px[o + 1], px[o + 2], px[o + 3]]
    }));
    let span = (2 * radius + 1) as u32;
    let at = |i: isize| line[i.rem_euclid(n as isize) as usize];
    let mut sum = [0u32; 4];
    for i in -(radius as isize)..=radius as isize {
        for (s, v) in sum.iter_mut().zip(at(i)) {
            *s += v as u32;
        }
    }
    for i in 0..n {
        let o = start + i * stride;
        for (out, s) in px[o..o + 4].iter_mut().zip(sum) {
            *out = ((s + span / 2) / span) as u8;
        }
        let (add, sub) = (at(i as isize + radius as isize + 1), at(i as isize - radius as isize));
        for ((s, a), b) in sum.iter_mut().zip(add).zip(sub) {
            *s = *s + a as u32 - b as u32;
        }
    }
}

/// A `w` x `h` picture with a `pad`-texel border taken from the opposite
/// edge, as if it repeated.
fn padded_wrap(px: &[u8], w: usize, h: usize, pad: usize) -> Vec<u8> {
    let (pw, ph) = (w + 2 * pad, h + 2 * pad);
    let mut out = Vec::with_capacity(pw * ph * 4);
    for y in 0..ph {
        let row = &px[((y + h * pad - pad) % h) * w * 4..][..w * 4];
        for x in 0..pw {
            let sx = (x + w * pad - pad) % w;
            out.extend_from_slice(&row[sx * 4..][..4]);
        }
    }
    out
}

/// A `w` x `h` 4-byte-per-pixel picture, mirrored left to right and/or
/// upside down.
fn flip(px: &[u8], w: usize, h: usize, x: bool, y: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(px.len());
    for row in 0..h {
        let src = &px[(if y { h - 1 - row } else { row }) * w * 4..][..w * 4];
        if x {
            for p in src.as_chunks::<4>().0.iter().rev() {
                out.extend_from_slice(p);
            }
        } else {
            out.extend_from_slice(src);
        }
    }
    out
}

/// A `w` x `h` picture with a `pad`-texel border repeating its edge pixels.
fn padded(px: &[u8], w: usize, h: usize, pad: usize) -> Vec<u8> {
    let (pw, ph) = (w + 2 * pad, h + 2 * pad);
    let mut out = Vec::with_capacity(pw * ph * 4);
    for y in 0..ph {
        let row = &px[(y.saturating_sub(pad).min(h - 1)) * w * 4..][..w * 4];
        for _ in 0..pad {
            out.extend_from_slice(&row[..4]);
        }
        out.extend_from_slice(row);
        for _ in 0..pad {
            out.extend_from_slice(&row[(w - 1) * 4..]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{box_blur_wrap, flip, mirror_tile, padded, padded_wrap};

    #[test]
    fn padding_repeats_the_edges() {
        // 2x1 picture: 1 2.
        let px: Vec<u8> = [1u8, 2].iter().flat_map(|&v| [v; 4]).collect();
        let out: Vec<u8> = padded(&px, 2, 1, 1).chunks(4).map(|p| p[0]).collect();
        assert_eq!(out, [1, 1, 2, 2, 1, 1, 2, 2, 1, 1, 2, 2]);
    }

    #[test]
    fn flip_mirrors_each_way() {
        // 2x2 picture: a b / c d, one byte per channel.
        let px: Vec<u8> = [1u8, 2, 3, 4].iter().flat_map(|&v| [v; 4]).collect();
        let first = |v: Vec<u8>| v.chunks(4).map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(first(flip(&px, 2, 2, false, false)), [1, 2, 3, 4]);
        assert_eq!(first(flip(&px, 2, 2, true, false)), [2, 1, 4, 3]);
        assert_eq!(first(flip(&px, 2, 2, false, true)), [3, 4, 1, 2]);
        assert_eq!(first(flip(&px, 2, 2, true, true)), [4, 3, 2, 1]);
    }

    #[test]
    fn mirror_tile_lays_out_the_four_flips() {
        // 2x1 picture: 1 2 -> 1 2 2 1 / 1 2 2 1.
        let px: Vec<u8> = [1u8, 2].iter().flat_map(|&v| [v; 4]).collect();
        let first = |v: Vec<u8>| v.chunks(4).map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(first(mirror_tile(&px, 2, 1)), [1, 2, 2, 1, 1, 2, 2, 1]);
    }

    #[test]
    fn blur_keeps_flat_colour_and_wraps() {
        let mut flat = vec![100u8; 8 * 4 * 4];
        box_blur_wrap(&mut flat, 8, 4, 2, 3);
        assert!(flat.iter().all(|&v| v == 100));
        // One bright pixel at x = 0 spreads to both x = 1 and x = 7
        // (around the edge) by the same amount, and no further.
        let mut px = vec![0u8; 8 * 4];
        px[..4].copy_from_slice(&[255; 4]);
        box_blur_wrap(&mut px, 8, 1, 1, 1);
        assert_eq!(px[4], px[7 * 4]);
        assert!(px[4] > 0 && px[2 * 4] == 0);
    }

    #[test]
    fn wrap_padding_takes_the_far_edge() {
        // 3x1 picture: 1 2 3 -> 3 1 2 3 1 (each row).
        let px: Vec<u8> = [1u8, 2, 3].iter().flat_map(|&v| [v; 4]).collect();
        let out: Vec<u8> = padded_wrap(&px, 3, 1, 1).chunks(4).map(|p| p[0]).collect();
        assert_eq!(out, [3, 1, 2, 3, 1, 3, 1, 2, 3, 1, 3, 1, 2, 3, 1]);
    }
}
