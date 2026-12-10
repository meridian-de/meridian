use std::fmt;

use crate::error::ArcError;

/// Upper bound on either PNG edge accepted by [`Pixels::from_png`], matching
/// 16K GPU texture limits before any pixel buffer is allocated.
const MAX_PNG_DIMENSION: u32 = 16_384;

/// Upper bound on decoded pixel buffer bytes accepted by [`Pixels::from_png`]
/// (256 MiB) to reject decompression bombs.
const MAX_PNG_BYTES: usize = 256 * 1024 * 1024;

/// Errors returned when decoding or encoding [`Pixels`] as PNG.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum PngError {
    /// Decoding PNG bytes failed.
    #[error("cannot decode PNG: {0}")]
    Decode(#[source] ArcError),
    /// Encoding pixels as PNG failed.
    #[error("cannot encode PNG: {0}")]
    Encode(#[source] ArcError),
    /// Image dimensions exceed the maximum allowed size.
    #[error("PNG dimensions {width}x{height} exceed the {MAX_PNG_DIMENSION}px limit")]
    TooLarge { width: u32, height: u32 },
    /// Decoded pixel buffer exceeds the maximum allowed byte budget.
    #[error("PNG pixel buffer exceeds the {MAX_PNG_BYTES}-byte limit")]
    TooManyBytes,
}

fn checked_pixel_bytes(width: u32, height: u32) -> Result<(u32, usize), PngError> {
    if width > MAX_PNG_DIMENSION || height > MAX_PNG_DIMENSION {
        return Err(PngError::TooLarge { width, height });
    }
    let stride = width.checked_mul(4).ok_or(PngError::TooManyBytes)?;
    let total = usize::try_from(stride)
        .ok()
        .and_then(|row| {
            usize::try_from(height)
                .ok()
                .and_then(|h| row.checked_mul(h))
        })
        .ok_or(PngError::TooManyBytes)?;
    if total > MAX_PNG_BYTES {
        return Err(PngError::TooManyBytes);
    }
    Ok((stride, total))
}

/// Pixels copied out of the compositor: `height` rows of `width`, `stride`
/// bytes apart, in `wl_shm`'s ARGB8888 in the machine's byte order and
/// premultiplied.
#[derive(Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bytes: Vec<u8>,
}

impl Pixels {
    /// The pixels of `png`, premultiplied as the compositor takes them.
    ///
    /// # Errors
    /// Returns [`PngError`] when `png` cannot be decoded or exceeds the
    /// dimension or byte budget.
    pub fn from_png(png: &[u8]) -> Result<Self, PngError> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder
            .read_info()
            .map_err(|error| PngError::Decode(ArcError::new(error)))?;
        let info = reader.info();
        checked_pixel_bytes(info.width, info.height)?;
        let raw_size = reader.output_buffer_size().ok_or(PngError::TooManyBytes)?;
        if raw_size > MAX_PNG_BYTES {
            return Err(PngError::TooManyBytes);
        }
        let mut bytes = vec![0; raw_size];
        let frame = reader
            .next_frame(&mut bytes)
            .map_err(|error| PngError::Decode(ArcError::new(error)))?;
        let (width, height) = (frame.width, frame.height);
        let (stride, total_bytes) = checked_pixel_bytes(width, height)?;
        let channels = frame.color_type.samples();
        let row = frame.line_size;
        if width == 0 || height == 0 || row == 0 || channels == 0 {
            return Ok(Self {
                width,
                height,
                stride,
                bytes: Vec::new(),
            });
        }
        let mut pixels = Vec::with_capacity(total_bytes);
        for line in bytes.chunks(row).take(height as usize) {
            for pixel in line.chunks(channels).take(width as usize) {
                let (red, green, blue, alpha) = match *pixel {
                    [grey] => (grey, grey, grey, 0xFF),
                    [grey, alpha] => (grey, grey, grey, alpha),
                    [red, green, blue] => (red, green, blue, 0xFF),
                    [red, green, blue, alpha, ..] => (red, green, blue, alpha),
                    _ => (0, 0, 0, 0),
                };
                let premultiplied = |channel: u8| {
                    u8::try_from((u16::from(channel) * u16::from(alpha) + 127) / 255)
                        .unwrap_or(0xFF)
                };
                pixels.extend(
                    u32::from_be_bytes([
                        alpha,
                        premultiplied(red),
                        premultiplied(green),
                        premultiplied(blue),
                    ])
                    .to_ne_bytes(),
                );
            }
        }
        Ok(Self {
            width,
            height,
            stride,
            bytes: pixels,
        })
    }

    /// Straight RGBA rows with no gaps, as PNGs and notifications take
    /// them.
    #[must_use]
    pub fn straight(&self) -> Vec<u8> {
        let row = self.stride as usize;
        if row == 0 || self.width == 0 || self.height == 0 {
            return Vec::new();
        }
        let Some(capacity) = usize::try_from(self.width)
            .ok()
            .and_then(|w| {
                usize::try_from(self.height)
                    .ok()
                    .and_then(|h| w.checked_mul(h))
            })
            .and_then(|pixels| pixels.checked_mul(4))
        else {
            return Vec::new();
        };
        let available_rows = self.bytes.len().div_ceil(row).min(self.height as usize);
        let available_bytes = available_rows
            .saturating_mul(self.width as usize)
            .saturating_mul(4);
        let mut straight = Vec::with_capacity(capacity.min(available_bytes));
        for line in self.bytes.chunks(row).take(self.height as usize) {
            for pixel in line.as_chunks::<4>().0.iter().take(self.width as usize) {
                let [alpha, red, green, blue] =
                    u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]).to_be_bytes();
                let unmultiplied = |channel: u8| match alpha {
                    0 => 0,
                    0xFF => channel,
                    _ => u8::try_from(
                        (u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha),
                    )
                    .unwrap_or(0xFF),
                };
                straight.extend([
                    unmultiplied(red),
                    unmultiplied(green),
                    unmultiplied(blue),
                    alpha,
                ]);
            }
        }
        straight
    }

    /// The pixels as a PNG, written fast or squeezed `small`.
    ///
    /// # Errors
    /// Returns [`PngError::Encode`] when the PNG cannot be written.
    pub fn png(&self, small: bool) -> Result<Vec<u8>, PngError> {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(if small {
            png::Compression::Balanced
        } else {
            png::Compression::Fast
        });
        let mut writer = encoder
            .write_header()
            .map_err(|error| PngError::Encode(ArcError::new(error)))?;
        writer
            .write_image_data(&self.straight())
            .map_err(|error| PngError::Encode(ArcError::new(error)))?;
        writer
            .finish()
            .map_err(|error| PngError::Encode(ArcError::new(error)))?;
        Ok(png)
    }
}

