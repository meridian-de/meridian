//! H.264 on the CPU through openh264, for machines without hardware encode or
//! decode: the system's library, as Cisco builds it, loaded when needed.

#![expect(
    unsafe_code,
    reason = "openh264 is loaded from a library of the system's"
)]

use std::{sync::OnceLock, time::Duration};

use openh264::{
    OpenH264API, Timestamp,
    decoder::{Decoder, DecoderConfig},
    encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod,
        QpRange, RateControlMode, UsageType, VuiConfig,
    },
    formats::YUVSource,
};

use crate::{
    Encoded, Quality,
    nal::{self, Codec, ParameterSets},
    place::Place,
    planes::{Chroma, Colour, Plane, Planes, Siting},
};

/// The largest picture openh264 encodes, either way round.
pub const LARGEST: (u32, u32) = (3840, 2160);
const LIBRARY: &str = "libopenh264.so.8";

#[derive(Debug, thiserror::Error)]
pub enum CpuError {
    #[error("cannot load {LIBRARY}: {0}")]
    Load(String),
    #[error("openh264 failed: {0}")]
    Encode(String),
}

/// Whether `libopenh264.so.8` can be loaded on this machine.
pub fn available() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| load_api().is_ok())
}

fn load_api() -> Result<OpenH264API, CpuError> {
    // SAFETY: the library is openh264 2.6, whose interface the bindings
    // were made from; distributions build it for Cisco to sign, so its hash
    // is none of those the crate knows.
    unsafe { OpenH264API::from_blob_path_unchecked(LIBRARY) }
        .map_err(|error| CpuError::Load(error.to_string()))
}

pub struct Openh264 {
    encoder: Encoder,
    size: (u32, u32),
    rate: u32,
    sets: ParameterSets,
    u: Vec<u8>,
    v: Vec<u8>,
}

struct Picture<'a> {
    size: (u32, u32),
    stride: usize,
    y: &'a [u8],
    u: &'a [u8],
    v: &'a [u8],
}

impl YUVSource for Picture<'_> {
    fn dimensions(&self) -> (usize, usize) {
        (self.size.0 as usize, self.size.1 as usize)
    }

    fn strides(&self) -> (usize, usize, usize) {
        let chroma = self.size.0 as usize / 2;
        (self.stride, chroma, chroma)
    }

    fn y(&self) -> &[u8] {
        self.y
    }

    fn u(&self) -> &[u8] {
        self.u
    }

    fn v(&self) -> &[u8] {
        self.v
    }
}

