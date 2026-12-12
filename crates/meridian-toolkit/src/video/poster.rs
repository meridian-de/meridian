use std::{
    path::Path,
    time::{Duration, Instant},
};

use meridian_canvas::Transform;
use meridian_video::{
    container::MediaIndex,
    decode::{DecodeBuffers, Decoder, Fed, cpu::CpuDecoder},
};
use rustix::event::{PollFd, PollFlags, poll};

use super::{VideoError, worker};
use crate::error::ArcError;

/// Maximum time spent waiting for an asynchronous hardware decoder (V4L2 M2M)
/// to produce the first frame during [`extract_poster`].
const POSTER_HARDWARE_DEADLINE: Duration = Duration::from_secs(2);

/// Decoded first frame of a video file, ready for gallery thumbnails or preview images.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PosterFrame {
    pub width: u32,
    pub height: u32,
    pub transform: Transform,
    pub duration: Duration,
    /// Straight `RGBA8` pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

impl PosterFrame {
    /// Encodes the poster frame into upright PNG bytes (applying [`Self::transform`])
    /// suitable for [`crate::fitted_picture_bytes`] or [`crate::picture_bytes`].
    ///
    /// # Errors
    /// When pixel dimensions do not match `rgba` or PNG encoding fails.
    pub fn to_png(&self) -> Result<Vec<u8>, VideoError> {
        let invalid = || VideoError::InvalidDimensions {
            width: self.width,
            height: self.height,
        };
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(invalid)?;
        if self.width == 0 || self.height == 0 || self.rgba.len() < expected {
            return Err(invalid());
        }
        let (out_w, out_h, pixels) = transform_rgba(
            &self.rgba[..expected],
            self.width,
            self.height,
            self.transform,
        );
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, out_w, out_h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|err| VideoError::Png(ArcError::new(err)))?;
        writer
            .write_image_data(&pixels)
            .map_err(|err| VideoError::Png(ArcError::new(err)))?;
        writer
            .finish()
            .map_err(|err| VideoError::Png(ArcError::new(err)))?;
        Ok(out)
    }
}

/// Extracts the first decodable frame of an MP4, MKV, or `WebM` file as RGBA8
/// pixels along with its display [`Transform`] and duration.
///
/// Decodes on the CPU first (`libavcodec` / `openh264` / `libde265` / `libvpx` /
/// `dav1d`), falling back to hardware decode (V4L2 M2M or Vulkan Video) when
/// software decode is unavailable or rejects a profile.
///
/// Performs synchronous disk I/O and decoding; call from a background thread or
/// [`crate::Sender::spawn`].
///
/// # Errors
/// When the file cannot be demuxed or decoded by any available decoder.
pub fn extract_poster(path: impl AsRef<Path>) -> Result<PosterFrame, VideoError> {
    let (index, mut file) =
        MediaIndex::open(path).map_err(|err| VideoError::Media(ArcError::new(err)))?;
    if index.video.samples.is_empty() {
        return Err(VideoError::NoFrames);
    }
    let size = (index.video.width, index.video.height);
    let cpu_err = match CpuDecoder::open(index.video.codec, size) {
        Ok(mut decoder) => match decode_first_poster(&mut decoder, &index, &mut file) {
            Ok(poster) => return Ok(poster),
            Err(err) => err,
        },
        Err(err) => VideoError::Decode(ArcError::new(err)),
    };
    if let Some(poster) = try_hardware_poster(&index, &mut file, size)? {
        return Ok(poster);
    }
    Err(cpu_err)
}

/// Extracts the first decodable frame of an MP4, MKV, or `WebM` file directly as
/// upright PNG bytes and its duration, ready for [`crate::fitted_picture_bytes`].
///
/// Performs synchronous disk I/O and decoding; call from a background thread or
/// [`crate::Sender::spawn`].
///
/// # Errors
/// When the file cannot be demuxed, decoded, or PNG-encoded.
pub fn extract_poster_png(path: impl AsRef<Path>) -> Result<(Vec<u8>, Duration), VideoError> {
    let poster = extract_poster(path)?;
    let duration = poster.duration;
    let png = poster.to_png()?;
    Ok((png, duration))
}

