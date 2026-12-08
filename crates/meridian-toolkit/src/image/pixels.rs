use std::fmt;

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
    /// When `png` cannot be read as a PNG.
    pub fn from_png(png: &[u8]) -> Result<Self, png::DecodingError> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info()?;
        let mut bytes = vec![0; reader.output_buffer_size().unwrap_or(0)];
        let frame = reader.next_frame(&mut bytes)?;
        let (width, height) = (frame.width, frame.height);
        let channels = frame.color_type.samples();
        let row = frame.line_size;
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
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
            stride: width * 4,
            bytes: pixels,
        })
    }

    /// Straight RGBA rows with no gaps, as PNGs and notifications take
    /// them.
    #[must_use]
    pub fn straight(&self) -> Vec<u8> {
        let row = self.stride as usize;
        let mut straight = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        for line in self.bytes.chunks(row).take(self.height as usize) {
            for pixel in line.chunks_exact(4).take(self.width as usize) {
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
    /// When the PNG cannot be written.
    pub fn png(&self, small: bool) -> Result<Vec<u8>, png::EncodingError> {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(if small {
            png::Compression::Balanced
        } else {
            png::Compression::Fast
        });
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.straight())?;
        writer.finish()?;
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
    use super::Pixels;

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
}
