//! The header bar Meridian draws over windows it decorates, after libadwaita's.

use std::f64::consts::PI;

use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    utils::Transform,
};

use crate::settings::{Look, WindowButton};

pub const HEIGHT: i32 = 46;

// libadwaita's header bar: 6 px padding, 24 px round buttons in 34 px slots
// with 3 px between them.
const PADDING: f64 = 6.0;
const SLOT_WIDTH: f64 = 34.0;
const SLOT_SPACING: f64 = 3.0;
const CIRCLE_RADIUS: f64 = 12.0;
const TITLE_MARGIN: f64 = 12.0;
// Backdrop header bars dim what is on them rather than recolor it.
const BACKDROP_CONTENT_ALPHA: f64 = 0.5;

#[derive(Debug, Clone, Copy)]
struct Rgba(f64, f64, f64, f64);

struct Palette {
    background: Rgba,
    foreground: Rgba,
}

const LIGHT: Palette = Palette {
    background: Rgba(1.0, 1.0, 1.0, 1.0),
    foreground: Rgba(0.0, 0.0, 6.0 / 255.0, 0.8),
};
const LIGHT_BACKDROP: Palette = Palette {
    background: Rgba(250.0 / 255.0, 250.0 / 255.0, 251.0 / 255.0, 1.0),
    foreground: Rgba(0.0, 0.0, 6.0 / 255.0, 0.8),
};
const DARK: Palette = Palette {
    background: Rgba(46.0 / 255.0, 46.0 / 255.0, 50.0 / 255.0, 1.0),
    foreground: Rgba(1.0, 1.0, 1.0, 1.0),
};
const DARK_BACKDROP: Palette = Palette {
    background: Rgba(34.0 / 255.0, 34.0 / 255.0, 38.0 / 255.0, 1.0),
    foreground: Rgba(1.0, 1.0, 1.0, 1.0),
};

/// What the bar shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Content {
    pub width: i32,
    pub title: String,
    pub active: bool,
    pub maximized: bool,
    /// Top corners cut to the window's radius.
    pub rounded: bool,
}

/// A window's titlebar, drawn again only when what it shows changes.
#[derive(Debug, Default)]
pub struct Titlebar {
    drawn: Option<(Look, Content, MemoryRenderBuffer)>,
}

impl Titlebar {
    /// The narrowest a decorated window may be: its buttons still fit.
    pub fn minimum_width(look: &Look) -> i32 {
        let side = |buttons: usize| {
            if buttons == 0 {
                PADDING
            } else {
                let buttons = buttons as f64;
                PADDING + buttons * SLOT_WIDTH + (buttons - 1.0) * SLOT_SPACING
            }
        };
        (side(look.buttons.left.len()) + side(look.buttons.right.len()) + 2.0 * TITLE_MARGIN) as i32
    }

    pub fn buffer(&mut self, look: &Look, content: Content) -> &MemoryRenderBuffer {
        let stale = self
            .drawn
            .as_ref()
            .is_none_or(|(drawn_look, drawn, _)| drawn_look != look || *drawn != content);
        if stale {
            let buffer = draw(look, &content);
            self.drawn = Some((look.clone(), content, buffer));
        }
        &self.drawn.as_ref().expect("drawn above").2
    }

    /// The button under a point on the bar, in its own coordinates.
    pub fn button_at(look: &Look, width: i32, x: f64, y: f64) -> Option<WindowButton> {
        let middle = f64::from(HEIGHT) / 2.0;
        slots(look, width).into_iter().find_map(|(button, center)| {
            ((x - center).abs() <= SLOT_WIDTH / 2.0 && (y - middle).abs() <= SLOT_WIDTH / 2.0)
                .then_some(button)
        })
    }
}

fn slots(look: &Look, width: i32) -> Vec<(WindowButton, f64)> {
    let mut slots = Vec::new();
    let mut x = PADDING;
    for &button in &look.buttons.left {
        slots.push((button, x + SLOT_WIDTH / 2.0));
        x += SLOT_WIDTH + SLOT_SPACING;
    }
    let mut x = f64::from(width) - PADDING;
    for &button in &look.buttons.right {
        slots.push((button, x - SLOT_WIDTH / 2.0));
        x -= SLOT_WIDTH + SLOT_SPACING;
    }
    slots
}

fn set_source(cr: &cairo::Context, color: Rgba, alpha: f64) {
    cr.set_source_rgba(color.0, color.1, color.2, color.3 * alpha);
}

