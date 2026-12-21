//! Small, quick animations: things fade and settle into place as they
//! appear. Each plays once per element id, so an id that changes (a tab
//! becoming the shown one, a new menu) plays it again.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui::*;

pub const FAST: Duration = Duration::from_millis(140);
pub const NORMAL: Duration = Duration::from_millis(240);

/// Windows' "Animation effects" are off (Settings > Accessibility > Visual
/// effects): things are simply there. Looked up at most every two seconds.
pub fn reduced() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, off)) = c.filter(|(at, _)| at.elapsed() < Duration::from_secs(2)) {
        return off;
    }
    let mut on = windows::core::BOOL::from(true);
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let off = asked.is_ok() && !on.as_bool();
    *c = Some((Instant::now(), off));
    off
}

/// An animation that takes `d`, or no time at all with animations off.
pub fn timed(d: Duration) -> Animation {
    Animation::new(if reduced() { Duration::from_millis(1) } else { d })
}

fn ease() -> impl Fn(f32) -> f32 {
    ease_out_quint()
}

/// Fades in, up to `to` opacity.
pub fn fade<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    d: Duration,
    to: f32,
) -> AnimationElement<E> {
    el.with_animation(id, timed(d).with_easing(ease()), move |el, t| el.opacity(t * to))
}

/// Fades in while sliding `dy` pixels to its `top` (an absolute element).
pub fn rise<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    d: Duration,
    top: Pixels,
    dy: f32,
    to: f32,
) -> AnimationElement<E> {
    el.with_animation(id, timed(d).with_easing(ease()), move |el, t| {
        el.top(top + px(dy * (1. - t))).opacity(t * to)
    })
}

/// A whole-number key for element ids from a window id and a few flags.
pub fn key(id: isize, salt: u64) -> u64 {
    (id as u64).wrapping_mul(31).wrapping_add(salt)
}
