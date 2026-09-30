//! The header bar Meridian draws over windows it decorates, after libadwaita's:
//! how it is laid out and painted, and where its buttons are.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{element::memory::MemoryRenderBuffer, utils::CommitCounter},
    },
    utils::{Logical, Point, Rectangle, Size, Transform},
};

use crate::settings::{Look, WindowButton};

pub const HEIGHT: i32 = 40;

// Lower than libadwaita's header bar: its 24 px round buttons, 8 px from the
// edges and from each other, in 28 px slots 4 px apart.
const PADDING: f64 = 6.0;
const SLOT_WIDTH: f64 = 28.0;
const SLOT_SPACING: f64 = 4.0;
const TITLE_MARGIN: f64 = 12.0;
// Backdrop header bars dim what is on them rather than recolor it.
const BACKDROP_CONTENT_ALPHA: f32 = 0.5;
const DISC: [f32; 3] = [0.1, 0.15, 0.3];

#[derive(Debug, Clone, Copy)]
struct Rgba(f32, f32, f32, f32);

impl Rgba {
    fn premultiplied(self, alpha: f32) -> [f32; 4] {
        let a = self.3 * alpha;
        [self.0 * a, self.1 * a, self.2 * a, a]
    }

    fn toward(self, other: Self, share: f32) -> Self {
        let mix = |from: f32, to: f32| from + (to - from) * share;
        Self(
            mix(self.0, other.0),
            mix(self.1, other.1),
            mix(self.2, other.2),
            mix(self.3, other.3),
        )
    }
}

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
    /// How far it is the window in use, from 0 to 1: on its way while the
    /// focus changes.
    pub active: f32,
    pub maximized: bool,
    /// How much the top corners are cut to the window's radius, from none
    /// to whole.
    pub round: f32,
    /// How far the close, maximize and minimize buttons answer the pointer:
    /// 1 under it, 2 pressed, and on their way between.
    pub buttons: [f32; 3],
}

/// How the GPU paints the bar, in its logical pixels: colors premultiplied,
/// each button's middle across it, if it has one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paint {
    pub background: [f32; 4],
    pub foreground: [f32; 4],
    pub radius: f32,
    pub close: Option<f32>,
    pub maximize: Option<f32>,
    pub minimize: Option<f32>,
    pub maximized: bool,
    /// How much of the foreground the discs under close, maximize and
    /// minimize are filled with.
    pub discs: [f32; 3],
}

/// The title, laid out and drawn, and where on the bar it goes.
#[derive(Debug)]
pub struct Title {
    pub buffer: MemoryRenderBuffer,
    pub at: Point<f64, Logical>,
    pub size: Size<f64, Logical>,
}

#[derive(Debug, Clone, PartialEq)]
struct Written {
    text: String,
    font: String,
    color: [f32; 4],
    width: f64,
    scale: i32,
}

/// A window's titlebar: what the GPU paints it with, counted as it changes,
/// and its title, drawn again only when it changes.
#[derive(Debug, Default)]
pub struct Titlebar {
    pub commit: CommitCounter,
    painted: Option<(Paint, String)>,
    title: Option<(Written, Option<Title>)>,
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

