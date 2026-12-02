//! The pointer's image: a surface a client sets, a shape it names from the
//! cursor theme, or the theme's own arrow.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub use cursor_icon::CursorIcon;
use meridian_kms::drm::buffer::DrmFourcc;
use resvg::tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use tracing::warn;
use wayland_server::protocol::wl_surface::WlSurface;

use crate::{
    geometry::{Logical, Point},
    scene::Pixels,
};

/// How large the cursor is when nothing says otherwise.
const SIZE: u32 = 24;

/// What a client has the pointer show over its surfaces.
#[derive(Debug, Clone, PartialEq)]
pub enum CursorImage {
    Hidden,
    Named(CursorIcon),
    Surface(WlSurface),
}

#[derive(Debug)]
pub struct Cursor {
    pub status: CursorImage,
    held: Option<CursorIcon>,
    theme: xcursor::CursorTheme,
    theme_name: String,
    size: u32,
    scale: i32,
    shapes: HashMap<CursorIcon, Shape>,
    started: Instant,
    away: bool,
    resting: bool,
    used: Instant,
}

#[derive(Debug)]
struct Shape {
    frames: Vec<Frame>,
}

#[derive(Debug)]
pub struct Frame {
    pub buffer: Pixels,
    /// Where in the image the pointer is.
    pub hotspot: Point<i32, Logical>,
    delay: Duration,
}

fn theme_name(name: &str) -> String {
    Some(name)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| std::env::var("XCURSOR_THEME").ok())
        .unwrap_or_else(|| "default".to_owned())
}

fn theme_size(size: u32) -> u32 {
    Some(size)
        .filter(|&size| size > 0)
        .or_else(|| {
            std::env::var("XCURSOR_SIZE")
                .ok()
                .and_then(|size| size.parse().ok())
                .filter(|&size| size > 0)
        })
        .unwrap_or(SIZE)
}

impl Default for Cursor {
    fn default() -> Self {
        let name = theme_name("");
        let mut cursor = Self {
            status: CursorImage::Named(CursorIcon::Default),
            held: None,
            theme: xcursor::CursorTheme::load(&name),
            theme_name: name,
            size: theme_size(0),
            scale: 1,
            shapes: HashMap::new(),
            started: Instant::now(),
            away: false,
            resting: false,
            used: Instant::now(),
        };
        cursor.load(CursorIcon::Default);
        cursor
    }
}

impl Cursor {
    /// Shows what a client asked for, loading a shape it names.
    pub fn set(&mut self, status: CursorImage) {
        if let CursorImage::Named(icon) = status {
            self.load(icon);
        }
        self.status = status;
    }

    /// Shows a shape of Meridian's own over the client's, or the client's
    /// again.
    pub fn hold(&mut self, icon: Option<CursorIcon>) {
        if let Some(icon) = icon {
            self.load(icon);
        }
        self.held = icon;
    }

    /// What is shown now.
    pub fn shown(&self) -> CursorImage {
        if self.away || self.resting {
            return CursorImage::Hidden;
        }
        self.held
            .map_or_else(|| self.status.clone(), CursorImage::Named)
    }

    pub fn set_away(&mut self, away: bool) {
        self.away = away;
    }

    /// Hides the cursor until a pointing device is used; whether it showed.
    pub fn rest(&mut self) -> bool {
        !std::mem::replace(&mut self.resting, true)
    }

    /// A pointing device used at `now`: the cursor shows again. Whether it
    /// was resting.
    pub fn used(&mut self, now: Instant) -> bool {
        self.used = now;
        std::mem::replace(&mut self.resting, false)
    }

    /// When the pointer lying still for `after` hides the cursor; none
    /// while it is resting already.
    pub fn rests_at(&self, after: Duration) -> Option<Instant> {
        (!self.resting).then(|| self.used + after)
    }

    /// Whether what is shown plays frames in turn.
    pub fn animated(&self) -> bool {
        let CursorImage::Named(icon) = self.shown() else {
            return false;
        };
        self.shapes
            .get(&icon)
            .or_else(|| self.shapes.get(&CursorIcon::Default))
            .is_some_and(|shape| shape.frames.len() > 1)
    }

    /// Loads the shapes again when the outputs' largest scale changes.
    pub fn set_scale(&mut self, scale: f64) {
        let scale = (scale.ceil() as i32).max(1);
        if scale != self.scale {
            self.scale = scale;
            self.reload();
        }
    }

    /// The theme's name and size.
    pub fn theme(&self) -> (&str, u32) {
        (&self.theme_name, self.size)
    }

    /// Takes the shapes from another theme, or at another size; an empty
    /// name and 0 are the environment's.
    pub fn set_theme(&mut self, name: &str, size: u32) {
        let (name, size) = (theme_name(name), theme_size(size));
        if name != self.theme_name || size != self.size {
            self.theme = xcursor::CursorTheme::load(&name);
            self.theme_name = name;
            self.size = size;
            self.reload();
        }
    }

