//! Where picture-in-picture tiles rest and how they get there: the four
//! corners of the work area, tiles stacking in a corner without overlap,
//! tucking against a side edge, and the spring that carries them. Pure
//! functions of screen geometry (physical pixels), so they're tested here.

/// `(x, y, w, h)`.
pub(super) type Rect = (f64, f64, f64, f64);
/// `(left, top, right, bottom)`: the work area tiles live in.
pub(super) type Area = (f64, f64, f64, f64);

/// Seconds of release velocity projected forward to pick where a tile
/// thrown across the screen rests (it carries on that far, then settles).
pub(super) const PROJECT: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub(super) fn of(left: bool, top: bool) -> Corner {
        match (left, top) {
            (true, true) => Corner::TopLeft,
            (false, true) => Corner::TopRight,
            (true, false) => Corner::BottomLeft,
            (false, false) => Corner::BottomRight,
        }
    }

    pub(super) fn left(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::BottomLeft)
    }

    pub(super) fn top(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::TopRight)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
}

/// Where a tile rests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Rest {
    Corner(Corner),
    /// Pushed past a side edge, only a sliver showing; `y` is its top.
    Tucked(Side, f64),
}

/// The corner whose quarter of the area `p` is in.
pub(super) fn nearest_corner((l, t, r, b): Area, p: (f64, f64)) -> Corner {
    Corner::of(p.0 < (l + r) / 2.0, p.1 < (t + b) / 2.0)
}

/// Top-left positions for tiles of `sizes` stacked in `corner`, in stack
/// order (the first nearest the corner), `margin` in from the edges and
/// `gap` apart. A stack that would reach past the far edge goes on in a new
/// column further in, so tiles never overlap.
pub(super) fn stack((l, t, r, b): Area, margin: f64, gap: f64, corner: Corner, sizes: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let room = (b - t - 2.0 * margin).max(0.0);
    let mut out = Vec::with_capacity(sizes.len());
    // How far along the column (from the corner) and in from the side edge.
    let (mut along, mut inward, mut column_w) = (0.0_f64, 0.0_f64, 0.0_f64);
    for &(w, h) in sizes {
        if along > 0.0 && along + h > room {
            inward += column_w + gap;
            (along, column_w) = (0.0, 0.0);
        }
        let x = if corner.left() { l + margin + inward } else { r - margin - inward - w };
        // Too many columns for the area: keep the tile on screen (it then
        // overlaps its neighbour) rather than running off the far edge.
        let x = x.min(r - margin - w).max(l + margin);
        let y = if corner.top() { t + margin + along } else { b - margin - along - h };
        out.push((x, y));
        along += h + gap;
        column_w = column_w.max(w);
    }
    out
}

/// A tucked tile's left edge: all but `sliver` of it past the side.
pub(super) fn tucked_x((l, _, r, _): Area, side: Side, w: f64, sliver: f64) -> f64 {
    match side {
        Side::Left => l - w + sliver,
        Side::Right => r - sliver,
    }
}

/// A tucked tile's top, kept within the area's margins.
pub(super) fn tucked_y((_, t, _, b): Area, margin: f64, y: f64, h: f64) -> f64 {
    y.min(b - margin - h).max(t + margin)
}

/// Where a tile let go at `rect`, moving at `vel` (px/s), comes to rest:
/// tucked if it's (or is thrown) past a side edge, else the corner it's
/// heading for.
pub(super) fn release(area: Area, margin: f64, (x, y, w, h): Rect, vel: (f64, f64)) -> Rest {
    let (l, t, r, b) = area;
    let c = (x + w / 2.0, y + h / 2.0);
    let p = (c.0 + vel.0 * PROJECT, c.1 + vel.1 * PROJECT);
    let ty = tucked_y(area, margin, y + vel.1 * PROJECT, h);
    if c.0 < l || p.0 < l - w / 2.0 {
        return Rest::Tucked(Side::Left, ty);
    }
    if c.0 > r || p.0 > r + w / 2.0 {
        return Rest::Tucked(Side::Right, ty);
    }
    Rest::Corner(nearest_corner(area, (p.0.clamp(l, r), p.1.clamp(t, b))))
}

/// A tucked tile brought back: the corner on its side nearest where it is.
pub(super) fn untuck(area: Area, side: Side, (_, y, _, h): Rect) -> Corner {
    let (_, t, _, b) = area;
    Corner::of(side == Side::Left, y + h / 2.0 < (t + b) / 2.0)
}

