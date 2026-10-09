//! H.264 on the CPU through openh264, for GPUs that encode nothing: the
//! system's library, as Cisco builds it, loaded when it is needed.

#![expect(
    unsafe_code,
    reason = "openh264 is loaded from a library of the system's"
)]

use std::time::Duration;

use openh264::{
    OpenH264API, Timestamp,
    encoder::{
        Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, QpRange,
        RateControlMode, UsageType, VuiConfig,
    },
    formats::YUVSource,
};

use crate::{
    Quality,
    nal::{self, Codec, ParameterSets},
    place::Place,
    record::RATE,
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

pub struct Openh264 {
    encoder: Encoder,
    size: (u32, u32),
    sets: ParameterSets,
    u: Vec<u8>,
    v: Vec<u8>,
}

/// An encoded picture as an MP4 sample.
pub struct Encoded {
    pub sample: Vec<u8>,
    pub key: bool,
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
    /// An encoder of pictures `size` large, at most `RATE` a second.
    ///
    /// # Errors
    /// When the library is missing or refuses the size.
    pub fn new(size: (u32, u32), quality: Quality) -> Result<Self, CpuError> {
        // SAFETY: the library is openh264 2.6, whose interface the bindings
        // were made from; Fedora builds it for Cisco to sign, so its hash
        // is none of those the crate knows.
        let api = unsafe { OpenH264API::from_blob_path_unchecked(LIBRARY) }
            .map_err(|error| CpuError::Load(error.to_string()))?;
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
            .max_frame_rate(FrameRate::from_hz(RATE as f32))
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
            sets: ParameterSets::default(),
            u: vec![0; chroma],
            v: vec![0; chroma],
        })
    }

    /// Encodes NV12 in rows `stride` wide, luma then chroma, as the GPU
    /// read it back, starting a picture decoded on its own when `key`.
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
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let chroma = &nv12[stride * coded_height..];
        for (row, (u, v)) in self
            .u
            .chunks_exact_mut(width / 2)
            .zip(self.v.chunks_exact_mut(width / 2))
            .enumerate()
        {
            let pairs = &chroma[row * stride..row * stride + width];
            for (index, pair) in pairs.chunks_exact(2).enumerate() {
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
