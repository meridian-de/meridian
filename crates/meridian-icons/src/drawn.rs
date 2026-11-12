//! The symbolic icons the toolkit's own widgets show, drawn for Meridian
//! and found before the icon theme's: strokes on a [`GRID`] by [`GRID`]
//! grid, each [`WIDTH`] wide with round caps and round joins, in the one
//! color the widget draws them in.

/// The side of the grid the strokes are on.
pub const GRID: f32 = 16.0;
/// The width of every stroke, in the grid's units.
pub const WIDTH: f32 = 1.5;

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

const SEARCH_RING: [Step; 6] = circle(7.0, 7.0, 4.0);
const HEAD: [Step; 6] = circle(8.0, 4.75, 2.75);

/// The strokes of the icon `name`, a widget's symbolic one; none for any
/// other, which the icon theme gives.
pub fn strokes(name: &str) -> Option<&'static [&'static [Step]]> {
    use Step::{Close, Cubic, Line, Move, Quad};
    Some(match name {
        "object-select-symbolic" => &[&[Move(3.5, 8.5), Line(6.5, 11.5), Line(12.5, 4.5)]],
        "list-add-symbolic" => &[
            &[Move(8.0, 3.0), Line(8.0, 13.0)],
            &[Move(3.0, 8.0), Line(13.0, 8.0)],
        ],
        "list-remove-symbolic" => &[&[Move(3.0, 8.0), Line(13.0, 8.0)]],
        "go-next-symbolic" => &[&[Move(5.5, 3.0), Line(10.5, 8.0), Line(5.5, 13.0)]],
        "go-previous-symbolic" => &[&[Move(10.5, 3.0), Line(5.5, 8.0), Line(10.5, 13.0)]],
        "go-up-symbolic" => &[&[Move(3.0, 10.5), Line(8.0, 5.5), Line(13.0, 10.5)]],
        "go-down-symbolic" => &[&[Move(3.0, 5.5), Line(8.0, 10.5), Line(13.0, 5.5)]],
        "pan-up-symbolic" => &[&[Move(4.5, 9.75), Line(8.0, 6.25), Line(11.5, 9.75)]],
        "pan-down-symbolic" => &[&[Move(4.5, 6.25), Line(8.0, 9.75), Line(11.5, 6.25)]],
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
        "system-search-symbolic" => &[&SEARCH_RING, &[Move(10.0, 10.0), Line(13.0, 13.0)]],
        "document-edit-symbolic" => &[
            &[
                Move(3.0, 13.0),
                Line(3.0, 10.5),
                Line(10.5, 3.0),
                Line(13.0, 5.5),
                Line(5.5, 13.0),
                Close,
            ],
            &[Move(9.0, 4.5), Line(11.5, 7.0)],
        ],
        "avatar-default-symbolic" => &[
            &HEAD,
            &[
                Move(3.25, 13.25),
                Line(3.25, 12.5),
                Cubic(3.25, 10.6, 5.3, 9.5, 8.0, 9.5),
                Cubic(10.7, 9.5, 12.75, 10.6, 12.75, 12.5),
                Line(12.75, 13.25),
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