/// A tile's width for `want`, kept within `min_w..=max_w` and short enough
/// (at `aspect`, width over height) to stay under `max_h`.
pub(super) fn fit_width(want: f64, aspect: f64, min_w: f64, max_w: f64, max_h: f64) -> f64 {
    let aspect = aspect.max(0.05);
    // The height cap comes last: a very tall, narrow window gets a tile
    // narrower than `min_w` rather than one taller than the work area.
    want.min(max_w).max(min_w.min(max_w)).min(max_h * aspect)
}

/// A damped spring along one axis: a little overshoot, settling in about
/// a third of a second.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spring {
    pub(super) pos: f64,
    pub(super) vel: f64,
    pub(super) target: f64,
}

const STIFFNESS: f64 = 260.0;
const DAMPING_RATIO: f64 = 0.8;
/// Steps of at most this long (s), so a late frame doesn't blow it up.
const SUBSTEP: f64 = 1.0 / 240.0;

impl Spring {
    pub(super) fn at(pos: f64) -> Spring {
        Spring { pos, vel: 0.0, target: pos }
    }

    pub(super) fn step(&mut self, dt: f64) {
        let damping = 2.0 * DAMPING_RATIO * STIFFNESS.sqrt();
        let mut left = dt.clamp(0.0, 0.1);
        while left > 0.0 {
            let h = left.min(SUBSTEP);
            let a = -STIFFNESS * (self.pos - self.target) - damping * self.vel;
            self.vel += a * h;
            self.pos += self.vel * h;
            left -= h;
        }
        if self.settled() {
            (self.pos, self.vel) = (self.target, 0.0);
        }
    }

    pub(super) fn settled(&self) -> bool {
        (self.pos - self.target).abs() < 0.5 && self.vel.abs() < 6.0
    }