    /// Drops cached GPU textures for every loaded cursor shape so they upload
    /// again on a recreated device.
    pub fn drop_gpu_caches(&self) {
        for shape in self.shapes.values() {
            for frame in &shape.frames {
                frame.buffer.drop_texture();
            }
        }
    }

    fn reload(&mut self) {
        let icons: Vec<CursorIcon> = self.shapes.keys().copied().collect();
        self.shapes.clear();
        for icon in icons {
            self.load(icon);
        }
    }

    /// The frame of a named shape to show at `now`, or of the default one
    /// when the theme has no such shape.
    pub fn frame(&self, icon: CursorIcon, now: Instant) -> Option<&Frame> {
        let elapsed = now.saturating_duration_since(self.started);
        let shape = self
            .shapes
            .get(&icon)
            .or_else(|| self.shapes.get(&CursorIcon::Default))?;
        let length: Duration = shape.frames.iter().map(|frame| frame.delay).sum();
        if length.is_zero() {
            return shape.frames.first();
        }
        let mut into = Duration::from_nanos(
            u64::try_from(elapsed.as_nanos() % length.as_nanos()).unwrap_or_default(),
        );
        shape.frames.iter().find(|frame| {
            if into < frame.delay {
                return true;
            }
            into -= frame.delay;
            false
        })
    }

    fn load(&mut self, icon: CursorIcon) {
        if self.shapes.contains_key(&icon) {
            return;
        }
        let pixels = self.size * self.scale.unsigned_abs();
        let images = std::iter::once(icon.name())
            .chain(icon.alt_names().iter().copied())
            .find_map(|name| self.theme.load_icon(name))
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|content| xcursor::parser::parse_xcursor(&content))
            .filter(|images| !images.is_empty());
        let frames = match images {
            Some(images) => frames(&images, pixels, self.scale),
            None if icon == CursorIcon::Default => {
                warn!("the cursor theme has no arrow; drawing one");
                vec![arrow(pixels, self.scale)]
            }
            None => return,
        };
        self.shapes.insert(icon, Shape { frames });
    }
}

fn frames(images: &[xcursor::parser::Image], pixels: u32, scale: i32) -> Vec<Frame> {
    let nearest = images
        .iter()
        .map(|image| image.size)
        .min_by_key(|&size| size.abs_diff(pixels))
        .unwrap_or(pixels);
    images
        .iter()
        .filter(|image| image.size == nearest)
        .map(|image| Frame {
            // In the order of the file whatever the field's name: words
            // of alpha, red, green and blue, the low byte first.
            buffer: Pixels::new(
                image.pixels_rgba.clone(),
                DrmFourcc::Argb8888 as u32,
                (image.width.cast_signed(), image.height.cast_signed()),
                scale,
            ),
            hotspot: Point::from((image.xhot.cast_signed(), image.yhot.cast_signed()))
                .downscale(scale),
            delay: Duration::from_millis(u64::from(image.delay)),
        })
        .collect()
}

fn arrow(pixels: u32, scale: i32) -> Frame {
    let side = pixels.clamp(1, 256);
    let pixmap = drawn_arrow(side);
    let side = side.cast_signed();
    Frame {
        // tiny-skia's premultiplied RGBA, byte by byte.
        buffer: Pixels::new(
            pixmap.take(),
            DrmFourcc::Abgr8888 as u32,
            (side, side),
            scale,
        ),
        hotspot: Point::from((1, 1)),
        delay: Duration::ZERO,
    }
}

fn drawn_arrow(side: u32) -> Pixmap {
    let unit = side as f32 / 24.0;
    let mut pixmap = Pixmap::new(side, side).expect("a side of 1 to 256 pixels");
    let mut outline = PathBuilder::new();
    outline.move_to(unit, unit);
    for (x, y) in [
        (1.0, 18.0),
        (5.5, 14.0),
        (8.5, 21.0),
        (11.5, 19.5),
        (8.5, 13.0),
        (14.0, 13.0),
    ] {
        outline.line_to(x * unit, y * unit);
    }
    outline.close();
    let outline = outline.finish().expect("the arrow's outline");
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(Color::WHITE);
    pixmap.fill_path(
        &outline,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    paint.set_color(Color::BLACK);
    let stroke = Stroke {
        width: 1.5 * unit,
        ..Stroke::default()
    };
    pixmap.stroke_path(&outline, &paint, &stroke, Transform::identity(), None);
    pixmap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrow_drawn_without_a_theme_is_white_edged_in_black() {
        let arrow = drawn_arrow(48);
        let pixel = |x: u32, y: u32| arrow.pixel(x, y).expect("in the arrow's square");
        let inside = pixel(8, 16);
        assert_eq!(
            [inside.red(), inside.green(), inside.blue(), inside.alpha()],
            [255; 4]
        );
        let edge = pixel(2, 20);
        assert_eq!((edge.red(), edge.alpha()), (0, 255));
        assert_eq!(pixel(40, 8).alpha(), 0, "nothing beside it");
    }
}