impl Openh264 {
    /// An encoder of pictures `size` large, at most `rate` a second, at a fixed
    /// quantizer for `quality`.
    ///
    /// # Errors
    /// When the library is missing or refuses the size.
    pub fn new(size: (u32, u32), quality: Quality, rate: u32) -> Result<Self, CpuError> {
        let api = load_api()?;
        let qp = match quality {
            Quality::High => 20,
            Quality::Standard => 26,
        };
        let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(8));
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Off)
            .qp(QpRange::new(qp, qp))
            .skip_frames(false)
            .max_frame_rate(FrameRate::from_hz(rate as f32))
            .complexity(Complexity::Low)
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .num_threads(u16::try_from(threads).unwrap_or(1))
            .vui(VuiConfig::bt709());
        let encoder = Encoder::with_api_config(api, config)
            .map_err(|error| CpuError::Encode(error.to_string()))?;
        let chroma = (size.0 / 2 * size.1 / 2) as usize;
        Ok(Self {
            encoder,
            size,
            rate,
            sets: ParameterSets::default(),
            u: vec![0; chroma],
            v: vec![0; chroma],
        })
    }

    /// An encoder of pictures `size` large, targeting `bits` a second for
    /// streaming.
    ///
    /// # Errors
    /// When the library is missing or refuses the size.
    pub fn new_bitrate(size: (u32, u32), bits: u64, rate: u32) -> Result<Self, CpuError> {
        let encoder = make_bitrate_encoder(bits, rate)?;
        let chroma = (size.0 / 2 * size.1 / 2) as usize;
        Ok(Self {
            encoder,
            size,
            rate,
            sets: ParameterSets::default(),
            u: vec![0; chroma],
            v: vec![0; chroma],
        })
    }

    /// Updates the target bitrate for subsequent pictures.
    pub fn set_rate(&mut self, bits: u64) {
        if let Ok(encoder) = make_bitrate_encoder(bits, self.rate) {
            self.encoder = encoder;
        }
    }

    /// Encodes NV12 in rows `stride` wide, luma then chroma, as the GPU
    /// read it back, starting a picture decoded on its own when `key`.
    /// Returns the Annex B stream and whether it is a keyframe.
    ///
    /// # Errors
    /// When openh264 fails.
    pub fn encode_annex_b(
        &mut self,
        nv12: &[u8],
        stride: usize,
        coded_height: usize,
        at: Duration,
        key: bool,
    ) -> Result<(Vec<u8>, bool), CpuError> {
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let chroma = &nv12[stride * coded_height..];
        for (row, (u, v)) in self
            .u
            .chunks_exact_mut(width / 2)
            .zip(self.v.chunks_exact_mut(width / 2))
            .enumerate()
        {
            let pairs = &chroma[row * stride..row * stride + width];
            for (index, pair) in pairs.as_chunks::<2>().0.iter().enumerate() {
                u[index] = pair[0];
                v[index] = pair[1];
            }
        }
        let picture = Picture {
            size: self.size,
            stride,
            y: &nv12[..stride * height],
            u: &self.u,
            v: &self.v,
        };
        if key {
            self.encoder.force_intra_frame();
        }
        let millis = u64::try_from(at.as_millis()).unwrap_or(u64::MAX);
        let stream = self
            .encoder
            .encode_at(&picture, Timestamp::from_millis(millis))
            .map_err(|error| CpuError::Encode(error.to_string()))?;
        let key = matches!(stream.frame_type(), FrameType::IDR | FrameType::I);
        let stream = stream.to_vec();
        self.sets.hear(Codec::H264, &stream);
        Ok((stream, key))
    }

    /// Encodes NV12 into an MP4 sample, as `meridian-recorder` writes it.
    ///
    /// # Errors
    /// When openh264 fails.
    pub fn encode(
        &mut self,
        nv12: &[u8],
        stride: usize,
        coded_height: usize,
        at: Duration,
        key: bool,
    ) -> Result<Encoded, CpuError> {
        let (stream, key) = self.encode_annex_b(nv12, stride, coded_height, at, key)?;
        Ok(Encoded {
            sample: nal::sample(Codec::H264, &stream),
            key,
        })
    }

    /// The `avcC` record, once the first picture is encoded.
    pub fn config(&self) -> Option<Vec<u8>> {
        self.sets.config(Codec::H264)
    }
}

fn make_bitrate_encoder(bits: u64, rate: u32) -> Result<Encoder, CpuError> {
    let api = load_api()?;
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(8));
    let bps = u32::try_from(bits.clamp(250_000, u64::from(u32::MAX))).unwrap_or(u32::MAX);
    let config = EncoderConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(bps))
        .qp(QpRange::new(12, 42))
        .skip_frames(false)
        .max_frame_rate(FrameRate::from_hz(rate.max(1) as f32))
        .complexity(Complexity::Low)
        .intra_frame_period(IntraFramePeriod::from_num_frames(0))
        .num_threads(u16::try_from(threads).unwrap_or(1))
        .vui(VuiConfig::bt601());
    Encoder::with_api_config(api, config).map_err(|error| CpuError::Encode(error.to_string()))
}

/// Decodes H.264 on the CPU through openh264.
pub struct Openh264Decoder {
    decoder: Decoder,
}

impl Openh264Decoder {
    /// # Errors
    /// When `libopenh264.so.8` cannot be loaded or initialized.
    pub fn new() -> Result<Self, CpuError> {
        let api = load_api()?;
        let decoder = Decoder::with_api_config(api, DecoderConfig::new())
            .map_err(|error| CpuError::Encode(error.to_string()))?;
        Ok(Self { decoder })
    }