    /// Jumps straight there.
    pub(super) fn set(&mut self, pos: f64) {
        (self.pos, self.vel, self.target) = (pos, 0.0, pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Area = (0.0, 0.0, 1920.0, 1040.0);

    #[test]
    fn nearest_corner_is_the_quarter() {
        assert_eq!(nearest_corner(AREA, (100.0, 100.0)), Corner::TopLeft);
        assert_eq!(nearest_corner(AREA, (1500.0, 100.0)), Corner::TopRight);
        assert_eq!(nearest_corner(AREA, (100.0, 900.0)), Corner::BottomLeft);
        assert_eq!(nearest_corner(AREA, (1500.0, 900.0)), Corner::BottomRight);
    }

    #[test]
    fn tiles_stack_away_from_their_corner_without_overlap() {
        let sizes = [(320.0, 180.0), (320.0, 240.0)];
        let br = stack(AREA, 16.0, 12.0, Corner::BottomRight, &sizes);
        assert_eq!(br[0], (1920.0 - 16.0 - 320.0, 1040.0 - 16.0 - 180.0));
        assert_eq!(br[1], (1920.0 - 16.0 - 320.0, 1040.0 - 16.0 - 180.0 - 12.0 - 240.0));
        let tl = stack(AREA, 16.0, 12.0, Corner::TopLeft, &sizes);
        assert_eq!(tl, vec![(16.0, 16.0), (16.0, 16.0 + 180.0 + 12.0)]);
        // Neighbours never overlap.
        for s in [&br, &tl] {
            let (a, b) = ((s[0].1, s[0].1 + 180.0), (s[1].1, s[1].1 + 240.0));
            assert!(a.1 <= b.0 || b.1 <= a.0);
        }
    }

    #[test]
    fn a_full_column_wraps_inward() {
        let sizes = [(300.0, 400.0), (300.0, 400.0), (200.0, 400.0)];
        let s = stack(AREA, 16.0, 12.0, Corner::TopRight, &sizes);
        assert_eq!(s[0], (1920.0 - 16.0 - 300.0, 16.0));
        assert_eq!(s[1], (1920.0 - 16.0 - 300.0, 16.0 + 412.0));
        // The third doesn't fit under them: a new column to their left.
        assert_eq!(s[2], (1920.0 - 16.0 - 300.0 - 12.0 - 200.0, 16.0));
    }

    #[test]
    fn let_go_in_place_rests_in_the_nearest_corner() {
        let r = release(AREA, 16.0, (1400.0, 700.0, 320.0, 180.0), (0.0, 0.0));
        assert_eq!(r, Rest::Corner(Corner::BottomRight));
        let r = release(AREA, 16.0, (300.0, 200.0, 320.0, 180.0), (0.0, 0.0));
        assert_eq!(r, Rest::Corner(Corner::TopLeft));
    }

    #[test]
    fn a_throw_carries_to_the_corner_it_heads_for() {
        // Let go bottom-right but thrown up and left, hard.
        let r = release(AREA, 16.0, (1400.0, 700.0, 320.0, 180.0), (-4000.0, -3000.0));
        assert_eq!(r, Rest::Corner(Corner::TopLeft));
        // A gentle nudge doesn't change quarters.
        let r = release(AREA, 16.0, (1400.0, 700.0, 320.0, 180.0), (-200.0, 0.0));
        assert_eq!(r, Rest::Corner(Corner::BottomRight));
    }

    #[test]
    fn past_a_side_edge_tucks() {
        // Centre past the right edge.
        let r = release(AREA, 16.0, (1800.0, 400.0, 320.0, 180.0), (0.0, 0.0));
        assert_eq!(r, Rest::Tucked(Side::Right, 400.0));
        // Thrown hard at the left edge from well inside.
        let r = release(AREA, 16.0, (200.0, 400.0, 320.0, 180.0), (-5000.0, 0.0));
        assert_eq!(r, Rest::Tucked(Side::Left, 400.0));
        // Off the bottom: kept within the margins.
        let r = release(AREA, 16.0, (1800.0, 1000.0, 320.0, 180.0), (0.0, 0.0));
        assert_eq!(r, Rest::Tucked(Side::Right, 1040.0 - 16.0 - 180.0));
    }

    #[test]
    fn a_tucked_tile_shows_only_its_sliver() {
        let x = tucked_x(AREA, Side::Right, 320.0, 18.0);
        assert_eq!(1920.0 - x, 18.0);
        let x = tucked_x(AREA, Side::Left, 320.0, 18.0);
        assert_eq!(x + 320.0, 18.0);
        assert_eq!(untuck(AREA, Side::Left, (x, 100.0, 320.0, 180.0)), Corner::TopLeft);
        assert_eq!(untuck(AREA, Side::Right, (x, 800.0, 320.0, 180.0)), Corner::BottomRight);
    }

    #[test]
    fn width_stays_in_its_limits() {
        assert_eq!(fit_width(320.0, 16.0 / 9.0, 200.0, 640.0, 500.0), 320.0);
        assert_eq!(fit_width(100.0, 16.0 / 9.0, 200.0, 640.0, 500.0), 200.0);
        assert_eq!(fit_width(900.0, 16.0 / 9.0, 200.0, 640.0, 500.0), 640.0);
        // A tall window is kept short enough.
        assert_eq!(fit_width(320.0, 0.5, 120.0, 640.0, 400.0), 200.0);
    }

    #[test]
    fn a_very_tall_window_never_gets_a_tile_taller_than_the_area() {
        // 180x1040 on a 1040px area: the 180px floor must not win.
        let w = fit_width(320.0, 180.0 / 1040.0, 180.0, 640.0, 1008.0);
        assert!(w / (180.0 / 1040.0) <= 1008.0 + 1e-9, "tile {w} wide is too tall");
        let w = fit_width(320.0, 0.05, 180.0, 640.0, 1008.0);
        assert!(w / 0.05 <= 1008.0 + 1e-9);
    }

    #[test]
    fn a_stack_never_runs_off_the_far_edge() {
        // Five 640x180 tiles in a 1040px-tall area: two a column, so the
        // third column would start past 1920 without the clamp.
        let sizes = [(640.0, 360.0); 5];
        for c in [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight] {
            for (x, _) in stack(AREA, 16.0, 12.0, c, &sizes) {
                assert!(x >= 16.0 && x + 640.0 <= 1920.0 - 16.0, "{c:?}: x={x}");
            }
        }
    }

    #[test]
    fn spring_settles_on_target_with_little_overshoot() {
        let mut s = Spring::at(0.0);
        s.target = 1000.0;
        let mut peak = 0.0_f64;
        let mut t = 0.0;
        while !s.settled() && t < 3.0 {
            s.step(1.0 / 144.0);
            peak = peak.max(s.pos);
            t += 1.0 / 144.0;
        }
        assert_eq!(s.pos, 1000.0);
        assert!(t < 0.8, "took {t}s");
        assert!(peak < 1000.0 * 1.05, "overshot to {peak}");
        assert!(peak > 1000.0, "a little overshoot");
    }

    #[test]
    fn spring_survives_a_long_frame() {
        let mut s = Spring::at(0.0);
        s.target = 500.0;
        s.step(0.5);
        assert!(s.pos.is_finite() && s.pos > 0.0 && s.pos < 600.0);
    }
}
