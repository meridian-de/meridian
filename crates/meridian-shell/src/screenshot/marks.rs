//! What is painted on a shot: lines, arrows, boxes, text, parts made
//! unreadable and numbered steps, in the coordinates of the display they
//! are painted on.

use meridian_locale::tr_noop;
use meridian_toolkit::{
    Align, Font, Image, Paint, Segment, Trace, View, WidgetLayout, WidgetLook, canvas::Color,
    empty, image_part, label, overlay, path,
};

pub const COLORS: [(&str, Color); 5] = [
    (tr_noop!("red"), rgb(0xe6, 0x2d, 0x42)),
    (tr_noop!("yellow"), rgb(0xf5, 0xc2, 0x11)),
    (tr_noop!("green"), rgb(0x3a, 0x94, 0x4a)),
    (tr_noop!("blue"), rgb(0x35, 0x84, 0xe4)),
    (tr_noop!("black"), rgb(0x1c, 0x1c, 0x20)),
];
const HIGHLIGHTER_ALPHA: f32 = 0.4;
const ARROW_HEAD: f32 = 4.5;
const BLOCK: u8 = 5;
const GREY: Color = [0.5, 0.5, 0.5, 1.0];
pub const ICON_SIZE: f32 = 16.0;

const fn rgb(red: u8, green: u8, blue: u8) -> Color {
    [
        red as f32 / 255.0,
        green as f32 / 255.0,
        blue as f32 / 255.0,
        1.0,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brush {
    Pen,
    Highlighter,
    Arrow,
    Box,
    Text,
    Redact,
    Step,
}

impl Brush {
    pub const ALL: [Self; 7] = [
        Self::Pen,
        Self::Highlighter,
        Self::Arrow,
        Self::Box,
        Self::Text,
        Self::Redact,
        Self::Step,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small,
    Medium,
    Large,
}

impl Size {
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];

    fn stroke(self) -> f32 {
        match self {
            Self::Small => 2.0,
            Self::Medium => 4.0,
            Self::Large => 8.0,
        }
    }

    fn highlighter(self) -> f32 {
        match self {
            Self::Small => 12.0,
            Self::Medium => 18.0,
            Self::Large => 28.0,
        }
    }

    fn text(self) -> f32 {
        match self {
            Self::Small => 16.0,
            Self::Medium => 22.0,
            Self::Large => 32.0,
        }
    }

    fn step(self) -> f32 {
        match self {
            Self::Small => 11.0,
            Self::Medium => 14.0,
            Self::Large => 19.0,
        }
    }

    /// How big the dot standing for it on the bar is.
    pub fn dot(self) -> f32 {
        match self {
            Self::Small => 4.0,
            Self::Medium => 7.0,
            Self::Large => 10.0,
        }
    }
}

/// Something painted.
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    Line {
        points: Vec<(f32, f32)>,
        color: Color,
        width: f32,
    },
    Arrow {
        from: (f32, f32),
        to: (f32, f32),
        color: Color,
        width: f32,
    },
    Box {
        from: (f32, f32),
        to: (f32, f32),
        color: Color,
        width: f32,
    },
    Text {
        at: (f32, f32),
        text: String,
        color: Color,
        size: f32,
    },
    /// What is under it in blocks too big to read.
    Redact { from: (f32, f32), to: (f32, f32) },
    Step {
        at: (f32, f32),
        number: usize,
        color: Color,
        radius: f32,
    },
}

/// What marks are painted over: the picture, and where it is, x, y, width
/// and height in the coordinates the marks are in.
pub struct Beneath<'a> {
    pub picture: &'a Image,
    pub place: [f32; 4],
}

impl Mark {
    /// The mark `brush` starts at `at`; none for text and steps, which are
    /// made whole at once.
    pub fn begin(brush: Brush, at: (f32, f32), color: Color, size: Size) -> Option<Self> {
        Some(match brush {
            Brush::Pen => Self::Line {
                points: vec![at],
                color,
                width: size.stroke(),
            },
            Brush::Highlighter => Self::Line {
                points: vec![at],
                color: [color[0], color[1], color[2], HIGHLIGHTER_ALPHA],
                width: size.highlighter(),
            },
            Brush::Arrow => Self::Arrow {
                from: at,
                to: at,
                color,
                width: size.stroke(),
            },
            Brush::Box => Self::Box {
                from: at,
                to: at,
                color,
                width: size.stroke(),
            },
            Brush::Redact => Self::Redact { from: at, to: at },
            Brush::Text | Brush::Step => return None,
        })
    }

