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

impl Encoding {
    pub(crate) fn planes_block(self, bits: i32) -> [f32; 8] {
        // Samples of more than eight bits sit at the top of sixteen.
        let stored = if bits > 8 { 16 } else { 8 };
        let code = (2f32.powi(stored) - 1.0) / 2f32.powi(stored - bits);
        let (luma, chroma) = if self.full_range {
            let most = 2f32.powi(bits) - 1.0;
            (
                (code / most, 0.0),
                (code / most, -2f32.powi(bits - 1) / most),
            )
        } else {
            let step = 2f32.powi(bits - 8);
            (
                (code / (219.0 * step), -16.0 / 219.0),
                (code / (224.0 * step), -128.0 / 224.0),
            )
        };
        let (kr, kb) = match self.matrix {
            Matrix::Bt601 => (0.299, 0.114),
            Matrix::Bt709 => (0.2126, 0.0722),
            Matrix::Bt2020 => (0.2627, 0.0593),
        };
        let kg = 1.0 - kr - kb;
        [
            luma.0,
            luma.1,
            chroma.0,
            chroma.1,
            2.0 * (1.0 - kr),
            2.0 * (1.0 - kb) * kb / kg,
            2.0 * (1.0 - kr) * kr / kg,
            2.0 * (1.0 - kb),
        ]
    }
}

const fn fourcc(code: [u8; 4]) -> u32 {
    u32::from_le_bytes(code)
}

const NV12: u32 = fourcc(*b"NV12");
const P010: u32 = fourcc(*b"P010");
const R8: u32 = fourcc(*b"R8  ");
const GR88: u32 = fourcc(*b"GR88");
const R16: u32 = fourcc(*b"R16 ");
const GR32: u32 = fourcc(*b"GR32");

/// The DRM formats are little-endian words; Vulkan's packed formats are
/// named from the high bits down, its byte formats from the low byte up.
/// Those clients hand in come first; the rest are Meridian's own.
const FORMATS: [Format; 16] = [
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
    // One channel of coverage, as glyphs and icons are rasterized into, or
    // NV12's luma taken in by itself.
    Format {
        fourcc: R8,
        vk: vk::Format::R8_UNORM,
        alpha: false,
        yuv: false,
    },
    // The other planes of a YUV buffer taken in one by one, where the GPU
    // reads no image of it whole.
    Format {
        fourcc: GR88,
        vk: vk::Format::R8G8_UNORM,
        alpha: false,
        yuv: false,
    },
    Format {
        fourcc: R16,
        vk: vk::Format::R16_UNORM,
        alpha: false,
        yuv: false,
    },
    Format {
        fourcc: GR32,
        vk: vk::Format::R16G16_UNORM,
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

pub(crate) fn planes_of(code: u32) -> Option<(u32, u32, i32)> {
    match code {
        NV12 => Some((R8, GR88, 8)),
        P010 => Some((R16, GR32, 10)),
        _ => None,
    }
}

pub(crate) fn dither_step(format: vk::Format) -> f32 {
    match format {
        vk::Format::A2B10G10R10_UNORM_PACK32
        | vk::Format::A2R10G10B10_UNORM_PACK32
        | vk::Format::R16G16B16A16_SFLOAT => 1.0 / 1023.0,
        _ => 1.0 / 255.0,
    }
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
            // NV12's is one and a half, rounded up: only ever a count of what
            // is held.
            vk::Format::R8G8_UNORM
            | vk::Format::R16_UNORM
            | vk::Format::G8_B8R8_2PLANE_420_UNORM => 2,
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
        assert_eq!(format_of(R8).unwrap().bytes_per_pixel(), 1);
        assert!(!FOURCCS.contains(&R8));
    }

    #[test]
    fn planes_are_read_as_formats_of_their_own() {
        for (yuv, bytes) in [(NV12, (1, 2)), (P010, (2, 4))] {
            let (luma, chroma, _) = planes_of(yuv).unwrap();
            let (luma, chroma) = (format_of(luma).unwrap(), format_of(chroma).unwrap());
            assert_eq!((luma.bytes_per_pixel(), chroma.bytes_per_pixel()), bytes);
            assert!(!FOURCCS.contains(&luma.fourcc) && !FOURCCS.contains(&chroma.fourcc));
        }
    }

    fn drawn(block: [f32; 8], [y, cb, cr]: [f32; 3]) -> [f32; 3] {
        let y = y * block[0] + block[1];
        let (cb, cr) = (cb * block[2] + block[3], cr * block[2] + block[3]);
        [
            y + block[4] * cr,
            y - block[5] * cb - block[6] * cr,
            y + block[7] * cb,
        ]
    }

    #[test]
    fn planes_come_back_as_the_colours_they_were_coded_from() {
        for matrix in [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020] {
            let (kr, kb) = match matrix {
                Matrix::Bt601 => (0.299, 0.114),
                Matrix::Bt709 => (0.2126, 0.0722),
                Matrix::Bt2020 => (0.2627, 0.0593),
            };
            for full_range in [false, true] {
                for bits in [8, 10] {
                    let block = Encoding { matrix, full_range }.planes_block(bits);
                    for rgb in [[1.0, 0.0, 0.0], [0.2, 0.6, 0.9], [1.0; 3], [0.0; 3]] {
                        let [r, g, b] = rgb;
                        let y = kr * r + (1.0 - kr - kb) * g + kb * b;
                        let (cb, cr) = ((b - y) / (2.0 * (1.0 - kb)), (r - y) / (2.0 * (1.0 - kr)));
                        let codes = if full_range {
                            let most = 2f32.powi(bits) - 1.0;
                            let half = 2f32.powi(bits - 1);
                            [y * most, cb * most + half, cr * most + half]
                        } else {
                            let step = 2f32.powi(bits - 8);
                            [
                                (16.0 + 219.0 * y) * step,
                                (128.0 + 224.0 * cb) * step,
                                (128.0 + 224.0 * cr) * step,
                            ]
                        };
                        // As UNORM reads them: ten bits at the top of sixteen.
                        let read = codes.map(|code| {
                            if bits == 8 {
                                code / 255.0
                            } else {
                                code * 64.0 / 65535.0
                            }
                        });
                        let came = drawn(block, read);
                        for (came, was) in came.into_iter().zip(rgb) {
                            assert!(
                                (came - was).abs() < 1e-4,
                                "{matrix:?} full range {full_range}, {bits} bits: {rgb:?} came back as {came:?}"
                            );
                        }
                    }
                }
            }
        }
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