impl fmt::Debug for Pixels {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Pixels")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_PNG_DIMENSION, Pixels, PngError};

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn png_with_ihdr(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::from(*b"\x89PNG\r\n\x1a\n");
        let mut chunk = Vec::with_capacity(17);
        chunk.extend_from_slice(b"IHDR");
        chunk.extend_from_slice(&width.to_be_bytes());
        chunk.extend_from_slice(&height.to_be_bytes());
        chunk.extend_from_slice(&[8, 6, 0, 0, 0]);
        out.extend_from_slice(&13_u32.to_be_bytes());
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&crc32(&chunk).to_be_bytes());
        out.extend_from_slice(&0_u32.to_be_bytes());
        out.extend_from_slice(b"IDAT");
        out.extend_from_slice(&crc32(b"IDAT").to_be_bytes());
        out
    }

    #[test]
    fn a_png_read_back_is_the_pixels_it_was_written_from() {
        // Half see-through red, and opaque blue, premultiplied.
        let argb = |pixel: [u8; 4]| u32::from_be_bytes(pixel).to_ne_bytes();
        let bytes = [argb([0x80, 0x80, 0, 0]), argb([0xFF, 0, 0, 0xFF])].concat();
        let pixels = Pixels {
            width: 2,
            height: 1,
            stride: 8,
            bytes,
        };
        let png = pixels.png(false).unwrap();
        assert_eq!(pixels.straight(), [0xFF, 0, 0, 0x80, 0, 0, 0xFF, 0xFF]);
        assert_eq!(Pixels::from_png(&png).unwrap(), pixels);
    }

    #[test]
    fn straight_returns_empty_on_zero_stride_or_dimensions() {
        let zero_stride = Pixels {
            width: 4,
            height: 4,
            stride: 0,
            bytes: vec![0xFF; 64],
        };
        assert_eq!(zero_stride.straight(), [] as [u8; 0]);

        let huge_empty = Pixels {
            width: u32::MAX,
            height: u32::MAX,
            stride: 4,
            bytes: Vec::new(),
        };
        assert_eq!(huge_empty.straight(), [] as [u8; 0]);
    }

    #[test]
    fn from_png_rejects_oversized_dimensions_and_byte_budget() {
        let too_wide = png_with_ihdr(MAX_PNG_DIMENSION + 1, 1);
        assert!(matches!(
            Pixels::from_png(&too_wide),
            Err(PngError::TooLarge {
                width,
                height: 1,
            }) if width == MAX_PNG_DIMENSION + 1
        ));

        let too_many_bytes = png_with_ihdr(MAX_PNG_DIMENSION, MAX_PNG_DIMENSION);
        assert!(matches!(
            Pixels::from_png(&too_many_bytes),
            Err(PngError::TooManyBytes)
        ));
    }
}
