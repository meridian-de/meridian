//! What is painted on a shot: lines, arrows, boxes, text, parts made
//! unreadable and numbered steps, in the coordinates of the display they
//! are painted on.

use std::cell::RefCell;

use gtk::{gdk, graphene, gsk, pango, prelude::*};
use meridian_i18n::gettext_noop;

use crate::painted::Painted;

pub const COLORS: [(&str, &str); 5] = [
    (gettext_noop("Red"), "#e62d42"),
    (gettext_noop("Yellow"), "#f5c211"),
    (gettext_noop("Green"), "#3a944a"),
    (gettext_noop("Blue"), "#3584e4"),
    (gettext_noop("Black"), "#1c1c20"),
];
const HIGHLIGHTER_ALPHA: f32 = 0.4;
const ARROW_HEAD: f32 = 4.5;
const BLOCK: f32 = 5.0;
const ICON_SIZE: i32 = 16;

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

    fn text(self) -> f64 {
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
#[derive(Debug)]
pub enum Mark {
    Line {
        points: Vec<(f32, f32)>,
        color: gdk::RGBA,
        width: f32,
    },
    Arrow {
        from: (f32, f32),
        to: (f32, f32),
        color: gdk::RGBA,
        width: f32,
    },
    Box {
        from: (f32, f32),
        to: (f32, f32),
        color: gdk::RGBA,
        width: f32,
    },
    Text {
        at: (f32, f32),
        layout: pango::Layout,
        color: gdk::RGBA,
    },
    /// What is under it in blocks too big to read.
    Redact {
        from: (f32, f32),
        to: (f32, f32),
        /// The blocks, and the picture they were made of.
        blocks: RefCell<Option<(gdk::Texture, gdk::Texture)>>,
    },
    Step {
        at: (f32, f32),
        layout: pango::Layout,
        color: gdk::RGBA,
        radius: f32,
    },
}

/// What marks are painted over: the picture, where it is, and the renderer
/// that makes the blocks of a part made unreadable out of it.
pub struct Beneath<'a> {
    pub picture: &'a gdk::Texture,
    pub place: graphene::Rect,
    pub renderer: &'a gsk::Renderer,
}

