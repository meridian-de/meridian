//! Realtime video encoding and decoding for interactive calls (H.264, H.265,
//! VP8, VP9, AV1) with runtime bitrate control and on-demand keyframes.

use std::{collections::VecDeque, time::Duration};

use crate::{
    container::VideoCodec,
    cpu::{self, CpuError, Openh264},
    decode::{DecodeBuffers, DecodeError, Decoder, Fed, cpu::CpuDecoder, v4l2::V4l2},
    vpx::{self, VpxCodec, VpxEncoder, VpxError},
};

/// Maximum realtime frame dimension (4K).
const MAX_LIVE_DIMENSION: u32 = 4096;
/// Default packet buffer size for V4L2 realtime hardware decoders (4 MiB).
const LIVE_V4L2_PACKET_BYTES: usize = 4 << 20;
// Bounds buffered decoded frames drained while retrying Fed::Full (fits a full DPB reorder burst).
const MAX_PENDING_FRAMES: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum LiveCodecError {
    #[error(
        "invalid live video dimensions {0}x{1} (must be even and within 2..={MAX_LIVE_DIMENSION})"
    )]
    InvalidDimensions(u32, u32),
    #[error("codec {0:?} is not supported for realtime encoding")]
    UnsupportedEncoder(VideoCodec),
    #[error(transparent)]
    Openh264(#[from] CpuError),
    #[error(transparent)]
    Vpx(#[from] VpxError),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("input frame buffer is smaller than {0}x{1}")]
    ShortInput(u32, u32),
    #[error("decoder output queue is full; drain with next_frame before feeding more packets")]
    QueueFull,
}

/// Configuration for [`LiveVideoEncoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveEncoderConfig {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
}

/// One encoded realtime video frame.
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    /// Annex B NAL units for H.264/H.265, or raw bitstream for VP8/VP9.
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub pts: Duration,
}

/// One decoded realtime video frame as premultiplied opaque ARGB8888 (BGRX in memory,
/// directly accepted by `FramePusher::push_pixels`).
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pts: Duration,
    pub argb8888: Vec<u8>,
}

/// Lists realtime video codecs with an available encoder on this machine.
#[must_use]
pub fn supported_live_encoders() -> Vec<VideoCodec> {
    let mut out = Vec::new();
    if cpu::available() {
        out.push(VideoCodec::H264);
    }
    if vpx::available() {
        out.push(VideoCodec::Vp8);
        out.push(VideoCodec::Vp9);
    }
    out
}

enum EncoderBackend {
    H264(Box<Openh264>),
    Vpx(VpxEncoder),
}

/// Realtime low-latency video encoder with runtime bitrate control and on-demand
/// keyframe generation (for WebRTC PLI/FIR).
pub struct LiveVideoEncoder {
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
    backend: EncoderBackend,
    force_keyframe: bool,
    frame_index: i64,
    nv12_scratch: Vec<u8>,
}

impl LiveVideoEncoder {
    /// Opens a realtime video encoder for `config`.
    ///
    /// # Errors
    /// When dimensions are invalid or no encoder backend is available for `config.codec`.
    pub fn open(config: LiveEncoderConfig) -> Result<Self, LiveCodecError> {
        let (w, h) = (config.width, config.height);
        if w < 2
            || h < 2
            || w > MAX_LIVE_DIMENSION
            || h > MAX_LIVE_DIMENSION
            || w % 2 != 0
            || h % 2 != 0
        {
            return Err(LiveCodecError::InvalidDimensions(w, h));
        }
        let fps = config.fps.clamp(1, 120);
        let bitrate = config.bitrate_bps.max(32_000);
        let backend = match config.codec {
            VideoCodec::H264 => EncoderBackend::H264(Box::new(Openh264::new_bitrate(
                (w, h),
                u64::from(bitrate),
                fps,
            )?)),
            VideoCodec::Vp8 => {
                EncoderBackend::Vpx(VpxEncoder::new(VpxCodec::Vp8, w, h, fps, bitrate)?)
            }
            VideoCodec::Vp9 => {
                EncoderBackend::Vpx(VpxEncoder::new(VpxCodec::Vp9, w, h, fps, bitrate)?)
            }
            other => return Err(LiveCodecError::UnsupportedEncoder(other)),
        };
        Ok(Self {
            codec: config.codec,
            width: w,
            height: h,
            fps,
            backend,
            force_keyframe: true,
            frame_index: 0,
            nv12_scratch: Vec::new(),
        })
    }