    /// Decodes an Annex B H.264 picture and invokes `on_frame` with its 8-bit
    /// 4:2:0 YUV planes when a picture is produced.
    ///
    /// # Errors
    /// When openh264 fails to decode.
    pub fn decode_planes<T, E>(
        &mut self,
        picture: &[u8],
        on_frame: impl FnOnce(&Planes<'_>) -> Result<T, E>,
    ) -> Result<Option<Result<T, E>>, CpuError> {
        let Some(yuv) = self
            .decoder
            .decode(picture)
            .map_err(|error| CpuError::Encode(error.to_string()))?
        else {
            return Ok(None);
        };
        let (width, height) = yuv.dimensions();
        let (y_stride, u_stride, v_stride) = yuv.strides();
        let chroma_w = width.div_ceil(2) as u32;
        let chroma_h = height.div_ceil(2) as u32;
        let planes = Planes {
            luma: Plane {
                samples: yuv.y(),
                stride: y_stride,
                width: width as u32,
                height: height as u32,
            },
            chroma: Some([
                Plane {
                    samples: yuv.u(),
                    stride: u_stride,
                    width: chroma_w,
                    height: chroma_h,
                },
                Plane {
                    samples: yuv.v(),
                    stride: v_stride,
                    width: chroma_w,
                    height: chroma_h,
                },
            ]),
            layout: Chroma::Half,
            depth: 8,
            siting: Siting::Left,
            colour: Colour {
                matrix: 6,
                ..Colour::default()
            },
        };
        Ok(Some(on_frame(&planes)))
    }
}

/// Turns BGRX `size` pixels large into NV12 `coded` large, as the shader
/// does, using nearest-neighbor sampling without blending.
pub fn convert(bgrx: &[u8], size: (u32, u32), place: &Place, coded: (u32, u32), nv12: &mut [u8]) {
    let (width, height) = (coded.0 as usize, coded.1 as usize);
    let colour = |x: u32, y: u32| -> [f64; 3] {
        if x >= place.size[0] || y >= place.size[1] {
            return [0.0; 3];
        }
        let (source_x, source_y) = place.source_of((x, y), size);
        if source_x < 0.0 || source_y < 0.0 {
            return [0.0; 3];
        }
        let (source_x, source_y) = (source_x as u32, source_y as u32);
        if source_x >= size.0 || source_y >= size.1 {
            return [0.0; 3];
        }
        let at = ((source_y * size.0 + source_x) * 4) as usize;
        let channel = |offset: usize| f64::from(bgrx[at + offset]) / 255.0;
        [channel(2), channel(1), channel(0)]
    };
    let luma = |[red, green, blue]: [f64; 3]| 0.2126 * red + 0.7152 * green + 0.0722 * blue;
    let byte = |value: f64| value.round().clamp(0.0, 255.0) as u8;
    let (luma_plane, chroma_plane) = nv12.split_at_mut(width * height);
    for block_y in 0..height / 2 {
        for block_x in 0..width / 2 {
            let mut sum = [0.0; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (x, y) = (block_x * 2 + dx, block_y * 2 + dy);
                let rgb = colour(x as u32, y as u32);
                luma_plane[y * width + x] = byte(16.0 + 219.0 * luma(rgb));
                for (total, value) in sum.iter_mut().zip(rgb) {
                    *total += value / 4.0;
                }
            }
            let y = luma(sum);
            let at = block_y * width + block_x * 2;
            chroma_plane[at] = byte(128.0 + 224.0 * (sum[2] - y) / 1.8556);
            chroma_plane[at + 1] = byte(128.0 + 224.0 * (sum[0] - y) / 1.5748);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        container::VideoCodec,
        live::{LiveEncoderConfig, LiveVideoEncoder, supported_live_encoders},
    };

    #[test]
    fn openh264_decode_planes_handles_resolution_change() {
        if !supported_live_encoders().contains(&VideoCodec::H264) {
            return;
        }
        let mut decoder = Openh264Decoder::new().expect("openh264 opens");
        for (width, height) in [(64u32, 48u32), (96, 64)] {
            let mut encoder = LiveVideoEncoder::open(LiveEncoderConfig {
                codec: VideoCodec::H264,
                width,
                height,
                fps: 30,
                bitrate_bps: 250_000,
            })
            .expect("encoder opens");
            let rgba = vec![140u8; (width as usize) * (height as usize) * 4];
            let packet = encoder
                .encode_rgba(&rgba, (width as usize) * 4, std::time::Duration::ZERO)
                .expect("encode");
            let dims = decoder
                .decode_planes(&packet.data, |planes| {
                    Ok::<_, ()>((planes.luma.width, planes.luma.height, planes.depth))
                })
                .expect("decode_planes")
                .expect("frame produced")
                .expect("callback ok");
            assert_eq!(dims, (width, height, 8));
        }
    }
}
