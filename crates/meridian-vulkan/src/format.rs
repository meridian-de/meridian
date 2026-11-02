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
    /// Luma and chroma in planes of their own, read through a conversion:
    /// only ever in a dmabuf.
    pub yuv: bool,
}

/// The equations a YUV buffer's colors were turned into it by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Matrix {
    Bt601,
    #[default]
    Bt709,
    Bt2020,
}

/// How a YUV buffer holds its colors. One that does not say is taken to be
/// BT.709 in limited range, as video made for today's screens is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Encoding {
    pub matrix: Matrix,
    pub full_range: bool,
}

const fn fourcc(code: [u8; 4]) -> u32 {
    u32::from_le_bytes(code)
}

const NV12: u32 = fourcc(*b"NV12");
const P010: u32 = fourcc(*b"P010");

/// The DRM formats are little-endian words; Vulkan's packed formats are
/// named from the high bits down, its byte formats from the low byte up.
/// Those clients hand in come first; the rest are Meridian's own.
const FORMATS: [Format; 13] = [
    Format {
        fourcc: fourcc(*b"AR24"),
        vk: vk::Format::B8G8R8A8_UNORM,
        alpha: true,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"XR24"),
        vk: vk::Format::B8G8R8A8_UNORM,
        alpha: false,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"AB24"),
        vk: vk::Format::R8G8B8A8_UNORM,
        alpha: true,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"XB24"),
        vk: vk::Format::R8G8B8A8_UNORM,
        alpha: false,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"AR30"),
        vk: vk::Format::A2R10G10B10_UNORM_PACK32,
        alpha: true,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"XR30"),
        vk: vk::Format::A2R10G10B10_UNORM_PACK32,
        alpha: false,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"AB30"),
        vk: vk::Format::A2B10G10R10_UNORM_PACK32,
        alpha: true,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"XB30"),
        vk: vk::Format::A2B10G10R10_UNORM_PACK32,
        alpha: false,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"AB4H"),
        vk: vk::Format::R16G16B16A16_SFLOAT,
        alpha: true,
        yuv: false,
    },
    Format {
        fourcc: fourcc(*b"XB4H"),
        vk: vk::Format::R16G16B16A16_SFLOAT,
        alpha: false,
        yuv: false,
    },
    Format {
        fourcc: NV12,
        vk: vk::Format::G8_B8R8_2PLANE_420_UNORM,
        alpha: false,
        yuv: true,
    },
    // As NV12, ten bits a sample in the top of sixteen.
    Format {
        fourcc: P010,
        vk: vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
        alpha: false,
        yuv: true,
    },
    // One channel of coverage, as glyphs and icons are rasterized into.
    Format {
        fourcc: fourcc(*b"R8  "),
        vk: vk::Format::R8_UNORM,
        alpha: false,
        yuv: false,
    },
];

/// Every format Meridian draws that clients may hand in.
pub const FOURCCS: [u32; 12] = {
    let mut fourccs = [0; 12];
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
    /// YUV has no alpha to hide, and Vulkan allows no other view of it.
    pub fn components(self) -> vk::ComponentMapping {
        let alpha = if self.alpha || self.yuv {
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
            // One and a half, rounded up: only ever a count of what is held.
            vk::Format::G8_B8R8_2PLANE_420_UNORM => 2,
            vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16 => 3,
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
        assert_eq!(format_of(fourcc(*b"YU12")), None);
    }

    #[test]
    fn yuv_is_read_opaque_through_a_conversion() {
        for fourcc in [NV12, P010] {
            let format = format_of(fourcc).unwrap();
            assert!(format.yuv && !format.alpha);
            assert!(FOURCCS.contains(&fourcc));
        }
    }
}