// Glyphs in a 16 px box, as symbolic icons are.
fn draw_icon(cr: &cairo::Context, button: WindowButton, maximized: bool, x: f64, y: f64) {
    cr.save().ok();
    cr.translate(x - 8.0, y - 8.0);
    match button {
        WindowButton::Close => {
            cr.set_line_width(1.5);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.move_to(4.5, 4.5);
            cr.line_to(11.5, 11.5);
            cr.move_to(11.5, 4.5);
            cr.line_to(4.5, 11.5);
            cr.stroke().ok();
        }
        WindowButton::Maximize => {
            cr.set_line_width(1.0);
            if maximized {
                cr.rectangle(4.5, 6.5, 5.0, 5.0);
                cr.move_to(6.5, 4.5);
                cr.line_to(11.5, 4.5);
                cr.line_to(11.5, 9.5);
            } else {
                cr.rectangle(4.5, 4.5, 7.0, 7.0);
            }
            cr.stroke().ok();
        }
        WindowButton::Minimize => {
            cr.rectangle(4.0, 10.0, 8.0, 1.5);
            cr.fill().ok();
        }
    }
    cr.restore().ok();
}

fn draw(look: &Look, content: &Content) -> MemoryRenderBuffer {
    let width = content.width.max(1);
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, HEIGHT)
        .expect("a titlebar-sized image");
    {
        let cr = cairo::Context::new(&surface).expect("a context on an image");
        paint(&cr, look, content);
    }
    surface.flush();
    let stride = surface.stride();
    let data = surface.data().expect("the only reference to the image");
    // Cairo's ARGB32 is native-endian, which is DRM's ARGB8888 on little-endian
    // machines.
    debug_assert_eq!(stride, width * 4);
    MemoryRenderBuffer::from_slice(
        &data,
        Fourcc::Argb8888,
        (width, HEIGHT),
        1,
        Transform::Normal,
        None,
    )
}

fn paint(cr: &cairo::Context, look: &Look, content: &Content) {
    let width = f64::from(content.width);
    let height = f64::from(HEIGHT);
    if content.rounded {
        let radius = f64::from(crate::window::CORNER_RADIUS);
        cr.arc(radius, radius, radius, PI, 1.5 * PI);
        cr.arc(width - radius, radius, radius, 1.5 * PI, 2.0 * PI);
        cr.line_to(width, height);
        cr.line_to(0.0, height);
        cr.close_path();
        cr.clip();
    }

    let palette = match (look.dark, content.active) {
        (false, true) => &LIGHT,
        (false, false) => &LIGHT_BACKDROP,
        (true, true) => &DARK,
        (true, false) => &DARK_BACKDROP,
    };
    let content_alpha = if content.active {
        1.0
    } else {
        BACKDROP_CONTENT_ALPHA
    };
    set_source(cr, palette.background, 1.0);
    cr.paint().ok();

    let middle = height / 2.0;
    let mut left_edge = PADDING;
    let mut right_edge = width - PADDING;
    for (button, center) in slots(look, content.width) {
        set_source(cr, palette.foreground, 0.1 * content_alpha);
        cr.arc(center, middle, CIRCLE_RADIUS, 0.0, 2.0 * PI);
        cr.fill().ok();
        set_source(cr, palette.foreground, content_alpha);
        draw_icon(cr, button, content.maximized, center, middle);
        if center < width / 2.0 {
            left_edge = left_edge.max(center + SLOT_WIDTH / 2.0);
        } else {
            right_edge = right_edge.min(center - SLOT_WIDTH / 2.0);
        }
    }

    // Centered on the whole bar, shrunk evenly so it never runs under the
    // buttons of either side.
    let half = (width / 2.0 - left_edge).min(right_edge - width / 2.0) - TITLE_MARGIN;
    if half <= 0.0 || content.title.is_empty() {
        return;
    }
    let layout = pangocairo::functions::create_layout(cr);
    pangocairo::functions::context_set_resolution(&layout.context(), 96.0);
    layout.context_changed();
    layout.set_font_description(Some(&pangocairo::pango::FontDescription::from_string(
        &look.title_font,
    )));
    layout.set_text(&content.title);
    layout.set_single_paragraph_mode(true);
    layout.set_ellipsize(pangocairo::pango::EllipsizeMode::End);
    layout.set_width((2.0 * half * f64::from(pangocairo::pango::SCALE)) as i32);
    layout.set_alignment(pangocairo::pango::Alignment::Center);
    let (_, text_height) = layout.pixel_size();
    set_source(cr, palette.foreground, content_alpha);
    cr.move_to(width / 2.0 - half, middle - f64::from(text_height) / 2.0);
    pangocairo::functions::show_layout(cr, &layout);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ButtonLayout;

    #[test]
    fn buttons_fit_a_bar_of_the_minimum_width() {
        let look = Look {
            buttons: ButtonLayout::parse("minimize:maximize,close"),
            ..Look::default()
        };
        let width = Titlebar::minimum_width(&look);
        assert_eq!(width, 6 + 34 + 6 + 34 + 3 + 34 + 24);
        assert_eq!(
            Titlebar::button_at(&look, width, 6.0 + 17.0, 23.0),
            Some(WindowButton::Minimize)
        );
        assert_eq!(
            Titlebar::button_at(&look, width, f64::from(width) - 6.0 - 17.0, 23.0),
            Some(WindowButton::Close)
        );
    }

    #[test]
    fn the_middle_of_the_bar_is_no_button() {
        let look = Look::default();
        assert_eq!(Titlebar::button_at(&look, 400, 200.0, 23.0), None);
    }
}
