//! The symbolic icons the toolkit's own widgets show, drawn for Meridian
//! and found before the icon theme's: strokes on a [`GRID`] by [`GRID`]
//! grid, each [`WIDTH`] wide with round caps and round joins, in the one
//! color the widget draws them in.

/// The side of the grid the strokes are on.
pub const GRID: f32 = 16.0;
/// The width of every stroke, in the grid's units.
pub const WIDTH: f32 = 1.5;
/// From how many pixels on the layout an icon is drawn on a grid of this
/// side: its shapes as they are, half as large again, and its strokes
/// [`WIDTH`] wide in that grid's units.
pub const LARGE_GRID: f32 = 24.0;

/// How wide an icon's strokes are in [`GRID`]'s units, shown `size`
/// pixels across on the layout.
#[must_use]
pub fn width(size: u32) -> f32 {
    #[expect(clippy::cast_precision_loss, reason = "an icon's size")]
    if size as f32 >= LARGE_GRID {
        WIDTH * GRID / LARGE_GRID
    } else {
        WIDTH
    }
}

/// A step along a stroke, in the grid's units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Move(f32, f32),
    Line(f32, f32),
    /// Bent toward a control point, then to a point.
    Quad(f32, f32, f32, f32),
    /// Bent toward two control points, then to a point.
    Cubic(f32, f32, f32, f32, f32, f32),
    /// Back to where the stroke started, joined there.
    Close,
}

const fn circle(x: f32, y: f32, radius: f32) -> [Step; 6] {
    // How far along its tangent a quarter's control points are.
    let k = 0.552_284_8 * radius;
    [
        Step::Move(x + radius, y),
        Step::Cubic(x + radius, y + k, x + k, y + radius, x, y + radius),
        Step::Cubic(x - k, y + radius, x - radius, y + k, x - radius, y),
        Step::Cubic(x - radius, y - k, x - k, y - radius, x, y - radius),
        Step::Cubic(x + k, y - radius, x + radius, y - k, x + radius, y),
        Step::Close,
    ]
}

const SEARCH_RING: [Step; 6] = circle(7.0, 7.0, 5.0);
const HEAD: [Step; 6] = circle(8.0, 4.5, 3.25);

