//! Move & Resize from the keyboard: where each action puts a window inside
//! the work area of the screen it's on. Pure geometry on visible frames
//! (what's drawn, without the invisible resize borders), with every edge on
//! a whole pixel, so windows put side by side meet with no gap.

/// `(x, y, w, h)`, physical pixels.
pub type Rect = (f64, f64, f64, f64);

/// A place the keyboard can put the window in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    FirstThird,
    CentreThird,
    LastThird,
    FirstTwoThirds,
    LastTwoThirds,
    Full,
    Centre,
}

impl Place {
    pub const ALL: [Place; 15] = [
        Place::Left,
        Place::Right,
        Place::Top,
        Place::Bottom,
        Place::TopLeft,
        Place::TopRight,
        Place::BottomLeft,
        Place::BottomRight,
        Place::FirstThird,
        Place::CentreThird,
        Place::LastThird,
        Place::FirstTwoThirds,
        Place::LastTwoThirds,
        Place::Full,
        Place::Centre,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Place::Left => "Left half",
            Place::Right => "Right half",
            Place::Top => "Top half",
            Place::Bottom => "Bottom half",
            Place::TopLeft => "Top left quarter",
            Place::TopRight => "Top right quarter",
            Place::BottomLeft => "Bottom left quarter",
            Place::BottomRight => "Bottom right quarter",
            Place::FirstThird => "Left third",
            Place::CentreThird => "Centre third",
            Place::LastThird => "Right third",
            Place::FirstTwoThirds => "Left two-thirds",
            Place::LastTwoThirds => "Right two-thirds",
            Place::Full => "Fill the screen",
            Place::Centre => "Centre",
        }
    }

    /// Its settings field and element id.
    pub fn id(self) -> &'static str {
        match self {
            Place::Left => "key_place_left",
            Place::Right => "key_place_right",
            Place::Top => "key_place_top",
            Place::Bottom => "key_place_bottom",
            Place::TopLeft => "key_place_top_left",
            Place::TopRight => "key_place_top_right",
            Place::BottomLeft => "key_place_bottom_left",
            Place::BottomRight => "key_place_bottom_right",
            Place::FirstThird => "key_place_first_third",
            Place::CentreThird => "key_place_centre_third",
            Place::LastThird => "key_place_last_third",
            Place::FirstTwoThirds => "key_place_first_two_thirds",
            Place::LastTwoThirds => "key_place_last_two_thirds",
            Place::Full => "key_place_full",
            Place::Centre => "key_place_centre",
        }
    }

    pub fn default_key(self) -> &'static str {
        match self {
            Place::Left => "Ctrl+Alt+Left",
            Place::Right => "Ctrl+Alt+Right",
            Place::Top => "Ctrl+Alt+Up",
            Place::Bottom => "Ctrl+Alt+Down",
            Place::TopLeft => "Ctrl+Alt+U",
            Place::TopRight => "Ctrl+Alt+I",
            Place::BottomLeft => "Ctrl+Alt+J",
            Place::BottomRight => "Ctrl+Alt+K",
            Place::FirstThird => "Ctrl+Alt+D",
            Place::CentreThird => "Ctrl+Alt+F",
            Place::LastThird => "Ctrl+Alt+G",
            Place::FirstTwoThirds => "Ctrl+Alt+E",
            Place::LastTwoThirds => "Ctrl+Alt+T",
            Place::Full => "Ctrl+Alt+Enter",
            Place::Centre => "Ctrl+Alt+C",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Place::Left | Place::Right | Place::Top | Place::Bottom => {
                "Press again for two-thirds, then one third, then back to half."
            }
            Place::FirstThird | Place::CentreThird | Place::LastThird => "Top to bottom on a screen taller than wide.",
            Place::FirstTwoThirds | Place::LastTwoThirds => "Top to bottom on a screen taller than wide.",
            Place::Full => "Fills the screen's work area without maximizing.",
            Place::Centre => "Keeps its size.",
            _ => "",
        }
    }
}

/// The sizes a repeated half steps through.
const CYCLE: [f64; 3] = [1.0 / 2.0, 2.0 / 3.0, 1.0 / 3.0];
/// How close (px) a window's edges must be to a size to count as at it: apps
/// that size in steps (terminals) land a little short.
const SAME: f64 = 30.0;

/// The whole-pixel span from fraction `a` to `b` of `len` starting at `o`.
fn span(o: f64, len: f64, a: f64, b: f64) -> (f64, f64) {
    let (s, e) = ((o + len * a).round(), (o + len * b).round());
    (s, e - s)
}