    #[must_use]
    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Updates target bitrate in bits per second for subsequent frames.
    ///
    /// # Errors
    /// When the backend rejects the updated bitrate.
    pub fn set_bitrate(&mut self, bitrate_bps: u32) -> Result<(), LiveCodecError> {
        let bitrate = bitrate_bps.max(32_000);
        match &mut self.backend {
            EncoderBackend::H264(enc) => {
                enc.set_rate(u64::from(bitrate));
                self.force_keyframe = true;
                Ok(())
            }
            EncoderBackend::Vpx(enc) => Ok(enc.set_bitrate(bitrate)?),
        }
    }

    /// Requests that the next encoded frame is an intra/keyframe (for PLI/FIR).
    pub fn request_keyframe(&mut self) {
        self.force_keyframe = true;
    }

    /// Encodes a semi-planar NV12 frame (`Y` plane followed by interleaved `UV` plane).
    ///
    /// # Errors
    /// When the buffer is too small or encoding fails.
    pub fn encode_nv12(
        &mut self,
        nv12: &[u8],
        stride: usize,
        coded_height: usize,
        pts: Duration,
    ) -> Result<EncodedFrame, LiveCodecError> {
        let width = self.width as usize;
        let height = self.height as usize;
        let min_len = stride
            .saturating_mul(coded_height)
            .saturating_add(stride.saturating_mul(height / 2));
        if stride < width || coded_height < height || nv12.len() < min_len {
            return Err(LiveCodecError::ShortInput(self.width, self.height));
        }
        let key = std::mem::take(&mut self.force_keyframe);
        let index = self.frame_index;
        self.frame_index = self.frame_index.saturating_add(1);
        let (data, keyframe) = match &mut self.backend {
            EncoderBackend::H264(enc) => {
                enc.encode_annex_b(nv12, stride, coded_height, pts, key)?
            }
            EncoderBackend::Vpx(enc) => enc.encode_nv12(nv12, stride, coded_height, index, key)?,
        };
        Ok(EncodedFrame {
            data,
            keyframe,
            pts,
        })
    }

    /// Encodes a planar I420 frame (`Y`, `U`, `V` planes).
    ///
    /// # Errors
    /// When any plane is too small or encoding fails.
    pub fn encode_i420(
        &mut self,
        y: &[u8],
        u: &[u8],
        v: &[u8],
        y_stride: usize,
        uv_stride: usize,
        pts: Duration,
    ) -> Result<EncodedFrame, LiveCodecError> {
        let width = self.width as usize;
        let height = self.height as usize;
        let uv_w = width / 2;
        let uv_h = height / 2;
        if y_stride < width
            || uv_stride < uv_w
            || y.len() < y_stride.saturating_mul(height)
            || u.len() < uv_stride.saturating_mul(uv_h)
            || v.len() < uv_stride.saturating_mul(uv_h)
        {
            return Err(LiveCodecError::ShortInput(self.width, self.height));
        }
        let key = std::mem::take(&mut self.force_keyframe);
        let index = self.frame_index;
        self.frame_index = self.frame_index.saturating_add(1);
        match &mut self.backend {
            EncoderBackend::Vpx(enc) => {
                let (data, keyframe) = enc.encode_i420(y, u, v, y_stride, uv_stride, index, key)?;
                Ok(EncodedFrame {
                    data,
                    keyframe,
                    pts,
                })
            }
            EncoderBackend::H264(enc) => {
                pack_i420_to_nv12(
                    y,
                    u,
                    v,
                    width,
                    height,
                    y_stride,
                    uv_stride,
                    &mut self.nv12_scratch,
                );
                let (data, keyframe) =
                    enc.encode_annex_b(&self.nv12_scratch, width, height, pts, key)?;
                Ok(EncodedFrame {
                    data,
                    keyframe,
                    pts,
                })
            }
        }
    }

    /// Encodes a packed RGBA8 (or RGBX8) frame by converting to BT.709 NV12.
    ///
    /// # Errors
    /// When `rgba` is too small or encoding fails.
    pub fn encode_rgba(
        &mut self,
        rgba: &[u8],
        stride: usize,
        pts: Duration,
    ) -> Result<EncodedFrame, LiveCodecError> {
        self.encode_rgbx(rgba, stride, pts, false)
    }

