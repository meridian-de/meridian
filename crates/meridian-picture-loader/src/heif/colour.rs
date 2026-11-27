//! A decoded picture's luma and chroma made sRGB pixels.

use meridian_video::de265::{Chroma, Colour, De265Picture};
use moxcms::{
    CicpColorPrimaries, CicpProfile, ColorProfile, Layout, MatrixCoefficients,
    TransferCharacteristics, TransformOptions,
};

use crate::Picture;

/// Paints `decoded` onto `picture` at `at`, cut to it, its luma and
/// chroma made red, green and blue as `signalled` says, else as its own
/// stream says.
pub fn paint(
    decoded: &De265Picture<'_>,
    signalled: Option<Colour>,
    picture: &mut Picture,
    at: (u32, u32),
) -> Result<(), String> {
    let stream = decoded.colour();
    let full_range = signalled.map_or(stream.full_range, |signalled| signalled.full_range);
    let matrix = signalled
        .map(|signalled| signalled.matrix)
        .filter(|&matrix| matrix != 2)
        .unwrap_or(stream.matrix);
    let depth = decoded.depth(0);
    if !(8..=16).contains(&depth) {
        return Err(format!("{depth} bits a sample"));
    }
    let (width, height) = decoded.size(0);
    let shown = (
        width.min(picture.width.saturating_sub(at.0)) as usize,
        height.min(picture.height.saturating_sub(at.1)) as usize,
    );
    let range = Range::new(depth, full_range);
    let matrix = Matrix::of(matrix);
    // The planes of green, blue and red themselves take luma's range.
    let (middle, spread) = match matrix {
        Matrix::Identity => (range.black, range.luma),
        Matrix::Weighted { .. } => (range.middle, range.chroma),
    };
    let luma = Plane::of(decoded, 0, depth);
    let chroma = decoded.chroma();
    let chromas = (chroma != Chroma::Mono)
        .then(|| (Plane::of(decoded, 1, depth), Plane::of(decoded, 2, depth)));
    // Chroma sits beside every other luma sample and halfway between
    // rows, where it is had half as often.
    let (wide, high) = decoded.size(1);
    let columns: Vec<Between> = (0..shown.0)
        .map(|x| match chroma {
            Chroma::Half | Chroma::HalfWidth => Between::at(x as f32 / 2.0, wide),
            _ => Between::at(x as f32, wide),
        })
        .collect();
    let mut lumas = vec![0.0; shown.0];
    let mut blues = vec![0.0; wide as usize];
    let mut reds = vec![0.0; wide as usize];
    let row = picture.width as usize * 4;
    for y in 0..shown.1 {
        luma.row(y, (range.black, range.luma), &mut lumas);
        let start = (at.1 as usize + y) * row + at.0 as usize * 4;
        let line = &mut picture.pixels[start..start + shown.0 * 4];
        let Some((blue, red)) = &chromas else {
            for (pixel, &luma) in line.chunks_exact_mut(4).zip(&lumas) {
                let grey = byte(luma);
                pixel.copy_from_slice(&[grey, grey, grey, 255]);
            }
            continue;
        };
        let rows = match chroma {
            Chroma::Half => Between::at(y as f32 / 2.0 - 0.25, high),
            _ => Between::at(y as f32, high),
        };
        blue.blended(&rows, (middle, spread), &mut blues);
        red.blended(&rows, (middle, spread), &mut reds);
        for ((pixel, column), &luma) in line.chunks_exact_mut(4).zip(&columns).zip(&lumas) {
            let at = |values: &[f32]| {
                let first = values[column.first];
                first + (values[column.second] - first) * column.share
            };
            pixel.copy_from_slice(&matrix.rgba(luma, at(&blues), at(&reds)));
        }
    }
    Ok(())
}

struct Plane<'a> {
    samples: &'a [u8],
    stride: usize,
    wide: bool,
}

impl<'a> Plane<'a> {
    fn of(decoded: &'a De265Picture<'_>, plane: u8, depth: u8) -> Self {
        let (samples, stride) = decoded.plane(plane);
        Self {
            samples,
            stride,
            wide: depth > 8,
        }
    }

    fn row(&self, y: usize, (middle, spread): (f32, f32), levels: &mut [f32]) {
        let start = y * self.stride;
        let length = levels.len() * if self.wide { 2 } else { 1 };
        let Some(samples) = self.samples.get(start..start + length) else {
            levels.fill(0.0);
            return;
        };
        if self.wide {
            for (level, pair) in levels.iter_mut().zip(samples.chunks_exact(2)) {
                *level = (f32::from(u16::from_le_bytes([pair[0], pair[1]])) - middle) / spread;
            }
        } else {
            for (level, &sample) in levels.iter_mut().zip(samples) {
                *level = (f32::from(sample) - middle) / spread;
            }
        }
    }