/// The strokes of the icon `name`, a widget's symbolic one; none for any
/// other, which the icon theme gives.
pub fn strokes(name: &str) -> Option<&'static [&'static [Step]]> {
    use Step::{Close, Cubic, Line, Move, Quad};
    Some(match name {
        "object-select-symbolic" => &[&[Move(2.5, 8.5), Line(6.0, 12.5), Line(13.5, 3.5)]],
        "list-add-symbolic" => &[
            &[Move(8.0, 2.0), Line(8.0, 14.0)],
            &[Move(2.0, 8.0), Line(14.0, 8.0)],
        ],
        "list-remove-symbolic" => &[&[Move(2.0, 8.0), Line(14.0, 8.0)]],
        "go-next-symbolic" => &[&[Move(5.0, 2.0), Line(11.0, 8.0), Line(5.0, 14.0)]],
        "go-previous-symbolic" => &[&[Move(11.0, 2.0), Line(5.0, 8.0), Line(11.0, 14.0)]],
        "go-up-symbolic" => &[&[Move(2.0, 11.0), Line(8.0, 5.0), Line(14.0, 11.0)]],
        "go-down-symbolic" => &[&[Move(2.0, 5.0), Line(8.0, 11.0), Line(14.0, 5.0)]],
        "pan-up-symbolic" => &[&[Move(3.5, 10.25), Line(8.0, 5.75), Line(12.5, 10.25)]],
        "pan-down-symbolic" => &[&[Move(3.5, 5.75), Line(8.0, 10.25), Line(12.5, 5.75)]],
        "window-close-symbolic" => &[
            &[Move(4.5, 4.5), Line(11.5, 11.5)],
            &[Move(11.5, 4.5), Line(4.5, 11.5)],
        ],
        "window-minimize-symbolic" => &[&[Move(4.5, 11.0), Line(11.5, 11.0)]],
        // Squares with each corner cut back 1 and rounded.
        "window-maximize-symbolic" => &[&[
            Move(4.0, 5.0),
            Quad(4.0, 4.0, 5.0, 4.0),
            Line(11.0, 4.0),
            Quad(12.0, 4.0, 12.0, 5.0),
            Line(12.0, 11.0),
            Quad(12.0, 12.0, 11.0, 12.0),
            Line(5.0, 12.0),
            Quad(4.0, 12.0, 4.0, 11.0),
            Close,
        ]],
        "window-restore-symbolic" => &[
            &[
                Move(3.0, 7.0),
                Quad(3.0, 6.0, 4.0, 6.0),
                Line(9.0, 6.0),
                Quad(10.0, 6.0, 10.0, 7.0),
                Line(10.0, 12.0),
                Quad(10.0, 13.0, 9.0, 13.0),
                Line(4.0, 13.0),
                Quad(3.0, 13.0, 3.0, 12.0),
                Close,
            ],
            &[
                Move(6.0, 5.0),
                Line(6.0, 4.0),
                Quad(6.0, 3.0, 7.0, 3.0),
                Line(12.0, 3.0),
                Quad(13.0, 3.0, 13.0, 4.0),
                Line(13.0, 9.0),
                Quad(13.0, 10.0, 12.0, 10.0),
                Line(11.0, 10.0),
            ],
        ],
        "system-search-symbolic" => &[&SEARCH_RING, &[Move(10.5, 10.5), Line(14.0, 14.0)]],
        "document-edit-symbolic" => &[
            &[
                Move(2.0, 14.0),
                Line(2.0, 11.0),
                Line(11.0, 2.0),
                Line(14.0, 5.0),
                Line(5.0, 14.0),
                Close,
            ],
            &[Move(9.0, 3.5), Line(12.5, 7.0)],
        ],
        "avatar-default-symbolic" => &[
            &HEAD,
            &[
                Move(2.75, 14.25),
                Line(2.75, 13.5),
                Cubic(2.75, 11.13, 5.02, 9.75, 8.0, 9.75),
                Cubic(10.98, 9.75, 13.25, 11.13, 13.25, 13.5),
                Line(13.25, 14.25),
                Close,
            ],
        ],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 16] = [
        "object-select-symbolic",
        "list-add-symbolic",
        "list-remove-symbolic",
        "go-next-symbolic",
        "go-previous-symbolic",
        "go-up-symbolic",
        "go-down-symbolic",
        "pan-up-symbolic",
        "pan-down-symbolic",
        "window-close-symbolic",
        "window-minimize-symbolic",
        "window-maximize-symbolic",
        "window-restore-symbolic",
        "system-search-symbolic",
        "document-edit-symbolic",
        "avatar-default-symbolic",
    ];

    fn points(step: Step) -> Vec<(f32, f32)> {
        match step {
            Step::Move(x, y) | Step::Line(x, y) => vec![(x, y)],
            Step::Quad(x1, y1, x, y) => vec![(x1, y1), (x, y)],
            Step::Cubic(x1, y1, x2, y2, x, y) => vec![(x1, y1), (x2, y2), (x, y)],
            Step::Close => Vec::new(),
        }
    }

    #[test]
    #[expect(clippy::float_cmp, reason = "widths in quarters of a unit are exact")]
    fn from_24_pixels_strokes_are_as_wide_on_the_screen_as_on_a_24_grid() {
        // 1.5 pixels at 16; 1.5 at 24 and 2 at 32, not 2.25 and 3.
        let on_screen = |size: u32| width(size) * f32::from(u16::try_from(size).unwrap()) / GRID;
        assert_eq!(on_screen(16), 1.5);
        assert_eq!(on_screen(24), 1.5);
        assert_eq!(on_screen(32), 2.0);
        assert_eq!(width(23), WIDTH);
    }

    #[test]
    fn every_widget_icon_is_drawn() {
        for name in NAMES {
            assert!(strokes(name).is_some(), "{name}");
        }
        assert!(strokes("go-next").is_none());
        assert!(strokes("folder-symbolic").is_none());
    }

    #[test]
    fn strokes_start_with_a_move_and_stay_clear_of_the_edges() {
        let margin = WIDTH / 2.0;
        for name in NAMES {
            for stroke in strokes(name).unwrap() {
                assert!(matches!(stroke[0], Step::Move(..)), "{name}");
                for (x, y) in stroke.iter().copied().flat_map(points) {
                    assert!(
                        (margin..=GRID - margin).contains(&x)
                            && (margin..=GRID - margin).contains(&y),
                        "{name}: {x},{y}"
                    );
                }
            }
        }
    }
}