fn try_hardware_poster(
    index: &MediaIndex,
    file: &mut std::fs::File,
    size: (u32, u32),
) -> Result<Option<PosterFrame>, VideoError> {
    let Some(nal_codec) = index.video.codec.as_nal_codec() else {
        return Ok(None);
    };
    let largest = index.video.largest_packet_bytes();
    if let Ok(mut v4l2) = meridian_video::decode::v4l2::V4l2::open(nal_codec, size, largest)
        && let Ok(poster) = decode_first_poster(&mut v4l2, index, file)
    {
        return Ok(Some(poster));
    }
    let mut first_packet = Vec::new();
    index
        .read_video_packet(file, 0, true, &mut first_packet)
        .map_err(|err| VideoError::Media(ArcError::new(err)))?;
    if let Some(mut vulkan) = worker::open_vulkan_decoder(
        nal_codec,
        &first_packet,
        largest,
        meridian_video::video_decode::Output::Rgb,
    ) && let Ok(poster) = decode_first_vulkan_poster(&mut vulkan, index, file)
    {
        return Ok(Some(poster));
    }
    Ok(None)
}

fn decode_first_vulkan_poster(
    decoder: &mut meridian_video::video_decode::VideoDecoder,
    index: &MediaIndex,
    file: &mut std::fs::File,
) -> Result<PosterFrame, VideoError> {
    let slot = probe_vulkan_slot(decoder, index, file)?;
    let planes = decoder.buffers().get(slot).ok_or(VideoError::NoFrames)?;
    let (width, height) = (planes.width, planes.height);
    let invalid = || VideoError::InvalidDimensions { width, height };
    let stride = planes.planes.first().ok_or_else(invalid)?.2 as usize;
    let raw = decoder.read_back_slot(slot).map_err(|err| {
        VideoError::Decode(ArcError::new(meridian_video::decode::DecodeError::Gpu(err)))
    })?;
    let rgba = pack_vulkan_rgba(&raw, width, height, stride)?;
    Ok(PosterFrame {
        width,
        height,
        transform: Transform::from_wire(index.video.orientation.transform_wire())
            .unwrap_or_default(),
        duration: index.duration(),
        rgba,
    })
}

fn probe_vulkan_slot(
    decoder: &mut meridian_video::video_decode::VideoDecoder,
    index: &MediaIndex,
    file: &mut std::fs::File,
) -> Result<usize, VideoError> {
    let mut packet = Vec::new();
    let max_probe = index.video.samples.len().min(16);
    for sample_idx in 0..max_probe {
        let include_sets = sample_idx == 0 || index.video.samples[sample_idx].keyframe;
        index
            .read_video_packet(file, sample_idx, include_sets, &mut packet)
            .map_err(|err| VideoError::Media(ArcError::new(err)))?;
        let _ = decoder
            .feed(sample_idx as u64, &packet)
            .map_err(|err| VideoError::Decode(ArcError::new(err)))?;
        if let Some((slot, _)) = decoder.take() {
            return Ok(slot);
        }
    }
    decoder.flush();
    decoder
        .take()
        .map(|(slot, _)| slot)
        .ok_or(VideoError::NoFrames)
}

fn pack_vulkan_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: usize,
) -> Result<Vec<u8>, VideoError> {
    let invalid = || VideoError::InvalidDimensions { width, height };
    let row_bytes = (width as usize).checked_mul(4).ok_or_else(invalid)?;
    let required_src = stride.checked_mul(height as usize).ok_or_else(invalid)?;
    if stride < row_bytes || raw.len() < required_src {
        return Err(invalid());
    }
    let total_dst = row_bytes.checked_mul(height as usize).ok_or_else(invalid)?;
    let mut rgba = vec![0u8; total_dst];
    for row in 0..(height as usize) {
        let src = &raw[row * stride..row * stride + row_bytes];
        rgba[row * row_bytes..(row + 1) * row_bytes].copy_from_slice(src);
    }
    worker::bgrx_to_rgba_in_place(&mut rgba);
    Ok(rgba)
}

