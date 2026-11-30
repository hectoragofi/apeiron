//! The How to use manual as data: every chapter, gesture and key in one
//! table (`MANUAL`), and the little touchpad animations that act the
//! gestures out (`frame`). The settings window draws it (see
//! `settings_window::help`); add or change a feature here and the page
//! follows.
//!
//! Keys that live in settings are read from them, so a rebound shortcut
//! shows as rebound. Fixed keys are written out as they're pressed.

use crate::settings::Settings;

/// A touchpad gesture the manual acts out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    /// Two fingers sliding together.
    Scroll2,
    /// Two fingers pinching together (zoom out).
    Pinch,
    /// Two fingers spreading over a window, which grows to fill the pad.
    PinchInto,
    /// Four fingers sliding together.
    Drag4,
    /// Four fingers down and up at once.
    Tap4,
    /// Thumb and three fingers spreading apart.
    Spread4,
    /// One tap on a window.
    Click,
    /// Two taps on a window, which then glides to the middle.
    DoubleClick,
}

/// The keys for an entry.
#[derive(Clone, Copy)]
pub enum Keys {
    /// A shortcut from settings, so rebinding shows up. Empty is "Not set".
    Setting(fn(&Settings) -> String),
    /// Fixed keys as written: caps split at `+` ("Ctrl+Alt+P", "Esc").
    Fixed(&'static str),
}

impl Keys {
    /// The key caps to draw, or none when the shortcut isn't set.
    pub fn caps(self, s: &Settings) -> Vec<String> {
        match self {
            Keys::Setting(f) => crate::hotkey::caps(&f(s)),
            Keys::Fixed(k) => k.split('+').map(str::to_string).collect(),
        }
    }
}

/// What an entry shows beside its words.
#[derive(Clone, Copy)]
pub enum Show {
    /// A looping touchpad animation.
    Gesture(Gesture),
    /// Key caps.
    Keys(Keys),
    /// Just the words.
    Text,
}

pub struct Entry {
    pub title: &'static str,
    pub body: &'static str,
    pub show: Show,
}

pub struct Chapter {
    pub title: &'static str,
    pub intro: &'static str,
    pub entries: &'static [Entry],
}

const fn gesture(title: &'static str, body: &'static str, g: Gesture) -> Entry {
    Entry { title, body, show: Show::Gesture(g) }
}

const fn keys(title: &'static str, k: &'static str) -> Entry {
    Entry { title, body: "", show: Show::Keys(Keys::Fixed(k)) }
}

const fn setting(title: &'static str, f: fn(&Settings) -> String) -> Entry {
    Entry { title, body: "", show: Show::Keys(Keys::Setting(f)) }
}

const fn text(title: &'static str, body: &'static str) -> Entry {
    Entry { title, body, show: Show::Text }
}

/// Tab N's setting stands for nine shortcuts: its modifiers with 1 to 9.
fn tab_range(key: &str) -> String {
    match key.rsplit_once('+') {
        Some((mods, _)) => format!("{mods}+1\u{2013}9"),
        None => String::new(),
    }
}

/// The whole manual, in reading order. The last chapter, every shortcut,
/// is gathered from the others when drawn (see `all_keys`).
pub const MANUAL: &[Chapter] = &[
    Chapter {
        title: "The basics",
        intro: "Your desktop is an endless canvas. Every window has its own spot on it, side by side, and instead of stacking windows you move the camera. At 1:1 you work as usual; zoom out to see everything, then step back into the window you want.",
        entries: &[
            setting("Overview: see every window, or go back in", |s| s.key_overview.clone()),
            setting("Find a window by its title or app", |s| s.key_find.clone()),
            setting("Tidy every window into neat rows", |s| s.key_tidy.clone()),
            text("Your layout stays", "Windows keep their canvas spots between sessions. Quitting puts every window back on the normal desktop first."),
        ],
    },
    Chapter {
        title: "Gestures",
        intro: "On a precision touchpad. Four-finger gestures reach Apeiron once Windows' own are off: Settings › Bluetooth & devices › Touchpad › Four-finger gestures › Nothing.",
        entries: &[
            gesture("Two-finger scroll", "Pans the canvas over the empty desktop and in the overview.", Gesture::Scroll2),
            gesture("Pinch", "Zooms out, and back in, around your fingers.", Gesture::Pinch),
            gesture("Pinch in over a window", "Steps into that window at 1:1.", Gesture::PinchInto),
            gesture("Four-finger drag", "Pans from anywhere, even over a window.", Gesture::Drag4),
            gesture("Four-finger tap", "Opens the overview. Tap again to go back in.", Gesture::Tap4),
            gesture("Spread thumb and three fingers", "Shows the desktop. Do it again to bring the windows back.", Gesture::Spread4),
        ],
    },
    Chapter {
        title: "In the overview",
        intro: "Zoomed out, the windows are still live. Hover one and you can type into it.",
        entries: &[
            gesture("Click a window", "Steps into it right where it is.", Gesture::Click),
            gesture("Double-click a window", "Brings it to the middle, then steps in.", Gesture::DoubleClick),
            keys("Step into the window under the pointer", "Enter"),
            keys("Back to where you were", "Esc"),
            keys("Peek at a window full size while held", "Space"),
            keys("Close the selected windows", "Delete"),
            keys("Add a window to the selection", "Ctrl+Click"),
            keys("Drag a window without snapping", "Alt+Drag"),
            text("Type to search", "With the pointer over empty canvas, just start typing."),
        ],
    },
    Chapter {
        title: "Placing windows",
        intro: "Move & Resize the window in front from the keyboard. Its spot on the canvas moves with it.",
        entries: &[
            keys("Left, right, top or bottom half", "Ctrl+Alt+\u{2190} \u{2192} \u{2191} \u{2193}"),
            keys("Quarters: top left, top right, bottom left, bottom right", "Ctrl+Alt+U I J K"),
            keys("Thirds: left, centre, right", "Ctrl+Alt+D F G"),
            keys("Two thirds: left, right", "Ctrl+Alt+E T"),
            keys("Fill the screen", "Ctrl+Alt+Enter"),
            keys("Centre it", "Ctrl+Alt+C"),
            text("Drag in the overview", "Drag a window to move it on the canvas. Its edges snap to its neighbours'."),
        ],
    },
    Chapter {
        title: "Layouts",
        intro: "Save how your windows are arranged, and bring it back whenever you like.",
        entries: &[
            keys("Save the layout", "Ctrl+Alt+Shift+S"),
            keys("Bring back layout 1 to 9", "Ctrl+Alt+Shift+1\u{2013}9"),
            keys("In the overview: save the layout", "Ctrl+S"),
            keys("In the overview: bring back layout 1 to 9", "1\u{2013}9"),
        ],
    },
    Chapter {
        title: "Picture in Picture",
        intro: "Keep any window small and on top while you work in the others.",
        entries: &[
            keys("Picture in Picture for the window in front", "Ctrl+Alt+P"),
            text("From the menu", "Right-click a window in the overview and pick Picture in Picture."),
        ],
    },
    Chapter {
        title: "Tabs",
        intro: "Windows can share one spot as tabs.",
        entries: &[
            text("Make tabs", "Drag a window by its title bar onto another window's title bar."),
            setting("Next tab", |s| s.key_next_tab.clone()),
            setting("Previous tab", |s| s.key_prev_tab.clone()),
            setting("Go to tab 1 to 9 (9 is the last)", |s| tab_range(&s.key_tab_n)),
        ],
    },
    Chapter {
        title: "The desktop",
        intro: "The empty canvas is your desktop, files and all.",
        entries: &[
            text("Show Desktop", "Spread thumb and three fingers and the windows step aside. Do it again to bring them back."),
            text("Desktop files", "Your desktop's files and folders sit on the canvas too."),
            text("Double-click the desktop", "Opens the overview."),
        ],
    },
    Chapter {
        title: "Mouse",
        intro: "No touchpad? The middle button does the moving.",
        entries: &[
            keys("Pan, over any app", "Hold middle+Move"),
            keys("Zoom around the pointer", "Hold middle+Scroll"),
            keys("Zoom, on the desktop or zoomed out", "Scroll"),
            keys("Pan sideways", "Shift+Scroll"),
        ],
    },
    Chapter {
        title: "Takeover mode",
        intro: "Off out of the box. Turn it on and Apeiron answers two of Windows' own keys.",
        entries: &[keys("Overview", "Win+Tab"), keys("Show Desktop", "Win+D")],
    },
    Chapter {
        title: "Apeiron itself",
        intro: "",
        entries: &[
            setting("Settings", |s| s.key_settings.clone()),
            setting("This page", |s| s.key_manual.clone()),
            setting("Quit, putting every window back", |s| s.key_quit.clone()),
        ],
    },
];

/// Every key entry in the manual, chapter by chapter, for the closing list.
pub fn all_keys() -> impl Iterator<Item = (&'static str, Keys)> {
    MANUAL.iter().flat_map(|c| c.entries).filter_map(|e| match e.show {
        Show::Keys(k) => Some((e.title, k)),
        _ => None,
    })
}

// ---- the animations ----------------------------------------------------------

/// One finger on the pad: centre in pad units (0 to 1 across and down),
/// size relative to a resting finger, and opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub alpha: f32,
}

