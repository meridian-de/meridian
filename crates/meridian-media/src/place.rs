//! Where each pixel of the recorded picture comes from in the buffer the
//! compositor copied: the part of the source recorded, turned upright and
//! fitted into the picture, whose size is set when the recording starts.

use wayland_client::protocol::wl_output::Transform;

/// A rectangle of the upright source, in its pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// As the shader takes it: a picture pixel's center to the buffer's
/// normalized coordinates, row by row, and the picture's size.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[repr(C)]
pub struct Place {
    pub row_x: [f32; 4],
    pub row_y: [f32; 4],
    pub size: [u32; 2],
    /// What a sample's code is written as into an image of normalized
    /// samples.
    pub store: f32,
    pub padding: u32,
    /// How much red, green and blue make up luma, the last unused.
    pub weights: [f32; 4],
    /// In a sample's codes: where luma starts, how far it spans, how far
    /// chroma spans and where its middle is.
    pub levels: [f32; 4],
}

/// How many bits a luma or chroma sample takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Depth {
    #[default]
    Eight,
    /// Held in the top of sixteen.
    Ten,
}

impl Depth {
    /// Bytes a sample is held in.
    #[must_use]
    pub fn bytes(self) -> u32 {
        match self {
            Self::Eight => 1,
            Self::Ten => 2,
        }
    }

    fn store(self) -> f32 {
        match self {
            Self::Eight => 1.0 / 255.0,
            Self::Ten => 64.0 / 65535.0,
        }
    }
}

/// What part of a sample's codes luma and chroma take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Range {
    /// From 16 to 235 for luma, 16 to 240 for chroma, four times that in ten
    /// bits.
    #[default]
    Limited,
    Full,
}

impl Range {
    fn levels(self, depth: Depth) -> [f32; 4] {
        match (self, depth) {
            (Self::Limited, Depth::Eight) => [16.0, 219.0, 224.0, 128.0],
            (Self::Limited, Depth::Ten) => [64.0, 876.0, 896.0, 512.0],
            (Self::Full, Depth::Eight) => [0.0, 255.0, 255.0, 128.0],
            (Self::Full, Depth::Ten) => [0.0, 1023.0, 1023.0, 512.0],
        }
    }
}

/// The equations colors are turned into luma and chroma by. A stream names
/// its own in the picture's parameters, so what plays it reads it back alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Matrix {
    Bt601,
    #[default]
    Bt709,
}

impl Matrix {
    fn weights(self) -> [f32; 4] {
        match self {
            Self::Bt601 => [0.299, 0.587, 0.114, 0.0],
            Self::Bt709 => [0.2126, 0.7152, 0.0722, 0.0],
        }
    }

    /// Its number among H.273's matrix coefficients.
    #[must_use]
    pub fn h273(self) -> u8 {
        match self {
            Self::Bt601 => 6,
            Self::Bt709 => 1,
        }
    }
}

impl Place {
    pub fn bytes(&self) -> Vec<u8> {
        self.row_x
            .iter()
            .chain(&self.row_y)
            .flat_map(|value| value.to_ne_bytes())
            .chain(self.size.iter().flat_map(|value| value.to_ne_bytes()))
            .chain(self.store.to_ne_bytes())
            .chain(self.padding.to_ne_bytes())
            .chain(self.weights.iter().flat_map(|value| value.to_ne_bytes()))
            .chain(self.levels.iter().flat_map(|value| value.to_ne_bytes()))
            .collect()
    }

    /// The same, its colors turned by `matrix`.
    #[must_use]
    pub fn by(mut self, matrix: Matrix) -> Self {
        self.weights = matrix.weights();
        self
    }

    /// The same, its colors taking `range` of the codes of samples
    /// `depth` deep.
    #[must_use]
    pub fn in_range(mut self, range: Range, depth: Depth) -> Self {
        self.levels = range.levels(depth);
        self.store = depth.store();
        self
    }

    /// Where the center of picture pixel `(x, y)` is in the buffer, in its
    /// pixels.
    pub fn source_of(&self, (x, y): (u32, u32), (width, height): (u32, u32)) -> (f64, f64) {
        let centre = [f64::from(x) + 0.5, f64::from(y) + 0.5, 1.0];
        let dot = |row: &[f32; 4]| -> f64 {
            row.iter()
                .zip(centre)
                .map(|(weight, value)| f64::from(*weight) * value)
                .sum()
        };
        (
            dot(&self.row_x) * f64::from(width),
            dot(&self.row_y) * f64::from(height),
        )
    }
}

fn turned(transform: Transform) -> bool {
    matches!(
        transform,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    )
}