fn poll_decoder_until(decoder: &dyn Decoder, deadline: Instant) -> bool {
    let Some(fd) = decoder.ready_on() else {
        return false;
    };
    let events = decoder.ready_for() | PollFlags::ERR;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let timeout = rustix::time::Timespec {
            tv_sec: i64::try_from(remaining.as_secs()).unwrap_or(0),
            tv_nsec: i64::from(remaining.subsec_nanos()),
        };
        let mut pfd = [PollFd::new(&fd, events)];
        match poll(&mut pfd, Some(&timeout)) {
            Ok(ready) if ready > 0 => return true,
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(err) => {
                tracing::debug!(%err, "polling video decoder failed");
                return false;
            }
        }
    }
    false
}

fn decode_first_poster(
    decoder: &mut dyn Decoder,
    index: &MediaIndex,
    file: &mut std::fs::File,
) -> Result<PosterFrame, VideoError> {
    let deadline = Instant::now() + POSTER_HARDWARE_DEADLINE;
    if let Some(slot) = feed_poster_samples(decoder, index, file, deadline)? {
        return read_poster_slot(decoder, slot, index);
    }
    decoder
        .flush()
        .map_err(|err| VideoError::Decode(ArcError::new(err)))?;
    loop {
        if let Some((slot, _)) = decoder
            .take()
            .map_err(|err| VideoError::Decode(ArcError::new(err)))?
        {
            return read_poster_slot(decoder, slot, index);
        }
        if decoder.ready_on().is_none() {
            return Err(VideoError::NoFrames);
        }
        if Instant::now() >= deadline {
            return Err(VideoError::Timeout);
        }
        poll_decoder_until(decoder, deadline);
    }
}

fn feed_poster_samples(
    decoder: &mut dyn Decoder,
    index: &MediaIndex,
    file: &mut std::fs::File,
    deadline: Instant,
) -> Result<Option<usize>, VideoError> {
    let mut packet = Vec::new();
    let max_probe = index.video.samples.len().min(16);
    let mut sample_idx = 0usize;
    while sample_idx < max_probe {
        let include_sets = sample_idx == 0 || index.video.samples[sample_idx].keyframe;
        index
            .read_video_packet(file, sample_idx, include_sets, &mut packet)
            .map_err(|err| VideoError::Media(ArcError::new(err)))?;
        match decoder
            .feed(sample_idx as u64, &packet)
            .map_err(|err| VideoError::Decode(ArcError::new(err)))?
        {
            Fed::Accepted | Fed::Skipped => sample_idx += 1,
            Fed::Full if !poll_decoder_until(decoder, deadline) => break,
            Fed::Full => {}
        }
        if let Some((slot, _)) = decoder
            .take()
            .map_err(|err| VideoError::Decode(ArcError::new(err)))?
        {
            return Ok(Some(slot));
        }
    }
    Ok(None)
}

fn read_poster_slot(
    decoder: &dyn Decoder,
    slot: usize,
    index: &MediaIndex,
) -> Result<PosterFrame, VideoError> {
    let transform =
        Transform::from_wire(index.video.orientation.transform_wire()).unwrap_or_default();
    let duration = index.duration();
    match decoder.buffers() {
        DecodeBuffers::Shm(buffers) => {
            let shm = buffers.get(slot).ok_or(VideoError::NoFrames)?;
            let total = (shm.stride as usize).saturating_mul(shm.height as usize);
            let mut rgba = vec![0u8; total];
            shm.read_into(&mut rgba)?;
            worker::bgrx_to_rgba_in_place(&mut rgba);
            Ok(PosterFrame {
                width: shm.width,
                height: shm.height,
                transform,
                duration,
                rgba,
            })
        }
        DecodeBuffers::Dmabuf(buffers) => {
            let planes = buffers.get(slot).ok_or(VideoError::NoFrames)?;
            read_dmabuf_poster(planes, transform, duration)
        }
    }
}