    /// Encodes a packed BGRA8 (or BGRX8) frame by converting to BT.709 NV12.
    ///
    /// # Errors
    /// When `bgra` is too small or encoding fails.
    pub fn encode_bgra(
        &mut self,
        bgra: &[u8],
        stride: usize,
        pts: Duration,
    ) -> Result<EncodedFrame, LiveCodecError> {
        self.encode_rgbx(bgra, stride, pts, true)
    }

    fn encode_rgbx(
        &mut self,
        pixels: &[u8],
        stride: usize,
        pts: Duration,
        bgr_order: bool,
    ) -> Result<EncodedFrame, LiveCodecError> {
        let width = self.width as usize;
        let height = self.height as usize;
        if stride < width * 4 || pixels.len() < stride.saturating_mul(height) {
            return Err(LiveCodecError::ShortInput(self.width, self.height));
        }
        // OpenH264 bitrate encoder tags VUI as BT.601; libvpx tags BT.709.
        let bt709 = self.codec != VideoCodec::H264;
        let mut scratch = std::mem::take(&mut self.nv12_scratch);
        rgbx_to_nv12(
            pixels,
            width,
            height,
            stride,
            bgr_order,
            bt709,
            &mut scratch,
        );
        let result = self.encode_nv12(&scratch, width, height, pts);
        self.nv12_scratch = scratch;
        result
    }

    #[must_use]
    pub fn fps(&self) -> u32 {
        self.fps
    }
}

/// Realtime video decoder outputting ARGB8888 frames ready for `FramePusher::push_pixels`,
/// supporting H.264, H.265, VP8, VP9, and AV1.
pub struct LiveVideoDecoder {
    codec: VideoCodec,
    size: (u32, u32),
    decoder: CpuDecoder,
    pending: VecDeque<DecodedFrame>,
    flushed: bool,
}

impl LiveVideoDecoder {
    /// Opens a CPU realtime decoder for `codec` at `(width, height)` that returns
    /// CPU-mapped ARGB8888 frames. For zero-copy hardware DMABUF decoding, use
    /// [`Self::open_hardware_first`].
    ///
    /// # Errors
    /// When dimensions are invalid or the codec backend is unavailable.
    pub fn open(codec: VideoCodec, width: u32, height: u32) -> Result<Self, LiveCodecError> {
        if width < 2 || height < 2 || width > MAX_LIVE_DIMENSION || height > MAX_LIVE_DIMENSION {
            return Err(LiveCodecError::InvalidDimensions(width, height));
        }
        let decoder = CpuDecoder::open(codec, (width, height))?.with_auto_resize(true);
        Ok(Self {
            codec,
            size: (width, height),
            decoder,
            pending: VecDeque::new(),
            flushed: false,
        })
    }

    /// Opens a hardware-first [`Decoder`] (V4L2 M2M for H.264/H.265 when present,
    /// falling back to [`CpuDecoder`]) for zero-copy DMABUF call pipelines.
    ///
    /// # Errors
    /// When no decoder backend is available.
    pub fn open_hardware_first(
        codec: VideoCodec,
        width: u32,
        height: u32,
    ) -> Result<Box<dyn Decoder>, LiveCodecError> {
        if width < 2 || height < 2 || width > MAX_LIVE_DIMENSION || height > MAX_LIVE_DIMENSION {
            return Err(LiveCodecError::InvalidDimensions(width, height));
        }
        if let Some(nal_codec) = codec.as_nal_codec()
            && let Ok(v4l2) = V4l2::open(nal_codec, (width, height), LIVE_V4L2_PACKET_BYTES)
        {
            return Ok(Box::new(v4l2));
        }
        Ok(Box::new(CpuDecoder::open(codec, (width, height))?))
    }

    #[must_use]
    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Feeds one compressed frame and returns the next decoded ARGB8888 frame if ready.
    /// Automatically reallocates internal buffers if the stream's resolution differs
    /// from the initial size or changes mid-call.
    /// Call [`Self::next_frame`] to drain additional buffered frames if a packet yields more than one.
    ///
    /// # Errors
    /// When decoding fails.
    pub fn decode(
        &mut self,
        pts: Duration,
        packet: &[u8],
    ) -> Result<Option<DecodedFrame>, LiveCodecError> {
        self.flushed = false;
        let pts_us = u64::try_from(pts.as_micros()).unwrap_or(u64::MAX);
        loop {
            match self.decoder.feed(pts_us, packet)? {
                Fed::Accepted | Fed::Skipped => break,
                Fed::Full => {
                    if self.pending.len() >= MAX_PENDING_FRAMES {
                        return Err(LiveCodecError::QueueFull);
                    }
                    let Some(frame) = self.take_from_decoder()? else {
                        return Err(LiveCodecError::QueueFull);
                    };
                    self.pending.push_back(frame);
                }
            }
        }
        self.take_frame()
    }