impl Mark {
    /// The mark `brush` starts at `at`; none for text and steps, which are
    /// made whole at once.
    pub fn begin(brush: Brush, at: (f32, f32), color: gdk::RGBA, size: Size) -> Option<Self> {
        Some(match brush {
            Brush::Pen => Self::Line {
                points: vec![at],
                color,
                width: size.stroke(),
            },
            Brush::Highlighter => Self::Line {
                points: vec![at],
                color: gdk::RGBA::new(color.red(), color.green(), color.blue(), HIGHLIGHTER_ALPHA),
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
            Brush::Redact => Self::Redact {
                from: at,
                to: at,
                blocks: RefCell::default(),
            },
            Brush::Text | Brush::Step => return None,
        })
    }

    pub fn extend(&mut self, to: (f32, f32)) {
        match self {
            Self::Line { points, .. } => points.push(to),
            Self::Arrow { to: end, .. } | Self::Box { to: end, .. } => *end = to,
            Self::Redact {
                to: end, blocks, ..
            } => {
                *end = to;
                blocks.take();
            }
            Self::Text { .. } | Self::Step { .. } => {}
        }
    }

    /// `text` written at `at`, as `widget` writes.
    pub fn text(
        widget: &impl IsA<gtk::Widget>,
        at: (f32, f32),
        text: &str,
        color: gdk::RGBA,
        size: Size,
    ) -> Self {
        Self::Text {
            at,
            layout: layout(widget, text, size.text()),
            color,
        }
    }

    /// Step `number` in a circle around `at`.
    pub fn step(
        widget: &impl IsA<gtk::Widget>,
        at: (f32, f32),
        number: usize,
        color: gdk::RGBA,
        size: Size,
    ) -> Self {
        let radius = size.step();
        Self::Step {
            at,
            layout: layout(widget, &number.to_string(), f64::from(radius)),
            color,
            radius,
        }
    }

    pub fn is_step(&self) -> bool {
        matches!(self, Self::Step { .. })
    }

    /// Paints it over what is `beneath`; with nothing beneath, a part made
    /// unreadable is plain gray.
    pub fn paint(&self, snapshot: &gtk::Snapshot, beneath: Option<&Beneath>) {
        let stroke = |path: &gsk::Path, color: &gdk::RGBA, width: f32| {
            let stroke = gsk::Stroke::new(width);
            stroke.set_line_cap(gsk::LineCap::Round);
            stroke.set_line_join(gsk::LineJoin::Round);
            snapshot.append_stroke(path, &stroke, color);
        };
        match self {
            Self::Line {
                points,
                color,
                width,
            } => {
                let Some(&(x, y)) = points.first() else {
                    return;
                };
                let builder = gsk::PathBuilder::new();
                builder.move_to(x, y);
                if points.len() == 1 {
                    builder.line_to(x, y);
                }
                for &(x, y) in &points[1..] {
                    builder.line_to(x, y);
                }
                stroke(&builder.to_path(), color, *width);
            }
            Self::Arrow {
                from,
                to,
                color,
                width,
            } => {
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                let length = dx.hypot(dy).max(1.0);
                let (ux, uy) = (dx / length, dy / length);
                let builder = gsk::PathBuilder::new();
                builder.move_to(from.0, from.1);
                builder.line_to(to.0, to.1);
                for side in [-1.0, 1.0] {
                    // Back along the arrow, and out to one side of it.
                    let x = to.0 - ARROW_HEAD * width * (ux - side * uy * 0.6);
                    let y = to.1 - ARROW_HEAD * width * (uy + side * ux * 0.6);
                    builder.move_to(to.0, to.1);
                    builder.line_to(x, y);
                }
                stroke(&builder.to_path(), color, *width);
            }
            Self::Box {
                from,
                to,
                color,
                width,
            } => {
                let builder = gsk::PathBuilder::new();
                builder.add_rect(&between(*from, *to));
                stroke(&builder.to_path(), color, *width);
            }
            Self::Text { at, layout, color } => {
                snapshot.save();
                snapshot.translate(&graphene::Point::new(at.0, at.1));
                snapshot.append_layout(layout, color);
                snapshot.restore();
            }
            Self::Redact { from, to, blocks } => {
                paint_blocks(snapshot, between(*from, *to), blocks, beneath);
            }
            Self::Step {
                at,
                layout,
                color,
                radius,
            } => paint_step(snapshot, *at, layout, color, *radius),
        }
    }
}

fn paint_blocks(
    snapshot: &gtk::Snapshot,
    area: graphene::Rect,
    blocks: &RefCell<Option<(gdk::Texture, gdk::Texture)>>,
    beneath: Option<&Beneath>,
) {
    let grey = gdk::RGBA::new(0.5, 0.5, 0.5, 1.0);
    let Some(beneath) = beneath else {
        snapshot.append_color(&grey, &area);
        return;
    };
    let Some(area) = area.intersection(&beneath.place) else {
        return;
    };
    let mut made = blocks.borrow_mut();
    if made
        .as_ref()
        .is_none_or(|(picture, _)| picture != beneath.picture)
    {
        *made = blocks_of(beneath, &area).map(|made| (beneath.picture.clone(), made));
    }
    if let Some((_, blocks)) = made.as_ref() {
        // Whole blocks, cut off where the part ends.
        let block = block_of(beneath);
        snapshot.push_clip(&area);
        snapshot.append_scaled_texture(
            blocks,
            gsk::ScalingFilter::Nearest,
            &graphene::Rect::new(
                area.x(),
                area.y(),
                blocks.width() as f32 * block,
                blocks.height() as f32 * block,
            ),
        );
        snapshot.pop();
    } else {
        snapshot.append_color(&grey, &area);
    }
}

fn block_of(beneath: &Beneath) -> f32 {
    BLOCK * beneath.place.width() / beneath.picture.width().max(1) as f32
}

fn paint_step(
    snapshot: &gtk::Snapshot,
    at: (f32, f32),
    layout: &pango::Layout,
    color: &gdk::RGBA,
    radius: f32,
) {
    let circle = gsk::RoundedRect::from_rect(
        graphene::Rect::new(at.0 - radius, at.1 - radius, radius * 2.0, radius * 2.0),
        radius,
    );
    snapshot.push_rounded_clip(&circle);
    snapshot.append_color(color, circle.bounds());
    snapshot.pop();
    let (_, logical) = layout.pixel_extents();
    snapshot.save();
    snapshot.translate(&graphene::Point::new(
        at.0 - logical.width() as f32 / 2.0,
        at.1 - logical.height() as f32 / 2.0,
    ));
    snapshot.append_layout(layout, &on(color));
    snapshot.restore();
}

fn between(from: (f32, f32), to: (f32, f32)) -> graphene::Rect {
    graphene::Rect::new(
        from.0.min(to.0),
        from.1.min(to.1),
        (to.0 - from.0).abs(),
        (to.1 - from.1).abs(),
    )
}

fn blocks_of(beneath: &Beneath, area: &graphene::Rect) -> Option<gdk::Texture> {
    let block = block_of(beneath);
    let (across, down) = (
        (area.width() / block).ceil().max(1.0),
        (area.height() / block).ceil().max(1.0),
    );
    let snapshot = gtk::Snapshot::new();
    snapshot.scale(1.0 / block, 1.0 / block);
    snapshot.translate(&graphene::Point::new(-area.x(), -area.y()));
    snapshot.append_scaled_texture(
        beneath.picture,
        gsk::ScalingFilter::Trilinear,
        &beneath.place,
    );
    let node = snapshot.to_node()?;
    Some(
        beneath
            .renderer
            .render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, across, down))),
    )
}