fn read_dmabuf_poster(
    planes: &meridian_video::gpu::Planes,
    transform: Transform,
    duration: Duration,
) -> Result<PosterFrame, VideoError> {
    let mut cam_planes = Vec::with_capacity(planes.planes.len());
    for (fd, offset, stride) in &planes.planes {
        cam_planes.push(crate::camera::CameraPlane {
            fd: fd.try_clone()?,
            offset: *offset,
            stride: *stride,
        });
    }
    let color_matrix = if planes.height >= 720 {
        crate::camera::CameraColorMatrix::Bt709
    } else {
        crate::camera::CameraColorMatrix::Bt601
    };
    let frame = crate::camera::CameraFrame {
        width: planes.width,
        height: planes.height,
        pts_ns: 0,
        data: crate::camera::CameraFrameData::Dmabuf {
            fourcc: planes.fourcc,
            modifier: planes.modifier,
            planes: cam_planes,
            color_matrix,
            full_range: false,
        },
        release: None,
    };
    let pixels = frame
        .read_linear_pixels()?
        .ok_or(VideoError::UnsupportedPixelFormat)?;
    let (_, mut rgba) = crate::camera::pixels_to_argb8888_with_color(
        pixels.format,
        planes.width,
        planes.height,
        pixels.stride,
        pixels.color_matrix,
        pixels.full_range,
        &pixels.bytes,
    )
    .ok_or(VideoError::UnsupportedPixelFormat)?;
    worker::bgrx_to_rgba_in_place(&mut rgba);
    Ok(PosterFrame {
        width: planes.width,
        height: planes.height,
        transform,
        duration,
        rgba,
    })
}