    fn blended(&self, rows: &Between, range: (f32, f32), levels: &mut [f32]) {
        self.row(rows.first, range, levels);
        if rows.share == 0.0 || rows.second == rows.first {
            return;
        }
        let mut second = vec![0.0; levels.len()];
        self.row(rows.second, range, &mut second);
        for (level, second) in levels.iter_mut().zip(second) {
            *level += (second - *level) * rows.share;
        }
    }
}

struct Between {
    first: usize,
    second: usize,
    share: f32,
}

impl Between {
    fn at(place: f32, count: u32) -> Self {
        let last = count.saturating_sub(1) as usize;
        let place = place.max(0.0);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a place within a plane"
        )]
        let first = (place.floor() as usize).min(last);
        Self {
            first,
            second: (first + 1).min(last),
            share: place - place.floor(),
        }
    }
}

struct Range {
    black: f32,
    luma: f32,
    middle: f32,
    chroma: f32,
}

impl Range {
    fn new(depth: u8, full: bool) -> Self {
        let scale = f32::from(1_u16 << (depth - 8));
        let most = scale * 256.0 - 1.0;
        if full {
            Self {
                black: 0.0,
                luma: most,
                middle: scale * 128.0,
                chroma: most,
            }
        } else {
            Self {
                black: 16.0 * scale,
                luma: 219.0 * scale,
                middle: 128.0 * scale,
                chroma: 224.0 * scale,
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Matrix {
    Identity,
    Weighted {
        red: f32,
        green_blue: f32,
        green_red: f32,
        blue: f32,
    },
}

impl Matrix {
    fn of(matrix: u8) -> Self {
        let (weight_red, weight_blue) = match matrix {
            0 => return Self::Identity,
            1 => (0.2126, 0.0722),
            9 | 10 => (0.2627, 0.0593),
            _ => (0.299, 0.114),
        };
        let weight_green = 1.0 - weight_red - weight_blue;
        Self::Weighted {
            red: 2.0 * (1.0 - weight_red),
            green_blue: 2.0 * weight_blue * (1.0 - weight_blue) / weight_green,
            green_red: 2.0 * weight_red * (1.0 - weight_red) / weight_green,
            blue: 2.0 * (1.0 - weight_blue),
        }
    }

    fn rgba(self, luma: f32, blue_chroma: f32, red_chroma: f32) -> [u8; 4] {
        match self {
            Self::Identity => [byte(red_chroma), byte(luma), byte(blue_chroma), 255],
            Self::Weighted {
                red,
                green_blue,
                green_red,
                blue,
            } => [
                byte(luma + red * red_chroma),
                byte(luma - green_blue * blue_chroma - green_red * red_chroma),
                byte(luma + blue * blue_chroma),
                255,
            ],
        }
    }
}

fn byte(level: f32) -> u8 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "held within 0 to 255"
    )]
    let byte = (level.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    byte
}

/// Makes `picture`'s colors, which the ICC profile `profile` describes,
/// sRGB; left as they are when it cannot be read.
pub fn from_profile(picture: &mut Picture, profile: &[u8]) {
    if let Ok(profile) = ColorProfile::new_from_slice(profile) {
        to_srgb(picture, &profile);
    }
}

/// Makes `picture`'s colors, which `signalled` names, sRGB.
pub fn from_signalled(picture: &mut Picture, signalled: Colour) {
    let primaries = match signalled.primaries {
        2 => Ok(CicpColorPrimaries::Bt709),
        primaries => CicpColorPrimaries::try_from(primaries),
    };
    let transfer = match signalled.transfer {
        2 => Ok(TransferCharacteristics::Srgb),
        transfer => TransferCharacteristics::try_from(transfer),
    };
    let (Ok(primaries), Ok(transfer)) = (primaries, transfer) else {
        return;
    };
    if primaries == CicpColorPrimaries::Bt709 && transfer == TransferCharacteristics::Srgb {
        return;
    }
    let profile = ColorProfile::new_from_cicp(CicpProfile {
        color_primaries: primaries,
        transfer_characteristics: transfer,
        matrix_coefficients: MatrixCoefficients::Identity,
        full_range: true,
    });
    to_srgb(picture, &profile);
}

fn to_srgb(picture: &mut Picture, profile: &ColorProfile) {
    let Ok(transform) = profile.create_transform_8bit(
        Layout::Rgba,
        &ColorProfile::new_srgb(),
        Layout::Rgba,
        TransformOptions::default(),
    ) else {
        return;
    };
    let mut pixels = vec![0; picture.pixels.len()];
    if transform.transform(&picture.pixels, &mut pixels).is_ok() {
        picture.pixels = pixels;
    }
}