    pub fn extend(&mut self, to: (f32, f32)) {
        match self {
            Self::Line { points, .. } => points.push(to),
            Self::Arrow { to: end, .. }
            | Self::Box { to: end, .. }
            | Self::Redact { to: end, .. } => {
                *end = to;
            }
            Self::Text { .. } | Self::Step { .. } => {}
        }
    }

    /// `text` written from `at`.
    pub fn text(at: (f32, f32), text: &str, color: Color, size: Size) -> Self {
        Self::Text {
            at,
            text: text.to_owned(),
            color,
            size: size.text(),
        }
    }

    /// Step `number` in a circle around `at`.
    pub fn step(at: (f32, f32), number: usize, color: Color, size: Size) -> Self {
        Self::Step {
            at,
            number,
            color,
            radius: size.step(),
        }
    }

    pub fn is_step(&self) -> bool {
        matches!(self, Self::Step { .. })
    }

    /// It drawn over what is `beneath`, across the room it is given, `room`
    /// big, whose corner is at `origin` in the coordinates the marks are
    /// in; with nothing beneath, a part made unreadable is plain gray.
    pub fn view<M>(
        &self,
        beneath: Option<&Beneath>,
        origin: (f32, f32),
        room: (f32, f32),
    ) -> View<M> {
        let at = |(x, y): (f32, f32)| (x - origin.0, y - origin.1);
        let line = |width: f32, color: Color| Trace::Line(width, Paint::Color(color));
        match self {
            Self::Line {
                points,
                color,
                width,
            } => {
                let mut segments: Vec<Segment> = Vec::with_capacity(points.len() + 1);
                for (index, &point) in points.iter().enumerate() {
                    let (x, y) = at(point);
                    segments.push(if index == 0 {
                        Segment::Move(x, y)
                    } else {
                        Segment::Line(x, y)
                    });
                }
                if let [only] = points.as_slice() {
                    let (x, y) = at(*only);
                    segments.push(Segment::Line(x, y));
                }
                path(shares(segments, room), line(*width, *color)).into()
            }
            Self::Arrow {
                from,
                to,
                color,
                width,
            } => path(
                shares(arrow_segments(at(*from), at(*to), *width), room),
                line(*width, *color),
            )
            .into(),
            Self::Box {
                from,
                to,
                color,
                width,
            } => {
                let [x, y, across, down] = between(at(*from), at(*to));
                path(
                    shares(
                        vec![
                            Segment::Move(x, y),
                            Segment::Line(x + across, y),
                            Segment::Line(x + across, y + down),
                            Segment::Line(x, y + down),
                            Segment::Close,
                        ],
                        room,
                    ),
                    line(*width, *color),
                )
                .into()
            }
            Self::Text {
                at: from,
                text,
                color,
                size,
            } => {
                let (x, y) = at(*from);
                placed(
                    label(text.clone())
                        .font(Font::HEADING.pixel_size(*size))
                        .color(*color),
                    x,
                    y,
                )
            }
            Self::Redact { from, to } => blocks(between(*from, *to), beneath, origin),
            Self::Step {
                at: middle,
                number,
                color,
                radius,
            } => {
                let (x, y) = at(*middle);
                placed(
                    overlay![
                        label(number.to_string())
                            .font(Font::HEADING.pixel_size(*radius))
                            .color(on(*color))
                            .align(Align::Center, Align::Center)
                    ]
                    .min_size(radius * 2.0, radius * 2.0)
                    .radius(*radius)
                    .background(*color),
                    x - radius,
                    y - radius,
                )
            }
        }
    }
}

fn arrow_segments(from: (f32, f32), to: (f32, f32), width: f32) -> Vec<Segment> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length = dx.hypot(dy).max(1.0);
    let (ux, uy) = (dx / length, dy / length);
    let mut segments = vec![Segment::Move(from.0, from.1), Segment::Line(to.0, to.1)];
    for side in [-1.0, 1.0] {
        // Back along the arrow, and out to one side of it.
        let x = to.0 - ARROW_HEAD * width * (ux - side * uy * 0.6);
        let y = to.1 - ARROW_HEAD * width * (uy + side * ux * 0.6);
        segments.extend([Segment::Move(to.0, to.1), Segment::Line(x, y)]);
    }
    segments
}

