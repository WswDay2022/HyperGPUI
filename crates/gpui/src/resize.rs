//! Rectangular resize handles for native windows.

use crate::{Bounds, CursorStyle, Edges, Pixels, Point, ResizeEdge, Tiling};

/// The sides and corners of a window that can start native resizing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResizeRegion {
    border_width: Pixels,
    corner_size: Pixels,
    enabled: Edges<bool>,
}

impl ResizeRegion {
    /// Creates handles just inside the outer edges. Invalid widths disable all handles.
    pub fn new(border_width: Pixels) -> Self {
        let width = nonnegative(border_width);
        Self {
            border_width: width,
            corner_size: width,
            enabled: Edges::all(true),
        }
    }

    /// Sets the reach of each corner along the two neighboring edge strips.
    pub fn corner_size(mut self, corner_size: Pixels) -> Self {
        self.corner_size = nonnegative(corner_size);
        self
    }

    /// Enables or disables individual sides. Corners require both adjacent sides.
    pub fn enabled_edges(mut self, enabled: Edges<bool>) -> Self {
        self.enabled = enabled;
        self
    }

    /// Excludes tiled sides without re-enabling any disabled side.
    pub fn without_tiled_edges(mut self, tiling: Tiling) -> Self {
        self.enabled.top &= !tiling.top;
        self.enabled.right &= !tiling.right;
        self.enabled.bottom &= !tiling.bottom;
        self.enabled.left &= !tiling.left;
        self
    }

    /// Returns the handle at this window-space position. The outer bounds are half-open.
    pub fn hit_test(self, position: Point<Pixels>, bounds: Bounds<Pixels>) -> Option<ResizeEdge> {
        let (x, y) = (position.x.0, position.y.0);
        let (left, top) = (bounds.origin.x.0, bounds.origin.y.0);
        let (right, bottom) = (bounds.right().0, bounds.bottom().0);
        let strip = self.border_width.0;
        if ![x, y, left, top, right, bottom]
            .into_iter()
            .all(f32::is_finite)
            || !(left <= x && x < right && top <= y && y < bottom)
            || strip == 0.0
        {
            return None;
        }

        let (l, r, t, b) = (x - left, right - x, y - top, bottom - y);
        let corner = self.corner_size.0;
        let (near_l, near_r) = (l < r && l < corner, r <= l && r <= corner);
        let (near_t, near_b) = (t < b && t < corner, b <= t && b <= corner);
        let (at_l, at_r, at_t, at_b) = (l < strip, r <= strip, t < strip, b <= strip);
        let e = self.enabled;
        for (inside, edge) in [
            (
                e.top && e.left && near_t && near_l && (at_t || at_l),
                ResizeEdge::TopLeft,
            ),
            (
                e.top && e.right && near_t && near_r && (at_t || at_r),
                ResizeEdge::TopRight,
            ),
            (
                e.bottom && e.left && near_b && near_l && (at_b || at_l),
                ResizeEdge::BottomLeft,
            ),
            (
                e.bottom && e.right && near_b && near_r && (at_b || at_r),
                ResizeEdge::BottomRight,
            ),
        ] {
            if inside {
                return Some(edge);
            }
        }
        [
            (at_t && e.top, t, ResizeEdge::Top),
            (at_r && e.right, r, ResizeEdge::Right),
            (at_b && e.bottom, b, ResizeEdge::Bottom),
            (at_l && e.left, l, ResizeEdge::Left),
        ]
        .into_iter()
        .filter(|(inside, _, _)| *inside)
        .min_by(|(_, a, _), (_, b, _)| a.total_cmp(b))
        .map(|(_, _, edge)| edge)
    }
}

impl From<ResizeEdge> for CursorStyle {
    fn from(edge: ResizeEdge) -> Self {
        match edge {
            ResizeEdge::Top => Self::ResizeUp,
            ResizeEdge::Right => Self::ResizeRight,
            ResizeEdge::Bottom => Self::ResizeDown,
            ResizeEdge::Left => Self::ResizeLeft,
            ResizeEdge::TopLeft | ResizeEdge::BottomRight => Self::ResizeUpLeftDownRight,
            ResizeEdge::TopRight | ResizeEdge::BottomLeft => Self::ResizeUpRightDownLeft,
        }
    }
}

fn nonnegative(value: Pixels) -> Pixels {
    if value.0.is_finite() && value.0 > 0.0 {
        value
    } else {
        Pixels(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::ResizeRegion;
    use crate::{Bounds, CursorStyle, ResizeEdge, Tiling, point, px, size};

    #[test]
    fn resize_region_hits_edges_and_corners_and_respects_tiling() {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(80.)));
        let region = ResizeRegion::new(px(4.)).corner_size(px(8.));
        for (x, y, expected) in [
            (10., 20., Some(ResizeEdge::TopLeft)),
            (109., 22., Some(ResizeEdge::TopRight)),
            (11., 99., Some(ResizeEdge::BottomLeft)),
            (109., 99., Some(ResizeEdge::BottomRight)),
            (60., 20., Some(ResizeEdge::Top)),
            (109., 60., Some(ResizeEdge::Right)),
            (60., 99., Some(ResizeEdge::Bottom)),
            (10., 60., Some(ResizeEdge::Left)),
            (60., 60., None),
            (110., 50., None),
            (60., 100., None),
            (f32::NAN, 20., None),
        ] {
            assert_eq!(region.hit_test(point(px(x), px(y)), bounds), expected);
        }
        let tiled = region.without_tiled_edges(Tiling {
            left: true,
            ..Default::default()
        });
        assert_eq!(tiled.hit_test(bounds.origin, bounds), Some(ResizeEdge::Top));
        assert_eq!(tiled.hit_test(point(px(10.), px(60.)), bounds), None);
        assert_eq!(
            CursorStyle::from(ResizeEdge::TopRight),
            CursorStyle::ResizeUpRightDownLeft
        );
        assert_eq!(
            CursorStyle::from(ResizeEdge::BottomRight),
            CursorStyle::ResizeUpLeftDownRight
        );
    }
}