fn on(color: &gdk::RGBA) -> gdk::RGBA {
    let light = 0.2126 * color.red() + 0.7152 * color.green() + 0.0722 * color.blue();
    if light > 0.6 {
        gdk::RGBA::new(0.11, 0.11, 0.125, 1.0)
    } else {
        gdk::RGBA::WHITE
    }
}

fn layout(widget: &impl IsA<gtk::Widget>, text: &str, size: f64) -> pango::Layout {
    let layout = widget.create_pango_layout(Some(text));
    let mut font = pango::FontDescription::from_string("Sans Bold");
    font.set_absolute_size(size * f64::from(pango::SCALE));
    layout.set_font_description(Some(&font));
    layout
}

pub fn color(spec: &str) -> gdk::RGBA {
    gdk::RGBA::parse(spec).unwrap_or(gdk::RGBA::RED)
}

/// What `brush` paints, small, in the color of the text around it.
pub fn icon(brush: Brush) -> Painted {
    let icon = Painted::new(move |icon, snapshot, width, height| {
        let color = icon.color();
        let size = ICON_SIZE as f32;
        let (left, top) = ((width - size) / 2.0, (height - size) / 2.0);
        let at = |x: f32, y: f32| (left + x, top + y);
        let mark = match brush {
            Brush::Pen => Mark::Line {
                points: vec![at(2.0, 13.0), at(6.0, 6.0), at(10.0, 10.0), at(14.0, 3.0)],
                color,
                width: 1.5,
            },
            Brush::Highlighter => Mark::Line {
                points: vec![at(3.0, 8.0), at(13.0, 8.0)],
                color: gdk::RGBA::new(color.red(), color.green(), color.blue(), 0.6),
                width: 6.0,
            },
            Brush::Arrow => Mark::Arrow {
                from: at(3.0, 13.0),
                to: at(13.0, 3.0),
                color,
                width: 1.5,
            },
            Brush::Box => Mark::Box {
                from: at(2.5, 3.5),
                to: at(13.5, 12.5),
                color,
                width: 1.5,
            },
            Brush::Text => {
                let layout = layout(icon, "A", 14.0);
                let (_, logical) = layout.pixel_extents();
                Mark::Text {
                    at: (
                        (width - logical.width() as f32) / 2.0,
                        (height - logical.height() as f32) / 2.0,
                    ),
                    layout,
                    color,
                }
            }
            Brush::Redact => {
                for (x, y, shade) in [
                    (2.0, 2.0, 1.0),
                    (8.0, 2.0, 0.45),
                    (2.0, 8.0, 0.45),
                    (8.0, 8.0, 1.0),
                ] {
                    let (x, y) = at(x, y);
                    snapshot.append_color(
                        &gdk::RGBA::new(color.red(), color.green(), color.blue(), shade),
                        &graphene::Rect::new(x, y, 6.0, 6.0),
                    );
                }
                return;
            }
            Brush::Step => Mark::Step {
                at: at(8.0, 8.0),
                layout: layout(icon, "1", 10.0),
                color,
                radius: 7.5,
            },
        };
        mark.paint(snapshot, None);
    });
    icon.set_size_request(ICON_SIZE, ICON_SIZE);
    icon
}
