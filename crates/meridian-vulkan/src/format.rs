//! DRM fourcc codes as Vulkan formats.

use ash::vk;

/// A buffer format as Vulkan reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub fourcc: u32,
    pub vk: vk::Format,
    /// False for the X formats, whose fourth channel is padding: sampled,
    /// it reads as opaque.
    pub alpha: bool,
}

const fn fourcc(code: [u8; 4]) -> u32 {
    u32::from_le_bytes(code)
}

/// The DRM formats are little-endian words; Vulkan's packed formats are
/// named from the high bits down, its byte formats from the low byte up.
/// Those clients hand in come first; the rest are Meridian's own.
const FORMATS: [Format; 11] = [
    Format {
        fourcc: fourcc(*b"AR24"),
        vk: vk::Format::B8G8R8A8_UNORM,
        alpha: true,
    },
    Format {
        fourcc: fourcc(*b"XR24"),
        vk: vk::Format::B8G8R8A8_UNORM,
        alpha: false,
    },
    Format {
        fourcc: fourcc(*b"AB24"),
        vk: vk::Format::R8G8B8A8_UNORM,
        alpha: true,
    },
    Format {
        fourcc: fourcc(*b"XB24"),
        vk: vk::Format::R8G8B8A8_UNORM,
        alpha: false,
    },
    Format {
        fourcc: fourcc(*b"AR30"),
        vk: vk::Format::A2R10G10B10_UNORM_PACK32,
        alpha: true,
    },
    Format {
        fourcc: fourcc(*b"XR30"),
        vk: vk::Format::A2R10G10B10_UNORM_PACK32,
        alpha: false,
    },
    Format {
        fourcc: fourcc(*b"AB30"),
        vk: vk::Format::A2B10G10R10_UNORM_PACK32,
        alpha: true,
    },
    Format {
        fourcc: fourcc(*b"XB30"),
        vk: vk::Format::A2B10G10R10_UNORM_PACK32,
        alpha: false,
    },
    Format {
        fourcc: fourcc(*b"AB4H"),
        vk: vk::Format::R16G16B16A16_SFLOAT,
        alpha: true,
    },
    Format {
        fourcc: fourcc(*b"XB4H"),
        vk: vk::Format::R16G16B16A16_SFLOAT,
        alpha: false,
    },
    // One channel of coverage, as glyphs and icons are rasterized into.
    Format {
        fourcc: fourcc(*b"R8  "),
        vk: vk::Format::R8_UNORM,
        alpha: false,
    },
];

/// Every format Meridian draws that clients may hand in.
pub const FOURCCS: [u32; 10] = {
    let mut fourccs = [0; 10];
    let mut at = 0;
    while at < fourccs.len() {
        fourccs[at] = FORMATS[at].fourcc;
        at += 1;
    }
    fourccs
};

/// The Vulkan format a buffer of `fourcc` is read as, if Meridian draws it.
pub fn format_of(fourcc: u32) -> Option<Format> {
    FORMATS
        .iter()
        .copied()
        .find(|format| format.fourcc == fourcc)
}

impl Format {
    /// How the image is viewed: the padding of an X format read as opaque.
    pub fn components(self) -> vk::ComponentMapping {
        let alpha = if self.alpha {
            vk::ComponentSwizzle::IDENTITY
        } else {
            vk::ComponentSwizzle::ONE
        };
        vk::ComponentMapping::default().a(alpha)
    }

    pub fn bytes_per_pixel(self) -> usize {
        match self.vk {
            vk::Format::R16G16B16A16_SFLOAT => 8,
            vk::Format::R8_UNORM => 1,
            _ => 4,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_is_read_byte_by_byte_as_bgra() {
        let format = format_of(fourcc(*b"AR24")).unwrap();
        assert_eq!(format.vk, vk::Format::B8G8R8A8_UNORM);
        assert!(format.alpha);
    }

    #[test]
    fn padding_is_sampled_opaque() {
        let format = format_of(fourcc(*b"XR24")).unwrap();
        assert_eq!(format.components().a, vk::ComponentSwizzle::ONE);
    }

    #[test]
    fn coverage_is_drawn_but_not_offered_to_clients() {
        let coverage = fourcc(*b"R8  ");
        assert_eq!(format_of(coverage).unwrap().bytes_per_pixel(), 1);
        assert!(!FOURCCS.contains(&coverage));
    }

    #[test]
    fn a_format_meridian_does_not_draw_is_none() {
        assert_eq!(format_of(fourcc(*b"NV12")), None);
    }
}