fn transform_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    transform: Transform,
) -> (u32, u32, Vec<u8>) {
    if transform == Transform::Normal {
        return (width, height, rgba.to_vec());
    }
    let (sw, sh) = (width as usize, height as usize);
    let (dw, dh) = match transform {
        Transform::Normal | Transform::_180 | Transform::Flipped | Transform::Flipped180 => {
            (sw, sh)
        }
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270 => (sh, sw),
    };
    let mut out = vec![0u8; dw * dh * 4];
    for sy in 0..sh {
        for sx in 0..sw {
            let (dx, dy) = map_pixel(sx, sy, sw, sh, transform);
            let src = (sy * sw + sx) * 4;
            let dst = (dy * dw + dx) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    (dw as u32, dh as u32, out)
}

fn map_pixel(sx: usize, sy: usize, sw: usize, sh: usize, transform: Transform) -> (usize, usize) {
    match transform {
        Transform::Normal => (sx, sy),
        Transform::_90 => (sh - 1 - sy, sx),
        Transform::_180 => (sw - 1 - sx, sh - 1 - sy),
        Transform::_270 => (sy, sw - 1 - sx),
        Transform::Flipped => (sw - 1 - sx, sy),
        Transform::Flipped90 => (sy, sx),
        Transform::Flipped180 => (sx, sh - 1 - sy),
        Transform::Flipped270 => (sh - 1 - sy, sw - 1 - sx),
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn extract_poster_errors_cleanly_on_missing_file() {
        let err = extract_poster("/nonexistent/meridian-video-test.mp4");
        assert!(matches!(err, Err(VideoError::Media(_))));
    }

    #[test]
    fn poster_to_png_applies_transform_and_produces_readable_dimensions() {
        let mut rgba = vec![0u8; 4 * 2 * 4];
        rgba[0..4].copy_from_slice(&[255, 0, 0, 255]);
        let poster = PosterFrame {
            width: 4,
            height: 2,
            transform: Transform::_90,
            duration: Duration::from_secs(5),
            rgba,
        };
        let png_bytes = poster.to_png().expect("png encoded");
        assert_eq!(meridian_picture::dimensions(&png_bytes), Some((2, 4)));
    }

    #[test]
    fn read_poster_slot_reads_linear_dmabuf_nv12() {
        use meridian_video::{
            container::{MediaVideoTrack, VideoCodec},
            decode::DecodeError,
            gpu::Planes,
            mp4::Orientation,
            nal::ParameterSets,
        };
        use rustix::fs::{MemfdFlags, memfd_create};
        use std::{io::Write, os::fd::OwnedFd};

        struct StubDmabufDecoder(Vec<Planes>);
        impl Decoder for StubDmabufDecoder {
            fn ready_on(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
                None
            }
            fn ready_for(&self) -> PollFlags {
                PollFlags::empty()
            }
            fn feed(&mut self, _: u64, _: &[u8]) -> Result<Fed, DecodeError> {
                Ok(Fed::Accepted)
            }
            fn buffers(&self) -> DecodeBuffers<'_> {
                DecodeBuffers::Dmabuf(&self.0)
            }
            fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
                Ok(Some((0, 0)))
            }
            fn give_back(&mut self, _: usize) -> Result<(), DecodeError> {
                Ok(())
            }
            fn flush(&mut self) -> Result<(), DecodeError> {
                Ok(())
            }
        }

        let mut nv12 = vec![126u8; 4 * 2];
        nv12.extend(std::iter::repeat_n(128u8, 4));
        let fd = memfd_create("poster-nv12-test", MemfdFlags::CLOEXEC).expect("memfd");
        let mut file = std::fs::File::from(fd);
        file.write_all(&nv12).expect("write");
        let decoder = StubDmabufDecoder(vec![Planes {
            fourcc: crate::camera::CameraPixelFormat::Nv12.drm_fourcc(),
            modifier: 0,
            width: 4,
            height: 2,
            planes: vec![(OwnedFd::from(file), 0, 4)],
        }]);
        let index = MediaIndex {
            video: MediaVideoTrack {
                codec: VideoCodec::H264,
                width: 4,
                height: 2,
                orientation: Orientation::Normal,
                nal_length_size: 4,
                parameter_sets: ParameterSets::default(),
                parameter_sets_annex_b: Vec::new(),
                duration: Duration::from_secs(3),
                samples: Vec::new(),
            },
            audio: Vec::new(),
        };
        let poster = read_poster_slot(&decoder, 0, &index).expect("dmabuf poster");
        assert_eq!((poster.width, poster.height), (4, 2));
        assert_eq!(poster.duration, Duration::from_secs(3));
        assert_eq!(poster.rgba.len(), 4 * 2 * 4);
        assert_eq!(poster.rgba[3], 0xff);
        assert!((120..=136).contains(&poster.rgba[0]));
    }

    #[test]
    fn poll_decoder_until_waits_past_single_slice_for_async_readiness() {
        use meridian_video::decode::DecodeError;
        use std::{
            io::Write,
            os::{
                fd::{AsFd, BorrowedFd},
                unix::net::UnixStream,
            },
        };

        struct SocketDecoder(UnixStream);
        impl Decoder for SocketDecoder {
            fn ready_on(&self) -> Option<BorrowedFd<'_>> {
                Some(self.0.as_fd())
            }
            fn ready_for(&self) -> PollFlags {
                PollFlags::IN
            }
            fn feed(&mut self, _: u64, _: &[u8]) -> Result<Fed, DecodeError> {
                Ok(Fed::Full)
            }
            fn buffers(&self) -> DecodeBuffers<'_> {
                DecodeBuffers::Dmabuf(&[])
            }
            fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
                Ok(None)
            }
            fn give_back(&mut self, _: usize) -> Result<(), DecodeError> {
                Ok(())
            }
            fn flush(&mut self) -> Result<(), DecodeError> {
                Ok(())
            }
        }

        let (reader, mut writer) = UnixStream::pair().expect("socket pair");
        let decoder = SocketDecoder(reader);
        let signaler = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            writer.write_all(&[1]).expect("signal decoder fd");
        });
        let ready = poll_decoder_until(&decoder, Instant::now() + Duration::from_millis(400));
        signaler.join().expect("signaler");
        assert!(ready);

        let (idle_reader, _idle_writer) = UnixStream::pair().expect("idle socket pair");
        let idle = SocketDecoder(idle_reader);
        assert!(!poll_decoder_until(
            &idle,
            Instant::now() + Duration::from_millis(30)
        ));
    }
}