/// The size of the source the right way round, from its buffer's.
pub fn upright_size(transform: Transform, (width, height): (u32, u32)) -> (u32, u32) {
    if turned(transform) {
        (height, width)
    } else {
        (width, height)
    }
}

fn to_buffer(transform: Transform, (width, height): (f64, f64), (x, y): (f64, f64)) -> (f64, f64) {
    let upright_width = if turned(transform) { height } else { width };
    let flipped = matches!(
        transform,
        Transform::Flipped | Transform::Flipped90 | Transform::Flipped180 | Transform::Flipped270
    );
    let (x, y) = if flipped {
        (upright_width - x, y)
    } else {
        (x, y)
    };
    match transform {
        Transform::_90 | Transform::Flipped90 => (y, height - x),
        Transform::_180 | Transform::Flipped180 => (width - x, height - y),
        Transform::_270 | Transform::Flipped270 => (width - y, x),
        _ => (x, y),
    }
}

/// Where the picture, `picture` pixels large, takes its pixels from in a
/// buffer `buffer` pixels large turned by `transform`: `area` of the
/// upright source, or all of it, as large as fits the picture, centered.
pub fn place(
    transform: Transform,
    buffer: (u32, u32),
    area: Option<Area>,
    picture: (u32, u32),
) -> Place {
    let (upright_width, upright_height) = upright_size(transform, buffer);
    let area = area.unwrap_or(Area {
        x: 0.0,
        y: 0.0,
        width: f64::from(upright_width),
        height: f64::from(upright_height),
    });
    let (picture_width, picture_height) = (f64::from(picture.0), f64::from(picture.1));
    let scale = (picture_width / area.width).min(picture_height / area.height);
    let offset = (
        (picture_width - area.width * scale) / 2.0,
        (picture_height - area.height * scale) / 2.0,
    );
    let size = (f64::from(buffer.0), f64::from(buffer.1));
    let normalized = |(x, y): (f64, f64)| {
        let upright = (
            area.x + (x - offset.0) / scale,
            area.y + (y - offset.1) / scale,
        );
        let (x, y) = to_buffer(transform, size, upright);
        (x / size.0, y / size.1)
    };
    let origin = normalized((0.0, 0.0));
    let along_x = normalized((1.0, 0.0));
    let along_y = normalized((0.0, 1.0));
    Place {
        row_x: [
            (along_x.0 - origin.0) as f32,
            (along_y.0 - origin.0) as f32,
            origin.0 as f32,
            0.0,
        ],
        row_y: [
            (along_x.1 - origin.1) as f32,
            (along_y.1 - origin.1) as f32,
            origin.1 as f32,
            0.0,
        ],
        size: [picture.0, picture.1],
        store: Depth::Eight.store(),
        padding: 0,
        weights: Matrix::Bt709.weights(),
        levels: Range::Limited.levels(Depth::Eight),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(found: (f64, f64), expected: (f64, f64)) {
        assert!(
            (found.0 - expected.0).abs() < 1e-3 && (found.1 - expected.1).abs() < 1e-3,
            "{found:?} is not {expected:?}"
        );
    }

    #[test]
    fn a_whole_display_maps_pixel_for_pixel() {
        let place = place(Transform::Normal, (1920, 1080), None, (1920, 1080));
        close(place.source_of((0, 0), (1920, 1080)), (0.5, 0.5));
        close(
            place.source_of((1919, 1079), (1920, 1080)),
            (1919.5, 1079.5),
        );
    }

    #[test]
    fn a_selection_starts_at_its_corner() {
        let area = Area {
            x: 100.0,
            y: 50.0,
            width: 640.0,
            height: 480.0,
        };
        let place = place(Transform::Normal, (1920, 1080), Some(area), (640, 480));
        close(place.source_of((0, 0), (1920, 1080)), (100.5, 50.5));
    }

    #[test]
    fn a_display_turned_a_quarter_comes_out_upright() {
        // Upright 1080 wide and 1920 high; the buffer is 1920 by 1080.
        let place = place(Transform::_90, (1920, 1080), None, (1080, 1920));
        // The upright top left corner is the buffer's bottom left.
        close(place.source_of((0, 0), (1920, 1080)), (0.5, 1079.5));
        // Upright top right is the buffer's top left.
        close(place.source_of((1079, 0), (1920, 1080)), (0.5, 0.5));
    }

    #[test]
    fn a_window_grown_since_the_start_is_shrunk_to_fit_and_centred() {
        // Was 800 by 600; is now 1600 by 600.
        let place = place(Transform::Normal, (1600, 600), None, (800, 600));
        // Half as large, so 150 rows of black above and below.
        close(place.source_of((0, 150), (1600, 600)), (1.0, 1.0));
        let above = place.source_of((0, 0), (1600, 600));
        assert!(above.1 < 0.0);
    }
}