fn shares(segments: Vec<Segment>, (width, height): (f32, f32)) -> Vec<Segment> {
    let (width, height) = (width.max(1.0), height.max(1.0));
    segments
        .into_iter()
        .map(|segment| match segment {
            Segment::Move(x, y) => Segment::Move(x / width, y / height),
            Segment::Line(x, y) => Segment::Line(x / width, y / height),
            Segment::Quad(cx, cy, x, y) => {
                Segment::Quad(cx / width, cy / height, x / width, y / height)
            }
            Segment::Cubic(c1x, c1y, c2x, c2y, x, y) => Segment::Cubic(
                c1x / width,
                c1y / height,
                c2x / width,
                c2y / height,
                x / width,
                y / height,
            ),
            other => other,
        })
        .collect()
}

/// `view` with its corner at `x`, `y` of what it is in.
pub fn placed<M>(view: impl Into<View<M>>, x: f32, y: f32) -> View<M> {
    view.into().align(Align::Start, Align::Start).position(x, y)
}

fn blocks<M>(area: [f32; 4], beneath: Option<&Beneath>, origin: (f32, f32)) -> View<M> {
    let [x, y, width, height] = area;
    let Some(beneath) = beneath else {
        return placed(
            empty().min_size(width, height).background(GREY),
            x - origin.0,
            y - origin.1,
        );
    };
    let [left, top, across, down] = beneath.place;
    let (right, bottom) = ((x + width).min(left + across), (y + height).min(top + down));
    let (x, y) = (x.max(left), y.max(top));
    if right <= x || bottom <= y {
        return empty();
    }
    let (pixels_across, _) = beneath.picture.size();
    let scale = pixels_across as f32 / across.max(1.0);
    let part = (
        (x - left) * scale,
        (y - top) * scale,
        (right - x) * scale,
        (bottom - y) * scale,
    );
    placed(
        image_part(beneath.picture, part, BLOCK).min_size(right - x, bottom - y),
        x - origin.0,
        y - origin.1,
    )
}

fn between(from: (f32, f32), to: (f32, f32)) -> [f32; 4] {
    [
        from.0.min(to.0),
        from.1.min(to.1),
        (to.0 - from.0).abs(),
        (to.1 - from.1).abs(),
    ]
}

fn on(color: Color) -> Color {
    let light = 0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2];
    if light > 0.6 {
        [0.11, 0.11, 0.125, 1.0]
    } else {
        [1.0; 4]
    }
}

/// What `brush` paints, small, in `color`.
pub fn icon<M>(brush: Brush, color: Color) -> View<M> {
    let mark = match brush {
        Brush::Pen => Mark::Line {
            points: vec![(2.0, 13.0), (6.0, 6.0), (10.0, 10.0), (14.0, 3.0)],
            color,
            width: 1.5,
        },
        Brush::Highlighter => Mark::Line {
            points: vec![(3.0, 8.0), (13.0, 8.0)],
            color: [color[0], color[1], color[2], color[3] * 0.6],
            width: 6.0,
        },
        Brush::Arrow => Mark::Arrow {
            from: (3.0, 13.0),
            to: (13.0, 3.0),
            color,
            width: 1.5,
        },
        Brush::Box => Mark::Box {
            from: (2.5, 3.5),
            to: (13.5, 12.5),
            color,
            width: 1.5,
        },
        Brush::Text => {
            return overlay![
                label("A")
                    .font(Font::HEADING.pixel_size(14.0))
                    .color(color)
                    .align(Align::Center, Align::Center)
            ]
            .min_size(ICON_SIZE, ICON_SIZE)
            .into();
        }
        Brush::Redact => {
            return overlay(
                [
                    (2.0, 2.0, 1.0),
                    (8.0, 2.0, 0.45),
                    (2.0, 8.0, 0.45),
                    (8.0, 8.0, 1.0),
                ]
                .map(|(x, y, shade)| {
                    placed(
                        empty().min_size(6.0, 6.0).background([
                            color[0],
                            color[1],
                            color[2],
                            color[3] * shade,
                        ]),
                        x,
                        y,
                    )
                }),
            )
            .min_size(ICON_SIZE, ICON_SIZE)
            .into();
        }
        Brush::Step => Mark::Step {
            at: (8.0, 8.0),
            number: 1,
            color,
            radius: 7.5,
        },
    };
    overlay![mark.view(None, (0.0, 0.0), (ICON_SIZE, ICON_SIZE))]
        .min_size(ICON_SIZE, ICON_SIZE)
        .into()
}