fn cols((x, y, w, h): Rect, a: f64, b: f64) -> Rect {
    let (sx, sw) = span(x, w, a, b);
    (sx, y.round(), sw, (y + h).round() - y.round())
}

fn rows((x, y, w, h): Rect, a: f64, b: f64) -> Rect {
    let (sy, sh) = span(y, h, a, b);
    (x.round(), sy, (x + w).round() - x.round(), sh)
}

fn close(a: Rect, b: Rect) -> bool {
    (a.0 - b.0).abs() <= SAME
        && (a.1 - b.1).abs() <= SAME
        && ((a.0 + a.2) - (b.0 + b.2)).abs() <= SAME
        && ((a.1 + a.3) - (b.1 + b.3)).abs() <= SAME
}

/// The visible frame `p` gives a window whose visible frame is now `cur`,
/// inside `work`. Halves cycle: pressed again with the window already at
/// one of their sizes, they take the next.
pub fn target(p: Place, work: Rect, cur: Rect) -> Rect {
    let tall = work.3 > work.2;
    // Along the long side for thirds.
    let third = |a: f64, b: f64| if tall { rows(work, a, b) } else { cols(work, a, b) };
    let cycled = |at: &dyn Fn(f64) -> Rect| {
        let k = CYCLE.iter().position(|&f| close(cur, at(f))).map_or(0, |k| (k + 1) % CYCLE.len());
        at(CYCLE[k])
    };
    match p {
        Place::Left => cycled(&|f| cols(work, 0.0, f)),
        Place::Right => cycled(&|f| cols(work, 1.0 - f, 1.0)),
        Place::Top => cycled(&|f| rows(work, 0.0, f)),
        Place::Bottom => cycled(&|f| rows(work, 1.0 - f, 1.0)),
        Place::TopLeft => rows(cols(work, 0.0, 0.5), 0.0, 0.5),
        Place::TopRight => rows(cols(work, 0.5, 1.0), 0.0, 0.5),
        Place::BottomLeft => rows(cols(work, 0.0, 0.5), 0.5, 1.0),
        Place::BottomRight => rows(cols(work, 0.5, 1.0), 0.5, 1.0),
        Place::FirstThird => third(0.0, 1.0 / 3.0),
        Place::CentreThird => third(1.0 / 3.0, 2.0 / 3.0),
        Place::LastThird => third(2.0 / 3.0, 1.0),
        Place::FirstTwoThirds => third(0.0, 2.0 / 3.0),
        Place::LastTwoThirds => third(1.0 / 3.0, 1.0),
        Place::Full => cols(work, 0.0, 1.0),
        Place::Centre => {
            let (w, h) = (cur.2.min(work.2).round(), cur.3.min(work.3).round());
            ((work.0 + (work.2 - w) / 2.0).round(), (work.1 + (work.3 - h) / 2.0).round(), w, h)
        }
    }
}

/// The window rect `(x, y, w, h)` whose visible frame is `vis`, given its
/// invisible borders `(left, top, right, bottom)`.
pub fn window_rect(vis: Rect, (l, t, r, b): (f64, f64, f64, f64)) -> (i32, i32, i32, i32) {
    let i = |v: f64| v.round() as i32;
    (i(vis.0 - l), i(vis.1 - t), i(vis.2 + l + r), i(vis.3 + t + b))
}