    /// Takes the next already-decoded frame without feeding new input.
    ///
    /// # Errors
    /// When reading the decoded frame fails.
    pub fn next_frame(&mut self) -> Result<Option<DecodedFrame>, LiveCodecError> {
        self.take_frame()
    }

    /// Flushes the decoder once and drains one buffered frame per call until `Ok(None)`.
    ///
    /// # Errors
    /// When flushing or reading fails.
    pub fn flush(&mut self) -> Result<Option<DecodedFrame>, LiveCodecError> {
        if let Some(frame) = self.pending.pop_front() {
            self.size = (frame.width, frame.height);
            return Ok(Some(frame));
        }
        if !self.flushed {
            self.flushed = true;
            self.decoder.flush()?;
        }
        self.take_frame()
    }

    fn take_frame(&mut self) -> Result<Option<DecodedFrame>, LiveCodecError> {
        let frame = match self.pending.pop_front() {
            Some(frame) => Some(frame),
            None => self.take_from_decoder()?,
        };
        if let Some(decoded) = &frame {
            self.size = (decoded.width, decoded.height);
        }
        Ok(frame)
    }

    fn take_from_decoder(&mut self) -> Result<Option<DecodedFrame>, LiveCodecError> {
        let Some((slot, pts_us)) = self.decoder.take()? else {
            return Ok(None);
        };
        let result = (|| -> Result<Option<DecodedFrame>, LiveCodecError> {
            let DecodeBuffers::Shm(buffers) = self.decoder.buffers() else {
                return Ok(None);
            };
            let shm = &buffers[slot];
            let total = (shm.stride as usize).saturating_mul(shm.height as usize);
            let mut pixels = vec![0u8; total];
            shm.read_into(&mut pixels)?;
            for px in pixels.as_chunks_mut::<4>().0 {
                px[3] = 0xff;
            }
            Ok(Some(DecodedFrame {
                width: shm.width,
                height: shm.height,
                stride: shm.stride,
                pts: Duration::from_micros(pts_us),
                argb8888: pixels,
            }))
        })();
        let give_back_res = self.decoder.give_back(slot);
        let frame = result?;
        give_back_res?;
        Ok(frame)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "planar strides and output scratch buffer"
)]
fn pack_i420_to_nv12(
    y: &[u8],
    u: &[u8],
    v: &[u8],
    width: usize,
    height: usize,
    y_stride: usize,
    uv_stride: usize,
    out: &mut Vec<u8>,
) {
    let y_len = width * height;
    let uv_h = height / 2;
    let uv_w = width / 2;
    out.resize(y_len + width * uv_h, 0);
    for row in 0..height {
        out[row * width..(row + 1) * width]
            .copy_from_slice(&y[row * y_stride..row * y_stride + width]);
    }
    let uv_dst = &mut out[y_len..];
    for row in 0..uv_h {
        let u_row = &u[row * uv_stride..row * uv_stride + uv_w];
        let v_row = &v[row * uv_stride..row * uv_stride + uv_w];
        let dst_row = &mut uv_dst[row * width..(row + 1) * width];
        for col in 0..uv_w {
            dst_row[col * 2] = u_row[col];
            dst_row[col * 2 + 1] = v_row[col];
        }
    }
}