/// A window drawn on the pad: left, top, width, height in pad units, and opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub alpha: f32,
}

/// What the pad shows at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub dots: [Option<Dot>; 4],
    pub window: Option<Rect>,
}

/// How long one loop of a gesture takes, in seconds.
pub fn period(g: Gesture) -> f32 {
    match g {
        Gesture::DoubleClick => 3.2,
        Gesture::Tap4 | Gesture::Click => 2.2,
        _ => 2.6,
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 0 to 1 between `a` and `b`, eased in and out.
fn phase(t: f32, a: f32, b: f32) -> f32 {
    let x = ((t - a) / (b - a)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Fingers land, then lift: in over the first tenth, out near the end, so
/// a loop starts and ends with an empty pad.
fn presence(t: f32) -> f32 {
    phase(t, 0.02, 0.12) * (1.0 - phase(t, 0.78, 0.9))
}

/// A quick tap centred on `at`: visible for about a tenth of the loop.
fn tap(t: f32, at: f32) -> Option<(f32, f32)> {
    let d = (t - at).abs();
    (d < 0.06).then(|| {
        let a = 1.0 - phase(d, 0.03, 0.06);
        (1.0 + 0.25 * (1.0 - d / 0.06), a)
    })
}

fn dot(x: f32, y: f32, alpha: f32) -> Option<Dot> {
    (alpha > 0.0).then_some(Dot { x, y, size: 1.0, alpha })
}

/// Where four fingers rest, side by side: (x, y) in pad units.
const FOUR: [(f32, f32); 4] = [(0.31, 0.58), (0.44, 0.47), (0.57, 0.45), (0.7, 0.52)];

/// The pad at `t` (0 to 1, one loop) of gesture `g`.
pub fn frame(g: Gesture, t: f32) -> Frame {
    let t = t.clamp(0.0, 1.0);
    let a = presence(t);
    let m = phase(t, 0.16, 0.7);
    let mut f = Frame::default();
    match g {
        Gesture::Scroll2 => {
            let y = lerp(0.7, 0.32, m);
            f.dots = [dot(0.43, y, a), dot(0.57, y - 0.03, a), None, None];
        }
        Gesture::Pinch => {
            let d = lerp(0.24, 0.07, m);
            f.dots = [dot(0.5 - d, 0.5 + d * 0.7, a), dot(0.5 + d, 0.5 - d * 0.7, a), None, None];
        }
        Gesture::PinchInto => {
            let d = lerp(0.07, 0.24, m);
            f.dots = [dot(0.5 - d, 0.5 + d * 0.7, a), dot(0.5 + d, 0.5 - d * 0.7, a), None, None];
            let w = lerp(0.36, 0.92, m);
            let h = lerp(0.36, 0.9, m);
            f.window = Some(Rect { x: 0.5 - w / 2.0, y: 0.5 - h / 2.0, w, h, alpha: 1.0 - phase(t, 0.86, 0.98) });
        }
        Gesture::Drag4 => {
            let dx = lerp(-0.13, 0.13, m);
            for (d, (x, y)) in f.dots.iter_mut().zip(FOUR) {
                *d = dot(x + dx, y, a);
            }
        }
        Gesture::Tap4 => {
            if let Some((size, alpha)) = tap(t, 0.35) {
                for (d, (x, y)) in f.dots.iter_mut().zip(FOUR) {
                    *d = Some(Dot { x, y, size, alpha });
                }
            }
        }
        Gesture::Spread4 => {
            // Fingers up top, the thumb below; all move away from the middle.
            let k = lerp(1.0, 1.7, m);
            let (cx, cy) = (0.52, 0.5);
            let pts = [(0.38, 0.72), (0.4, 0.42), (0.52, 0.37), (0.64, 0.41)];
            for (i, (x, y)) in pts.into_iter().enumerate() {
                f.dots[i] = dot(cx + (x - cx) * k, cy + (y - cy) * k, a);
            }
        }
        Gesture::Click => {
            let alpha = phase(t, 0.0, 0.1) * (1.0 - phase(t, 0.85, 0.97));
            f.window = Some(Rect { x: 0.27, y: 0.24, w: 0.46, h: 0.52, alpha });
            if let Some((size, alpha)) = tap(t, 0.38) {
                f.dots[0] = Some(Dot { x: 0.5, y: 0.5, size, alpha });
            }
        }
        Gesture::DoubleClick => {
            // Off to one side, double-tapped, then it glides to the middle.
            let g = phase(t, 0.5, 0.74);
            let (w, h) = (lerp(0.34, 0.5, g), lerp(0.38, 0.56, g));
            let (x, y) = (lerp(0.1, 0.5 - w / 2.0, g), lerp(0.14, 0.5 - h / 2.0, g));
            let alpha = phase(t, 0.0, 0.08) * (1.0 - phase(t, 0.86, 0.97));
            f.window = Some(Rect { x, y, w, h, alpha });
            let centre = (0.1 + 0.17, 0.14 + 0.19);
            if let Some((size, alpha)) = tap(t, 0.24).or_else(|| tap(t, 0.38)) {
                f.dots[0] = Some(Dot { x: centre.0, y: centre.1, size, alpha });
            }
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Gesture; 8] = [
        Gesture::Scroll2,
        Gesture::Pinch,
        Gesture::PinchInto,
        Gesture::Drag4,
        Gesture::Tap4,
        Gesture::Spread4,
        Gesture::Click,
        Gesture::DoubleClick,
    ];

    #[test]
    fn fingers_stay_on_the_pad_and_loops_start_empty() {
        for g in ALL {
            for i in 0..=200 {
                let f = frame(g, i as f32 / 200.0);
                for d in f.dots.iter().flatten() {
                    assert!((0.0..=1.0).contains(&d.x) && (0.0..=1.0).contains(&d.y), "{g:?} {i}: {d:?}");
                    assert!((0.0..=1.0).contains(&d.alpha), "{g:?} {i}");
                }
            }
            // Seamless loop: no finger showing at either end.
            for t in [0.0, 1.0] {
                assert!(frame(g, t).dots.iter().flatten().all(|d| d.alpha < 0.01), "{g:?} at {t}");
            }
        }
    }

    #[test]
    fn pinch_closes_and_spread_opens() {
        let gap = |f: Frame| {
            let (a, b) = (f.dots[0].unwrap(), f.dots[1].unwrap());
            ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
        };
        assert!(gap(frame(Gesture::Pinch, 0.7)) < gap(frame(Gesture::Pinch, 0.2)));
        assert!(gap(frame(Gesture::PinchInto, 0.7)) > gap(frame(Gesture::PinchInto, 0.2)));
        let w = |t| frame(Gesture::PinchInto, t).window.unwrap().w;
        assert!(w(0.7) > w(0.2));
    }

    #[test]
    fn taps_are_brief() {
        let shown = |g, n: usize| (0..n).filter(|&i| frame(g, i as f32 / n as f32).dots[0].is_some()).count() as f32 / n as f32;
        assert!(shown(Gesture::Tap4, 1000) < 0.15);
        let two = shown(Gesture::DoubleClick, 1000);
        assert!((0.15..0.3).contains(&two), "{two}");
    }

    #[test]
    fn every_chapter_has_entries_and_keys_render() {
        let s = Settings::default();
        assert!(MANUAL.iter().all(|c| !c.entries.is_empty()));
        assert!(all_keys().count() > 20);
        let caps = Keys::Setting(|s| s.key_overview.clone()).caps(&s);
        assert_eq!(caps, ["Ctrl", "Alt", "Z"]);
        assert_eq!(tab_range("Ctrl+Alt+1"), "Ctrl+Alt+1\u{2013}9");
        assert_eq!(tab_range(""), "");
        // Rebinding shows up.
        let rebound = Settings { key_overview: "Shift+Win+O".into(), ..Settings::default() };
        assert_eq!(Keys::Setting(|s| s.key_overview.clone()).caps(&rebound), ["Shift", "Win", "O"]);
    }
}
