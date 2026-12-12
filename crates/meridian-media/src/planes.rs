//! A picture a CPU decoder decoded, as the planes of samples it holds.

#![expect(unsafe_code, reason = "planes are the decoders' own memory")]

/// How a picture's chroma is had beside its luma.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chroma {
    Mono,
    /// Half as wide and half as high.
    Half,
    /// Half as wide.
    HalfWidth,
    Full,
}

/// What a stream says of its colors, as H.273 numbers them; 2 is
/// unspecified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
    pub full_range: bool,
}

impl Default for Colour {
    fn default() -> Self {
        Self {
            primaries: 2,
            transfer: 2,
            matrix: 2,
            full_range: false,
        }
    }
}

/// Where chroma had half as often as luma sits among the luma samples it
/// goes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Siting {
    /// Halfway between them, across and down.
    Centre,
    /// On the first across, halfway between them down.
    Left,
    /// On the first, across and down.
    TopLeft,
}

/// One plane: its samples row after row, the bytes from one row's start to
/// the next, and how many samples wide and high it is.
#[derive(Debug, Clone, Copy)]
pub struct Plane<'a> {
    pub samples: &'a [u8],
    pub stride: usize,
    pub width: u32,
    pub height: u32,
}

/// A decoded picture's luma, its blue and red chroma unless it is luma
/// alone, and how to read them.
#[derive(Debug, Clone, Copy)]
pub struct Planes<'a> {
    pub luma: Plane<'a>,
    pub chroma: Option<[Plane<'a>; 2]>,
    pub layout: Chroma,
    /// Bits a sample takes; past 8 each is held in two bytes, low first.
    pub depth: u8,
    pub siting: Siting,
    pub colour: Colour,
}

impl Plane<'_> {
    /// The plane at `samples`, `stride` bytes a row and `height` rows, or
    /// an empty one where there is none or it would be larger than memory
    /// can be.
    ///
    /// # Safety
    /// `samples` is null, or holds `stride` times `height` bytes that stay
    /// as they are for as long as the plane is held, where that product is
    /// at most `isize::MAX`.
    pub(crate) unsafe fn of(samples: *const u8, stride: usize, width: u32, height: u32) -> Self {
        let length = stride
            .checked_mul(height as usize)
            .filter(|&length| isize::try_from(length).is_ok() && !samples.is_null() && stride != 0);
        let Some(length) = length else {
            return Self {
                samples: &[],
                stride: 0,
                width: 0,
                height: 0,
            };
        };
        Self {
            // SAFETY: as the caller says.
            samples: unsafe { std::slice::from_raw_parts(samples, length) },
            stride,
            width,
            height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plane_larger_than_memory_can_be_is_empty() {
        let bytes = [0u8; 4];
        for (stride, height) in [(usize::MAX / 2 + 1, 2), (isize::MAX as usize, 2)] {
            // SAFETY: a size past `isize::MAX` reads none of `bytes`.
            let plane = unsafe { Plane::of(bytes.as_ptr(), stride, 1, height) };
            assert!(plane.samples.is_empty(), "{stride} by {height}");
        }
        // SAFETY: `bytes` holds the 2 by 2 bytes.
        let plane = unsafe { Plane::of(bytes.as_ptr(), 2, 2, 2) };
        assert_eq!(plane.samples.len(), 4);
    }
}