fn rgbx_to_nv12(
    pixels: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    bgr_order: bool,
    bt709: bool,
    out: &mut Vec<u8>,
) {
    let y_len = width * height;
    let uv_h = height / 2;
    out.resize(y_len + width * uv_h, 0);
    let (y_plane, uv_plane) = out.split_at_mut(y_len);
    let (r_idx, b_idx) = if bgr_order { (2, 0) } else { (0, 2) };
    // Limited-range YCbCr coefficients (8-bit fixed-point).
    let (yr, yg, yb, ur, ug, ub, vr, vg, vb) = if bt709 {
        (47, 157, 16, -26, -87, 112, 112, -102, -10)
    } else {
        (66, 129, 25, -38, -74, 112, 112, -94, -18)
    };

    for row in 0..height {
        let src = &pixels[row * stride..row * stride + width * 4];
        let dst_y = &mut y_plane[row * width..(row + 1) * width];
        for (col, y_slot) in dst_y.iter_mut().enumerate().take(width) {
            let p = col * 4;
            let r = i32::from(src[p + r_idx]);
            let g = i32::from(src[p + 1]);
            let b = i32::from(src[p + b_idx]);
            *y_slot = (((yr * r + yg * g + yb * b + 128) >> 8) + 16).clamp(16, 235) as u8;
        }
    }
    for uv_row in 0..uv_h {
        let src0 = &pixels[(uv_row * 2) * stride..(uv_row * 2) * stride + width * 4];
        let src1 = &pixels[(uv_row * 2 + 1) * stride..(uv_row * 2 + 1) * stride + width * 4];
        let dst_uv = &mut uv_plane[uv_row * width..(uv_row + 1) * width];
        for uv_col in 0..(width / 2) {
            let p0 = uv_col * 8;
            let p1 = p0 + 4;
            let r = (i32::from(src0[p0 + r_idx])
                + i32::from(src0[p1 + r_idx])
                + i32::from(src1[p0 + r_idx])
                + i32::from(src1[p1 + r_idx]))
                >> 2;
            let g = (i32::from(src0[p0 + 1])
                + i32::from(src0[p1 + 1])
                + i32::from(src1[p0 + 1])
                + i32::from(src1[p1 + 1]))
                >> 2;
            let b = (i32::from(src0[p0 + b_idx])
                + i32::from(src0[p1 + b_idx])
                + i32::from(src1[p0 + b_idx])
                + i32::from(src1[p1 + b_idx]))
                >> 2;
            let cb = (((ur * r + ug * g + ub * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            let cr = (((vr * r + vg * g + vb * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            dst_uv[uv_col * 2] = cb;
            dst_uv[uv_col * 2 + 1] = cr;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_roundtrip(codec: VideoCodec) {
        if !supported_live_encoders().contains(&codec) {
            return;
        }
        let mut encoder = LiveVideoEncoder::open(LiveEncoderConfig {
            codec,
            width: 64,
            height: 48,
            fps: 30,
            bitrate_bps: 250_000,
        })
        .expect("encoder opens");
        let mut decoder = LiveVideoDecoder::open(codec, 64, 48).expect("decoder opens");

        let mut rgba = vec![0u8; 64 * 48 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[80, 140, 200, 255]);
        }

        let f0 = encoder
            .encode_rgba(&rgba, 64 * 4, Duration::from_millis(0))
            .expect("first frame");
        assert!(f0.keyframe);
        assert_ne!(f0.data, []);

        encoder.set_bitrate(450_000).expect("set_bitrate");
        encoder.request_keyframe();
        let f1 = encoder
            .encode_rgba(&rgba, 64 * 4, Duration::from_millis(33))
            .expect("second frame");
        assert!(f1.keyframe);

        let d0 = decoder.decode(f0.pts, &f0.data).expect("decode 0");
        let d1 = decoder.decode(f1.pts, &f1.data).expect("decode 1");
        let frame = d0.or(d1).expect("at least one decoded frame");
        assert_eq!((frame.width, frame.height), (64, 48));
        assert_eq!(frame.argb8888.len(), 64 * 48 * 4);
    }

    #[test]
    fn live_h264_roundtrip() {
        test_roundtrip(VideoCodec::H264);
    }

    #[test]
    fn live_vp8_roundtrip() {
        test_roundtrip(VideoCodec::Vp8);
    }

    #[test]
    fn live_vp9_roundtrip() {
        test_roundtrip(VideoCodec::Vp9);
    }

    fn test_resolution_adaptation(codec: VideoCodec) {
        if !supported_live_encoders().contains(&codec) {
            return;
        }
        // Start with a mismatched initial size and then switch resolutions mid-stream.
        let mut decoder = LiveVideoDecoder::open(codec, 32, 32).expect("decoder opens");

        for (index, &(width, height)) in [(64u32, 48u32), (96, 64), (48, 32)].iter().enumerate() {
            let mut encoder = LiveVideoEncoder::open(LiveEncoderConfig {
                codec,
                width,
                height,
                fps: 30,
                bitrate_bps: 300_000,
            })
            .expect("encoder opens");
            let rgba = vec![140u8; (width as usize) * (height as usize) * 4];
            let packet = encoder
                .encode_rgba(
                    &rgba,
                    (width as usize) * 4,
                    Duration::from_millis((index as u64) * 33),
                )
                .expect("encode");
            let frame = decoder
                .decode(packet.pts, &packet.data)
                .expect("decode resized frame")
                .or_else(|| decoder.next_frame().expect("next_frame"))
                .expect("decoded frame at new resolution");
            assert_eq!((frame.width, frame.height), (width, height));
            assert_eq!(decoder.size(), (width, height));
            assert_eq!(
                frame.argb8888.len(),
                (width as usize) * (height as usize) * 4
            );
        }
    }

    #[test]
    fn live_decoder_adapts_h264_vp8_and_vp9_resolutions() {
        test_resolution_adaptation(VideoCodec::H264);
        test_resolution_adaptation(VideoCodec::Vp8);
        test_resolution_adaptation(VideoCodec::Vp9);
    }

    #[test]
    fn rejects_odd_or_oversized_dimensions() {
        assert!(matches!(
            LiveVideoEncoder::open(LiveEncoderConfig {
                codec: VideoCodec::Vp8,
                width: 63,
                height: 48,
                fps: 30,
                bitrate_bps: 200_000,
            }),
            Err(LiveCodecError::InvalidDimensions(63, 48))
        ));
    }

    fn prefill_full_slots() -> Option<(LiveVideoDecoder, Vec<EncodedFrame>, usize)> {
        let &codec = supported_live_encoders().first()?;
        let mut encoder = LiveVideoEncoder::open(LiveEncoderConfig {
            codec,
            width: 64,
            height: 48,
            fps: 30,
            bitrate_bps: 250_000,
        })
        .expect("encoder opens");
        let mut decoder = LiveVideoDecoder::open(codec, 64, 48).expect("decoder opens");
        let rgba = vec![120u8; 64 * 48 * 4];
        let packets: Vec<EncodedFrame> = (0u64..8)
            .map(|index| {
                encoder.request_keyframe();
                encoder
                    .encode_rgba(&rgba, 64 * 4, Duration::from_millis(index * 33))
                    .expect("encode frame")
            })
            .collect();

        let mut overflow_idx = None;
        for (index, packet) in packets.iter().enumerate() {
            let pts_us = u64::try_from(packet.pts.as_micros()).unwrap_or(u64::MAX);
            if matches!(
                decoder.decoder.feed(pts_us, &packet.data).expect("prefill"),
                Fed::Full
            ) {
                overflow_idx = Some(index);
                break;
            }
        }
        let overflow_idx = overflow_idx.expect("cpu decoder fills its output slots");
        Some((decoder, packets, overflow_idx))
    }

    #[test]
    fn live_decoder_drains_and_retries_when_cpu_slots_are_full() {
        let Some((mut decoder, packets, overflow_idx)) = prefill_full_slots() else {
            return;
        };
        let overflow_packet = &packets[overflow_idx];

        let mut decoded_pts = Vec::new();
        if let Some(frame) = decoder
            .decode(overflow_packet.pts, &overflow_packet.data)
            .expect("decode retries after draining full slots")
        {
            decoded_pts.push(frame.pts);
        }
        while let Some(frame) = decoder.next_frame().expect("next_frame") {
            decoded_pts.push(frame.pts);
        }
        while let Some(frame) = decoder.flush().expect("flush") {
            decoded_pts.push(frame.pts);
        }

        let expected_pts: Vec<Duration> = packets[..=overflow_idx].iter().map(|p| p.pts).collect();
        assert_eq!(
            decoded_pts, expected_pts,
            "LiveVideoDecoder::decode must not drop packets when CpuDecoder returns Fed::Full"
        );
    }

    #[test]
    fn live_decoder_returns_queue_full_when_pending_cap_reached() {
        let Some((mut decoder, packets, overflow_idx)) = prefill_full_slots() else {
            return;
        };
        for i in 0..MAX_PENDING_FRAMES {
            decoder.pending.push_back(DecodedFrame {
                width: 64,
                height: 48,
                stride: 64 * 4,
                pts: Duration::from_millis(i as u64),
                argb8888: Vec::new(),
            });
        }
        let packet = &packets[overflow_idx];
        assert!(matches!(
            decoder.decode(packet.pts, &packet.data),
            Err(LiveCodecError::QueueFull)
        ));
        assert!(decoder.next_frame().expect("drain one pending").is_some());
        assert!(decoder.decode(packet.pts, &packet.data).is_ok());
    }
}