/// `vis` moved the least needed to lie inside `work`, same size (a window
/// that wouldn't shrink to its target, because of a minimum size, still
/// mustn't hang off the edge). Bigger than `work`: its top-left stays in.
pub fn shift_into(work: Rect, vis: Rect) -> Rect {
    let x = vis.0.min(work.0 + work.2 - vis.2).max(work.0);
    let y = vis.1.min(work.1 + work.3 - vis.3).max(work.1);
    (x, y, vis.2, vis.3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_spilled_over_is_shifted_back_in() {
        let work = (0.0, 0.0, 1920.0, 1040.0);
        // Wanted the right half (960 wide) but its minimum is 1200: it
        // starts at 960 and hangs off the edge.
        assert_eq!(shift_into(work, (960.0, 0.0, 1200.0, 1040.0)), (720.0, 0.0, 1200.0, 1040.0));
        // Already inside: untouched.
        assert_eq!(shift_into(work, (100.0, 50.0, 800.0, 600.0)), (100.0, 50.0, 800.0, 600.0));
        // Bigger than the area: top-left stays on screen.
        assert_eq!(shift_into(work, (500.0, 500.0, 2500.0, 1500.0)), (0.0, 0.0, 2500.0, 1500.0));
    }

    const WORK: Rect = (0.0, 0.0, 1920.0, 1032.0);

    #[test]
    fn halves_meet_with_no_gap() {
        let l = target(Place::Left, WORK, (100.0, 100.0, 800.0, 600.0));
        let r = target(Place::Right, WORK, (100.0, 100.0, 800.0, 600.0));
        assert_eq!(l, (0.0, 0.0, 960.0, 1032.0));
        assert_eq!(r, (960.0, 0.0, 960.0, 1032.0));
        assert_eq!(target(Place::Top, WORK, l), (0.0, 0.0, 1920.0, 516.0));
        assert_eq!(target(Place::Bottom, WORK, l), (0.0, 516.0, 1920.0, 516.0));
    }

    #[test]
    fn odd_sizes_still_tile_exactly() {
        let work = (1920.0, 40.0, 1279.0, 1001.0);
        let cur = (0.0, 0.0, 10.0, 10.0);
        let parts = [Place::FirstThird, Place::CentreThird, Place::LastThird].map(|p| target(p, work, cur));
        assert_eq!(parts[0].0, 1920.0);
        assert_eq!(parts[0].0 + parts[0].2, parts[1].0);
        assert_eq!(parts[1].0 + parts[1].2, parts[2].0);
        assert_eq!(parts[2].0 + parts[2].2, 1920.0 + 1279.0);
        let q = [Place::TopLeft, Place::TopRight, Place::BottomLeft, Place::BottomRight].map(|p| target(p, work, cur));
        assert_eq!(q[0].0 + q[0].2, q[1].0);
        assert_eq!(q[0].1 + q[0].3, q[2].1);
        assert_eq!(q[3].0 + q[3].2, 1920.0 + 1279.0);
        assert_eq!(q[3].1 + q[3].3, 40.0 + 1001.0);
        let two = target(Place::FirstTwoThirds, work, cur);
        assert_eq!(two.0 + two.2, parts[1].0 + parts[1].2);
        assert_eq!(target(Place::LastTwoThirds, work, cur).0, parts[1].0);
    }

    #[test]
    fn halves_cycle_through_two_thirds_and_one_third() {
        let away = (300.0, 200.0, 500.0, 400.0);
        let a = target(Place::Left, WORK, away);
        assert_eq!(a.2, 960.0);
        let b = target(Place::Left, WORK, a);
        assert_eq!(b.2, 1280.0);
        let c = target(Place::Left, WORK, b);
        assert_eq!(c.2, 640.0);
        assert_eq!(target(Place::Left, WORK, c), a);
        // A terminal that came up a few pixels short still counts as there.
        let short = (a.0, a.1, a.2 - 9.0, a.3 - 14.0);
        assert_eq!(target(Place::Left, WORK, short), b);
        // Right two-thirds ends on the right edge.
        let r = target(Place::Right, WORK, target(Place::Right, WORK, away));
        assert_eq!((r.0, r.0 + r.2), (640.0, 1920.0));
    }

    #[test]
    fn thirds_run_down_a_portrait_screen() {
        let tall = (0.0, 0.0, 1080.0, 1872.0);
        assert_eq!(target(Place::FirstThird, tall, tall), (0.0, 0.0, 1080.0, 624.0));
        assert_eq!(target(Place::LastTwoThirds, tall, tall), (0.0, 624.0, 1080.0, 1248.0));
    }

    #[test]
    fn full_and_centre() {
        let work = (-1600.0, 0.0, 1600.0, 860.0);
        assert_eq!(target(Place::Full, work, (0.0, 0.0, 1.0, 1.0)), work);
        assert_eq!(target(Place::Centre, work, (5.0, 5.0, 800.0, 600.0)), (-1200.0, 130.0, 800.0, 600.0));
        // Too big for the screen: it's shrunk to fit.
        assert_eq!(target(Place::Centre, work, (5.0, 5.0, 3000.0, 600.0)), (-1600.0, 130.0, 1600.0, 600.0));
    }

    #[test]
    fn window_rect_adds_the_invisible_borders() {
        assert_eq!(window_rect((960.0, 0.0, 960.0, 1032.0), (7.0, 0.0, 7.0, 7.0)), (953, 0, 974, 1039));
    }

    #[test]
    fn every_place_has_a_distinct_default_key() {
        let mut keys: Vec<&str> = Place::ALL.iter().map(|p| p.default_key()).collect();
        assert!(keys.iter().all(|k| crate::hotkey::parse(k).is_some()));
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), Place::ALL.len());
    }
}