    /// How the bar is painted, and its title at `scale` with how much of
    /// it shows, if it has one with room for it.
    pub fn draw(
        &mut self,
        look: &Look,
        content: &Content,
        scale: i32,
    ) -> (Paint, Option<(&Title, f32)>) {
        let (backdrop, active) = if look.dark {
            (&DARK_BACKDROP, &DARK)
        } else {
            (&LIGHT_BACKDROP, &LIGHT)
        };
        let background = backdrop
            .background
            .toward(active.background, content.active);
        let foreground = backdrop
            .foreground
            .toward(active.foreground, content.active);
        let content_alpha =
            BACKDROP_CONTENT_ALPHA + (1.0 - BACKDROP_CONTENT_ALPHA) * content.active;
        let width = f64::from(content.width);
        let mut paint = Paint {
            background: background.premultiplied(1.0),
            foreground: foreground.premultiplied(content_alpha),
            radius: crate::window::CORNER_RADIUS as f32 * content.round,
            close: None,
            maximize: None,
            minimize: None,
            maximized: content.maximized,
            discs: content.buttons.map(disc),
        };
        let mut left_edge = PADDING;
        let mut right_edge = width - PADDING;
        for (button, center) in slots(look, content.width) {
            let slot = match button {
                WindowButton::Close => &mut paint.close,
                WindowButton::Maximize => &mut paint.maximize,
                WindowButton::Minimize => &mut paint.minimize,
            };
            *slot = Some(center as f32);
            if center < width / 2.0 {
                left_edge = left_edge.max(center + SLOT_WIDTH / 2.0);
            } else {
                right_edge = right_edge.min(center - SLOT_WIDTH / 2.0);
            }
        }
        if self
            .painted
            .as_ref()
            .is_none_or(|(painted, theme)| *painted != paint || *theme != look.icon_theme)
        {
            self.painted = Some((paint, look.icon_theme.clone()));
            self.commit.increment();
        }

        // Centered on the whole bar, shrunk evenly so it never runs under the
        // buttons of either side.
        let half = (width / 2.0 - left_edge).min(right_edge - width / 2.0) - TITLE_MARGIN;
        if half <= 0.0 || content.title.is_empty() {
            self.title = None;
            return (paint, None);
        }
        // Written whole and shown in part, so that it is not written
        // again for every step of the focus changing.
        let written = Written {
            text: content.title.clone(),
            font: look.title_font.clone(),
            color: foreground.premultiplied(1.0),
            width: 2.0 * half,
            scale,
        };
        if self
            .title
            .as_ref()
            .is_none_or(|(drawn, _)| *drawn != written)
        {
            let title = write(&written, (width / 2.0 - half, f64::from(HEIGHT) / 2.0));
            self.title = Some((written, title));
        }
        (
            paint,
            self.title
                .as_ref()
                .and_then(|(_, title)| title.as_ref())
                .map(|title| (title, content_alpha)),
        )
    }

    /// The button under a point on the bar, in its own coordinates.
    pub fn button_at(look: &Look, width: i32, x: f64, y: f64) -> Option<WindowButton> {
        slots(look, width)
            .into_iter()
            .find_map(|(button, center)| slot(center).contains((x, y)).then_some(button))
    }

    /// Where a button is on a bar `width` wide, if the bar has it.
    pub fn button_area(
        look: &Look,
        width: i32,
        button: WindowButton,
    ) -> Option<Rectangle<f64, Logical>> {
        slots(look, width)
            .into_iter()
            .find_map(|(shown, center)| (shown == button).then(|| slot(center)))
    }
}

fn disc(answers: f32) -> f32 {
    let [rest, hovered, pressed] = DISC;
    if answers <= 1.0 {
        rest + (hovered - rest) * answers.max(0.0)
    } else {
        hovered + (pressed - hovered) * (answers.min(2.0) - 1.0)
    }
}

