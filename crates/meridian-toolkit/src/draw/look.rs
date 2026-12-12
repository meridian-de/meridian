use meridian_canvas::{Border, Clip, Color, Filter, Group, NodeData, Point, Rect, Rectangle};
use meridian_motion::Spring;
use meridian_text::Spot;

use super::{INSENSITIVE, MARQUEE_FADE, PULSE_DIMS, SUNK};
use crate::{
    tree::{self, BAR_ROOM, BAR_SLIM, BAR_WIDE, Node, Place, Shown, Touched},
    view::{Axis, Look, Paint, Slide},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DrawnFrom {
    place: Place,
    touched: Touched,
    foreground: Color,
    link: Color,
    recolor: Option<Spring>,
    held: bool,
    hover_revealed: bool,
    cut_spring: Option<Spring>,
    stuck: Option<meridian_canvas::Sticky>,
    slide: Option<Slide>,
    windowed: bool,
    owned_open: Option<bool>,
}

impl DrawnFrom {
    pub(super) fn of<M>(
        node: &Node<M>,
        foreground: Color,
        link: Color,
        recolor: Option<Spring>,
        held: bool,
        hover_revealed: bool,
    ) -> Self {
        let mut place = node.place;
        if width_free_label(node) {
            place.width = f32::INFINITY;
        }
        Self {
            place,
            touched: touched(node),
            foreground,
            link,
            recolor,
            held,
            hover_revealed,
            cut_spring: node.cut_spring,
            stuck: node.stuck,
            slide: node.slide,
            windowed: node.window.is_some(),
            owned_open: node.owned_open,
        }
    }
}

pub(super) fn dims_text_only<M>(node: &Node<M>) -> bool {
    let look = &node.look;
    matches!(node.shown, Shown::Label(_))
        && node.children.is_empty()
        && !node.handlers.insensitive()
        && look.opacity > 0.0
        && look.opacity < 1.0
        && look.fill.is_none()
        && look.hovered.is_none()
        && look.pressed.is_none()
        && look.drop_fill.is_none()
        && look.focused.is_none()
        && look.border.is_none()
        && look.drop_border.is_none()
        && look.glass.is_none()
        && look.box_shadow.is_none()
        && look.drop_shadows.is_empty()
        && look.spring.is_none()
        && !look.pulse
}

pub(super) fn group_of<M>(
    node: &Node<M>,
    whole: Rect,
    keep_pivot: bool,
    hover_revealed: bool,
) -> NodeData {
    let look = &node.look;
    let sunk = if look.sinks && node.touched.pressed {
        SUNK
    } else {
        1.0
    };
    let held = look.held_scale.filter(|_| node.touched.held).unwrap_or(1.0);
    let (translation, scale) = posed(look, node.place, sunk * held);
    let hidden_until_hover = look.reveal_on_hover && !hover_revealed;
    let base_opacity = if hidden_until_hover {
        0.0
    } else if node.handlers.insensitive() {
        look.opacity * INSENSITIVE
    } else if dims_text_only(node) {
        1.0
    } else {
        look.opacity
    };
    let opacity = if look.pulse && look.pulse_phase.is_some() {
        base_opacity * (1.0 - PULSE_DIMS / 2.0)
    } else {
        base_opacity
    };
    let turn = effective_turn(node);
    let own_clip = look.clip && !casts_out(node)
        || matches!(node.shown, Shown::Entry(_) | Shown::Marquee(_))
        || matches!(&node.shown, Shown::Scroll(scrolled) if scrolled.paged.is_some());
    NodeData::Group(Group {
        translation,
        scale,
        turn,
        // Its middle, only while turned or rotating back to zero: a group sent
        // again each time its size changes would stop what glides in it.
        pivot: if !keep_pivot && turn == 0.0 {
            Point::default()
        } else {
            Point {
                x: node.place.width / 2.0,
                y: node.place.height / 2.0,
            }
        },
        filter: filter(look, node.touched),
        opacity,
        // A scroll view's content is cut in a group of its own, under its
        // bar; pages come and go whole. Scroll-window descendants only report
        // rectangular bounds for edge fades unless they clip themselves.
        clip: (own_clip || node.window.is_some()).then_some(Clip {
            rect: whole,
            radii: if own_clip {
                look.drawn_radii(whole.width, whole.height)
            } else {
                [0.0; 4]
            },
            fade: match &node.shown {
                Shown::Marquee(_) => Point {
                    x: MARQUEE_FADE,
                    y: 0.0,
                },
                _ => Point::default(),
            },
        }),
        shadows: look.drop_shadows.clone(),
        sticky: node.stuck,
    })
}

pub(super) fn thumb_placed(scrolled: &tree::Scrolled, place: Place) -> (Point, Rect) {
    let (shown, room) = match scrolled.axis {
        Axis::Down => (place.height, place.width),
        Axis::Across => (place.width, place.height),
    };
    let (start, length) = scrolled.thumb(shown, scrolled.offset);
    let thick = if scrolled.bar.hovered || scrolled.bar.held {
        BAR_WIDE
    } else {
        BAR_SLIM
    };
    let edge = room - BAR_ROOM - BAR_WIDE;
    match scrolled.axis {
        Axis::Down => (
            Point { x: edge, y: start },
            Rect {
                x: BAR_WIDE - thick,
                y: 0.0,
                width: thick,
                height: length,
            },
        ),
        Axis::Across => (
            Point { x: start, y: edge },
            Rect {
                x: 0.0,
                y: BAR_WIDE - thick,
                width: length,
                height: thick,
            },
        ),
    }
}

pub(super) fn effective_turn<M>(node: &Node<M>) -> f32 {
    match (node.owned_open, node.look.owned_turn) {
        (Some(open), Some((_, degrees))) => {
            if open {
                degrees
            } else {
                0.0
            }
        }
        _ => node.look.turn,
    }
}

pub(super) fn cuts<M>(node: &Node<M>) -> bool {
    matches!(&node.shown, Shown::Scroll(scrolled) if scrolled.paged.is_none()) || casts_out(node)
}

pub(super) fn casts_out<M>(node: &Node<M>) -> bool {
    node.look.clip
        && node.look.box_shadow.is_some_and(|shadow| !shadow.inset)
        && node.window.is_none()
        && !matches!(
            node.shown,
            Shown::Scroll(_) | Shown::Entry(_) | Shown::Marquee(_)
        )
}

pub(super) fn unfolds<M>(node: &Node<M>) -> bool {
    node.look.folds && node.look.spring.is_some() && node.sent.group.is_none()
}

pub(super) fn shut(bounds: [f32; 4]) -> [f32; 4] {
    [bounds[0], bounds[1], bounds[2], 0.0]
}

pub(super) fn posed(look: &Look, place: Place, zoom: f32) -> (Point, Point) {
    let (offset, scale) = (look.offset, look.scale * zoom);
    let grown = 1.0 - scale;
    let corner = look.drawn_at.unwrap_or(Point {
        x: place.x,
        y: place.y,
    });
    (
        Point {
            x: corner.x + offset.x + grown * place.width / 2.0,
            y: corner.y + offset.y + grown * place.height / 2.0,
        },
        Point { x: scale, y: scale },
    )
}

fn width_free_label<M>(node: &Node<M>) -> bool {
    let Shown::Label(text) = &node.shown else {
        return false;
    };
    let look = &node.look;
    let t = touched(node);
    node.layout.align[0] == crate::view::Align::Start
        && !text.label.selectable
        && text.fitted.is_none()
        && !look.clip
        && look.fill.is_none()
        && look.hovered.is_none()
        && look.pressed.is_none()
        && look.drop_fill.is_none()
        && look.focused.is_none()
        && look.border.is_none()
        && look.drop_border.is_none()
        && look.glass.is_none()
        && look.box_shadow.is_none()
        && look.turn == 0.0
        && !node.sent.turned
        && look.owned_turn.is_none()
        && look.scale.to_bits() == 1.0_f32.to_bits()
        && !look.sinks
        && look.held_scale.is_none()
        && look.wave.is_none()
        && look.arrival.is_none()
        && !t.focused
        && node.window.is_none()
        && node.sent.ring_group.is_none()
}

pub(super) fn touched<M>(node: &Node<M>) -> Touched {
    Touched {
        pressed: node.touched.pressed
            || node
                .popover
                .as_ref()
                .is_some_and(|popover| popover.options.owned),
        hovered: node.touched.hovered || node.touched.taking,
        ..node.touched
    }
}

pub(super) fn steady<M>(node: &Node<M>) -> bool {
    match &node.shown {
        Shown::Picture(crate::view::Pictured::Held { .. }) => true,
        Shown::Label(text) if text.label.selectable => false,
        Shown::Entry(_)
        | Shown::Scroll(_)
        | Shown::LazyGrid(_)
        | Shown::LazyList(_)
        | Shown::Picture(_)
        | Shown::Levels(_) => false,
        _ => true,
    }
}

pub(super) fn transition_settled<M>(node: &Node<M>) -> bool {
    let explicit = match (node.look.transition, node.sent.transition) {
        (None, None) => true,
        (Some((_, key)), Some((was, None))) => was == key,
        _ => false,
    };
    explicit && node.sent.fold_transition.is_none()
}

pub(super) fn underlines(spots: &[&Spot]) -> Vec<(f32, f32, f32, f32)> {
    let mut lines: Vec<(f32, f32, f32, f32)> = Vec::new();
    for spot in spots {
        let (top, size) = (spot.underline.round(), spot.underline_size.round().max(1.0));
        match lines.last_mut() {
            Some(line) if line.2.to_bits() == top.to_bits() && (line.1 - spot.left).abs() < 0.5 => {
                line.1 = spot.right;
            }
            _ => lines.push((spot.left, spot.right, top, size)),
        }
    }
    lines
}

pub(super) fn covered((width, height): (u32, u32), place: Place) -> Rect {
    let (width, height) = (width as f32, height as f32);
    let scale = (place.width / width).max(place.height / height);
    let (shown_width, shown_height) = (place.width / scale, place.height / scale);
    Rect {
        x: (width - shown_width) / 2.0,
        y: (height - shown_height) / 2.0,
        width: shown_width,
        height: shown_height,
    }
}

pub(super) fn own_foreground(look: &Look, touched: Touched) -> Option<Paint> {
    look.hovered_foreground
        .filter(|_| touched.hovered || touched.pressed)
        .or(look.foreground)
}

fn active_fill(look: &Look, touched: Touched) -> Option<crate::view::Fill> {
    [
        (touched.taking, look.drop_fill),
        (touched.pressed, look.pressed),
        (touched.hovered, look.hovered),
        (touched.focused, look.focused),
    ]
    .into_iter()
    .find_map(|(on, fill)| fill.filter(|_| on))
    .or(look.fill)
}

pub(super) fn link_for(
    look: &Look,
    touched: Touched,
    foreground: Color,
    current: Color,
    default_link: Color,
) -> Color {
    let Some(fill) = active_fill(look, touched) else {
        return current;
    };
    let (bg, _) = fill.over(foreground);
    if bg[3] < 0.4 {
        return current;
    }
    if meridian_style::contrast_ratio(default_link, bg) >= 3.0 {
        default_link
    } else {
        foreground
    }
}

fn filter(look: &Look, touched: Touched) -> Option<Filter> {
    look.pressed_filter
        .filter(|_| touched.pressed)
        .or(look.filter)
}

pub(super) fn background(
    look: &Look,
    touched: Touched,
    rimmed: bool,
    place: Place,
    foreground: Color,
) -> Option<Rectangle> {
    let border = look
        .drop_border
        .filter(|_| touched.taking)
        .or_else(|| look.border.filter(|_| rimmed));
    let fill = active_fill(look, touched);
    if fill.is_none() && border.is_none() {
        return None;
    }
    let (color, bottom) = fill.map_or(([0.0; 4], None), |fill| fill.over(foreground));
    Some(Rectangle {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        },
        radii: look.drawn_radii(place.width, place.height),
        color,
        bottom,
        border: border.map(|(width, paint)| Border {
            width,
            color: paint.over(foreground),
        }),
    })
}
