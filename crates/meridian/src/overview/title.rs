//! The selected window's title, drawn in a pill.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::element::{Id, memory::MemoryRenderBuffer},
    },
    utils::{Logical, Size, Transform},
};

/// The title's pill: text inset, how far below the window, how wide at most.
pub const TITLE_PAD_X: f64 = 12.0;
pub const TITLE_PAD_Y: f64 = 6.0;
pub const TITLE_BELOW: f64 = 10.0;
/// Premultiplied.
pub const TITLE_PILL: [f32; 4] = [0.0, 0.0, 0.0, 0.6];
const TITLE_MAX_WIDTH: f64 = 360.0;

/// The selected window's title, drawn in a pill.
#[derive(Debug)]
pub struct Title {
    /// The text alone, in its ink; the GPU paints the pill under it, if
    /// any.
    pub text: MemoryRenderBuffer,
    pub size: Size<i32, Logical>,
    pub pill: Id,
}

pub(crate) const WHITE_INK: [f64; 3] = [1.0, 1.0, 1.0];
pub(crate) const DARK_INK: [f64; 3] = [0.11, 0.11, 0.125];

pub(crate) fn draw_title(title: &str, font: &str, [red, green, blue]: [f64; 3]) -> Title {
    let measure =
        cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).expect("a one pixel image");
    let context = cairo::Context::new(&measure).expect("a context on an image");
    let layout = pangocairo::functions::create_layout(&context);
    pangocairo::functions::context_set_resolution(&layout.context(), 96.0);
    layout.context_changed();
    layout.set_font_description(Some(&pangocairo::pango::FontDescription::from_string(font)));
    layout.set_text(title);
    layout.set_single_paragraph_mode(true);
    layout.set_ellipsize(pangocairo::pango::EllipsizeMode::End);
    layout.set_width(
        ((TITLE_MAX_WIDTH - 2.0 * TITLE_PAD_X) * f64::from(pangocairo::pango::SCALE)) as i32,
    );
    let (text_width, text_height) = layout.pixel_size();
    let width = (f64::from(text_width) + 2.0 * TITLE_PAD_X).ceil() as i32;
    let height = (f64::from(text_height) + 2.0 * TITLE_PAD_Y).ceil() as i32;

    let (text_width, text_height) = (text_width.max(1), text_height.max(1));
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, text_width, text_height)
        .expect("a title-sized image");
    {
        let cr = cairo::Context::new(&surface).expect("a context on an image");
        pangocairo::functions::update_layout(&cr, &layout);
        cr.set_source_rgba(red, green, blue, 1.0);
        pangocairo::functions::show_layout(&cr, &layout);
    }
    surface.flush();
    let data = surface.data().expect("the only reference to the image");
    Title {
        text: MemoryRenderBuffer::from_slice(
            &data,
            Fourcc::Argb8888,
            (text_width, text_height),
            1,
            Transform::Normal,
            None,
        ),
        size: (width, height).into(),
        pill: Id::new(),
    }
}