fn slot(center: f64) -> Rectangle<f64, Logical> {
    let middle = f64::from(HEIGHT) / 2.0;
    Rectangle::new(
        (center - SLOT_WIDTH / 2.0, middle - SLOT_WIDTH / 2.0).into(),
        (SLOT_WIDTH, SLOT_WIDTH).into(),
    )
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

fn write(written: &Written, (left, middle): (f64, f64)) -> Option<Title> {
    let layout = |context: &cairo::Context| {
        let layout = pangocairo::functions::create_layout(context);
        pangocairo::functions::context_set_resolution(&layout.context(), 96.0);
        layout.context_changed();
        layout.set_font_description(Some(&pangocairo::pango::FontDescription::from_string(
            &written.font,
        )));
        layout.set_text(&written.text);
        layout.set_single_paragraph_mode(true);
        layout.set_ellipsize(pangocairo::pango::EllipsizeMode::End);
        layout.set_width((written.width * f64::from(pangocairo::pango::SCALE)) as i32);
        layout.set_alignment(pangocairo::pango::Alignment::Center);
        layout
    };
    let measure =
        cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).expect("a one pixel image");
    let (_, height) =
        layout(&cairo::Context::new(&measure).expect("a context on an image")).pixel_size();
    let scale = written.scale.max(1);
    let exact = Point::<f64, Logical>::from((left, middle - f64::from(height) / 2.0));
    let at = Point::from((exact.x.floor(), exact.y.floor()));
    let shift = exact - at;
    let width = (written.width + shift.x).ceil() as i32;
    let height = (f64::from(height.max(1)) + shift.y).ceil() as i32;
    let mut surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, width * scale, height * scale).ok()?;
    {
        let context = cairo::Context::new(&surface).expect("a context on an image");
        context.scale(f64::from(scale), f64::from(scale));
        context.translate(shift.x, shift.y);
        let laid_out = layout(&context);
        let [r, g, b, a] = written.color.map(f64::from);
        let unmultiplied = |channel: f64| if a > 0.0 { channel / a } else { 0.0 };
        context.set_source_rgba(unmultiplied(r), unmultiplied(g), unmultiplied(b), a);
        pangocairo::functions::show_layout(&context, &laid_out);
    }
    surface.flush();
    let data = surface.data().expect("the only reference to the image");
    // Cairo's ARGB32 is native-endian, which is DRM's ARGB8888 on
    // little-endian machines.
    let buffer = MemoryRenderBuffer::from_slice(
        &data,
        Fourcc::Argb8888,
        (width * scale, height * scale),
        scale,
        Transform::Normal,
        None,
    );
    Some(Title {
        buffer,
        at,
        size: (f64::from(width), f64::from(height)).into(),
    })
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
        assert_eq!(width, 6 + 28 + 6 + 28 + 4 + 28 + 24);
        assert_eq!(
            Titlebar::button_at(&look, width, 6.0 + 14.0, 20.0),
            Some(WindowButton::Minimize)
        );
        assert_eq!(
            Titlebar::button_at(&look, width, f64::from(width) - 6.0 - 14.0, 20.0),
            Some(WindowButton::Close)
        );
    }

    #[test]
    fn a_title_too_wide_for_an_image_is_left_out() {
        let content = Content {
            width: 40_000,
            title: "Wide".to_owned(),
            active: 1.0,
            maximized: false,
            round: 1.0,
            buttons: [0.0; 3],
        };
        let mut titlebar = Titlebar::default();
        let (_, title) = titlebar.draw(&Look::default(), &content, 2);
        assert!(title.is_none());
    }

    #[test]
    fn a_bar_between_in_use_and_not_is_painted_between_the_two() {
        let mut titlebar = Titlebar::default();
        let mut drawn = |active: f32| {
            let content = Content {
                width: 400,
                title: "Between".to_owned(),
                active,
                maximized: false,
                round: 1.0,
                buttons: [0.0; 3],
            };
            let (paint, title) = titlebar.draw(&Look::default(), &content, 1);
            let (title, shows) = title.expect("a title");
            (paint.background[0], paint.foreground[3], shows, title.at)
        };
        let (behind, half, in_use) = (drawn(0.0), drawn(0.5), drawn(1.0));
        assert!(behind.0 < half.0 && half.0 < in_use.0, "the bar itself");
        assert!(behind.1 < half.1 && half.1 < in_use.1, "its buttons");
        assert!(behind.2 < half.2 && half.2 < in_use.2, "its title");
        assert!((in_use.2 - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_title_is_written_once_for_a_focus_that_changes() {
        let mut titlebar = Titlebar::default();
        let mut written = |active: f32| {
            let content = Content {
                width: 400,
                title: "Once".to_owned(),
                active,
                maximized: false,
                round: 1.0,
                buttons: [0.0; 3],
            };
            titlebar.draw(&Look::default(), &content, 1);
            titlebar.title.as_ref().map(|(written, _)| written.clone())
        };
        assert_eq!(written(0.0), written(0.6));
    }

    #[test]
    fn a_button_s_disc_fills_as_it_answers_the_pointer() {
        let filled: Vec<f32> = [0.0, 0.5, 1.0, 1.5, 2.0].into_iter().map(disc).collect();
        assert!(filled.is_sorted_by(|less, more| less < more), "{filled:?}");
        assert!((filled[0] - DISC[0]).abs() < f32::EPSILON);
        assert!((filled[2] - DISC[1]).abs() < f32::EPSILON);
        assert!((filled[4] - DISC[2]).abs() < f32::EPSILON);
    }

    #[test]
    fn the_middle_of_the_bar_is_no_button() {
        let look = Look::default();
        assert_eq!(Titlebar::button_at(&look, 400, 200.0, 20.0), None);
    }
}
