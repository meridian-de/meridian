//! Decoding H.264 (openh264) and H.265 (libde265) on the CPU into
//! shared-memory XRGB8888 buffers, for clients without hardware decode or
//! linear dmabuf support.

#![expect(unsafe_code, reason = "memfd buffers are mapped with mmap")]

use std::{
    collections::VecDeque,
    io,
    os::fd::{AsRawFd, OwnedFd},
    ptr,
};

use rustix::{
    event::PollFlags,
    fs::{MemfdFlags, ftruncate, memfd_create},
};

use crate::{
    avcodec::{AvcodecH264, SendStatus},
    cpu::Openh264Decoder,
    dav1d::{Dav1d, Dav1dError},
    de265::De265,
    nal::{self, Codec},
    planes::{Chroma, Colour, Plane, Planes},
    vpx::{VpxCodec, VpxDecoder},
};

use super::{DecodeBuffers, DecodeError, Decoder, Fed, ShmBuffer, VideoCodec};

const BUFFERS: usize = 4;
/// Maximum video side allocated for CPU shm buffers (16K), bounding per-slot
/// memory before `memfd_create` / `mmap`.
const MAX_FRAME_DIM: u32 = 16_384;
/// Maximum bytes per decoded shm buffer (256 MiB).
const MAX_SHM_BYTES: usize = 256 << 20;

struct Mapped {
    at: *mut u8,
    length: usize,
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: mapped with `self.length` in `allocate_shm_buffers`.
        unsafe { libc::munmap(self.at.cast(), self.length) };
    }
}

enum Backend {
    H264Avcodec(AvcodecH264),
    H264Openh264(Box<Openh264Decoder>),
    H265(De265),
    Av1(Dav1d),
    Vpx(VpxDecoder),
}

struct SlotPool {
    device: &'static str,
    size: (u32, u32),
    auto_resize: bool,
    buffers: Vec<ShmBuffer>,
    mapped: Vec<Mapped>,
    free: Vec<usize>,
    done: VecDeque<(usize, u64)>,
}

impl SlotPool {
    fn new(size: (u32, u32), device: &'static str) -> Result<Self, DecodeError> {
        let (buffers, mapped) = allocate_shm_buffers(size, device)?;
        Ok(Self {
            device,
            size,
            auto_resize: false,
            buffers,
            mapped,
            free: (0..BUFFERS).rev().collect(),
            done: VecDeque::new(),
        })
    }

    fn write_planes(&mut self, planes: &Planes<'_>, pts: u64) -> Result<bool, DecodeError> {
        let actual = (planes.luma.width, planes.luma.height);
        if actual != self.size {
            if !self.auto_resize {
                return Err(DecodeError::SizeChanged);
            }
            let (buffers, mapped) = allocate_shm_buffers(actual, self.device)?;
            self.size = actual;
            self.buffers = buffers;
            self.mapped = mapped;
            self.free = (0..BUFFERS).rev().collect();
            self.done.clear();
        }
        let Some(index) = self.free.last().copied() else {
            return Ok(false);
        };
        let mapped = &self.mapped[index];
        // SAFETY: buffer is in `self.free`, so the caller is not reading it,
        // and the mapping covers `mapped.length` bytes.
        let target = unsafe { std::slice::from_raw_parts_mut(mapped.at, mapped.length) };
        yuv_planes_to_bgrx(planes, target, self.size)?;
        self.free.pop();
        self.done.push_back((index, pts));
        Ok(true)
    }
}

pub struct CpuDecoder {
    backend: Backend,
    slots: SlotPool,
}

impl CpuDecoder {
    /// Creates an openh264 CPU decoder outputting `size` XRGB8888 shared-memory
    /// buffers.
    ///
    /// # Errors
    /// When openh264 or shared-memory allocation fails.
    pub fn new(size: (u32, u32)) -> Result<Self, DecodeError> {
        Self::open(Codec::H264, size)
    }

    /// Creates a CPU decoder for `codec` (native `libavcodec` H.264 falling back to
    /// openh264 for H.264, libde265 for H.265, dav1d for AV1, libvpx for VP8/VP9)
    /// outputting `size` XRGB8888 shared-memory buffers.
    ///
    /// # Errors
    /// When the CPU library or shared-memory allocation fails.
    pub fn open(codec: impl Into<VideoCodec>, size: (u32, u32)) -> Result<Self, DecodeError> {
        let (backend, device) = match codec.into() {
            VideoCodec::H264 => match AvcodecH264::new() {
                Ok(dec) => (Backend::H264Avcodec(dec), "libavcodec"),
                Err(_) => (
                    Backend::H264Openh264(Box::new(Openh264Decoder::new()?)),
                    "openh264",
                ),
            },
            VideoCodec::H265 => (Backend::H265(De265::new()?), "libde265"),
            VideoCodec::Av1 => (
                Backend::Av1(Dav1d::with_limit(
                    4,
                    u32::try_from(MAX_SHM_BYTES / 4).unwrap_or(u32::MAX),
                )?),
                "dav1d",
            ),
            VideoCodec::Vp8 => (Backend::Vpx(VpxDecoder::new(VpxCodec::Vp8)?), "libvpx"),
            VideoCodec::Vp9 => (Backend::Vpx(VpxDecoder::new(VpxCodec::Vp9)?), "libvpx"),
        };
        let slots = SlotPool::new(size, device)?;
        Ok(Self { backend, slots })
    }

    /// Reallocates internal shared-memory buffers automatically when a decoded
    /// frame's dimensions differ from the initial or previous size, instead of
    /// returning [`DecodeError::SizeChanged`].
    #[must_use]
    pub fn with_auto_resize(mut self, enabled: bool) -> Self {
        self.slots.auto_resize = enabled;
        self
    }

    fn drain_avcodec(&mut self, fallback_pts: u64) -> Result<bool, DecodeError> {
        let Backend::H264Avcodec(decoder) = &mut self.backend else {
            return Ok(false);
        };
        let fallback_i64 = i64::try_from(fallback_pts).unwrap_or(i64::MAX);
        let mut produced = false;
        while !self.slots.free.is_empty() {
            let slots = &mut self.slots;
            let Some(wrote) = decoder.receive_frame(fallback_i64, |planes, out_pts| {
                let out_number = u64::try_from(out_pts).unwrap_or(fallback_pts);
                slots.write_planes(planes, out_number)
            })?
            else {
                break;
            };
            if wrote? {
                produced = true;
            }
        }
        Ok(produced)
    }

    fn drain_de265(&mut self) -> Result<bool, DecodeError> {
        let Backend::H265(decoder) = &mut self.backend else {
            return Ok(false);
        };
        let mut produced = false;
        while !self.slots.free.is_empty() {
            let Some(picture) = decoder.picture()? else {
                break;
            };
            let planes = picture.planes();
            let pts = u64::try_from(picture.pts()).unwrap_or(0);
            if self.slots.write_planes(&planes, pts)? {
                produced = true;
            }
        }
        Ok(produced)
    }
}

fn allocate_shm_buffers(
    size: (u32, u32),
    device: &'static str,
) -> Result<(Vec<ShmBuffer>, Vec<Mapped>), DecodeError> {
    if size.0 == 0 || size.1 == 0 || size.0 > MAX_FRAME_DIM || size.1 > MAX_FRAME_DIM {
        return Err(DecodeError::TooLarge(
            (size.0 as usize).saturating_mul(size.1 as usize),
            (MAX_FRAME_DIM as usize) * (MAX_FRAME_DIM as usize),
        ));
    }
    let stride = size
        .0
        .checked_mul(4)
        .ok_or(DecodeError::TooLarge(usize::MAX, MAX_SHM_BYTES))?;
    let length = (stride as usize)
        .checked_mul(size.1 as usize)
        .filter(|&len| len <= MAX_SHM_BYTES)
        .ok_or(DecodeError::TooLarge(usize::MAX, MAX_SHM_BYTES))?;
    let mut buffers = Vec::with_capacity(BUFFERS);
    let mut mapped = Vec::with_capacity(BUFFERS);
    for _ in 0..BUFFERS {
        let fd: OwnedFd = memfd_create("meridian-video-cpu", MemfdFlags::CLOEXEC)
            .map_err(|error| failed(device, "creating a shared buffer", io::Error::from(error)))?;
        ftruncate(&fd, length as u64)
            .map_err(|error| failed(device, "sizing a shared buffer", io::Error::from(error)))?;
        // SAFETY: mapping the freshly truncated memfd for `length` bytes.
        let at = unsafe {
            libc::mmap(
                ptr::null_mut(),
                length,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if at == libc::MAP_FAILED {
            return Err(failed(
                device,
                "mapping a shared buffer",
                io::Error::last_os_error(),
            ));
        }
        mapped.push(Mapped {
            at: at.cast(),
            length,
        });
        buffers.push(ShmBuffer {
            fd,
            width: size.0,
            height: size.1,
            stride,
        });
    }
    Ok((buffers, mapped))
}

fn failed(device: &'static str, what: &'static str, error: io::Error) -> DecodeError {
    DecodeError::Device {
        what,
        device: device.to_owned(),
        error,
    }
}

fn sample_u8(plane: &Plane<'_>, row: usize, col: usize, shift: u8) -> i32 {
    if shift == 0 {
        i32::from(plane.samples[row * plane.stride + col])
    } else {
        let at = row * plane.stride + col * 2;
        let sample = u16::from_le_bytes([plane.samples[at], plane.samples[at + 1]]);
        i32::from((sample >> shift).min(255))
    }
}

struct YuvCoefficients {
    luma_offset: i32,
    luma_scale: i32,
    red_from_v: i32,
    green_from_u: i32,
    green_from_v: i32,
    blue_from_u: i32,
}

fn yuv_coefficients(colour: Colour) -> YuvCoefficients {
    let (luma_offset, luma_scale) = if colour.full_range {
        (0, 256)
    } else {
        (16, 298)
    };
    let bt709 = colour.matrix == 1 || colour.matrix == 2;
    let (red_from_v, green_from_u, green_from_v, blue_from_u) = match (bt709, colour.full_range) {
        (true, false) => (459, 55, 136, 541),
        (true, true) => (403, 48, 120, 475),
        (false, false) => (409, 100, 208, 516),
        (false, true) => (359, 88, 183, 454),
    };
    YuvCoefficients {
        luma_offset,
        luma_scale,
        red_from_v,
        green_from_u,
        green_from_v,
        blue_from_u,
    }
}

fn validate_plane_bounds(
    plane: &Plane<'_>,
    rows: usize,
    cols: usize,
    bytes_per_sample: usize,
) -> Result<(), DecodeError> {
    if rows == 0 || cols == 0 {
        return Ok(());
    }
    let row_bytes = cols
        .checked_mul(bytes_per_sample)
        .ok_or(DecodeError::SizeChanged)?;
    let last_end = (rows - 1)
        .checked_mul(plane.stride)
        .and_then(|off| off.checked_add(row_bytes))
        .ok_or(DecodeError::SizeChanged)?;
    if last_end > plane.samples.len() {
        return Err(DecodeError::SizeChanged);
    }
    Ok(())
}

fn yuv_planes_to_bgrx(
    planes: &Planes<'_>,
    target: &mut [u8],
    expected: (u32, u32),
) -> Result<(), DecodeError> {
    let actual = (planes.luma.width, planes.luma.height);
    if actual != expected || !(8..=16).contains(&planes.depth) {
        return Err(DecodeError::SizeChanged);
    }
    let width = actual.0 as usize;
    let height = actual.1 as usize;
    let required_dst = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(4))
        .ok_or(DecodeError::SizeChanged)?;
    if target.len() < required_dst {
        return Err(DecodeError::SizeChanged);
    }
    let shift = planes.depth.saturating_sub(8);
    let bytes_per_sample = if shift == 0 { 1 } else { 2 };
    let (sub_x, sub_y) = match planes.layout {
        Chroma::Half => (1usize, 1usize),
        Chroma::HalfWidth => (1, 0),
        Chroma::Full | Chroma::Mono => (0, 0),
    };
    validate_plane_bounds(&planes.luma, height, width, bytes_per_sample)?;
    if let Some([u, v]) = &planes.chroma {
        let chroma_rows = ((height.saturating_sub(1)) >> sub_y) + 1;
        let chroma_cols = ((width.saturating_sub(1)) >> sub_x) + 1;
        validate_plane_bounds(u, chroma_rows, chroma_cols, bytes_per_sample)?;
        validate_plane_bounds(v, chroma_rows, chroma_cols, bytes_per_sample)?;
    }
    let coeff = yuv_coefficients(planes.colour);
    for row in 0..height {
        let dst_row = &mut target[row * width * 4..(row + 1) * width * 4];
        let chroma_row = row >> sub_y;
        for col in 0..width {
            let luma = sample_u8(&planes.luma, row, col, shift) - coeff.luma_offset;
            let (cb, cr) = if let Some([u, v]) = &planes.chroma {
                let chroma_col = col >> sub_x;
                (
                    sample_u8(u, chroma_row, chroma_col, shift) - 128,
                    sample_u8(v, chroma_row, chroma_col, shift) - 128,
                )
            } else {
                (0, 0)
            };
            let base = coeff.luma_scale * luma + 128;
            let red = ((base + coeff.red_from_v * cr) >> 8).clamp(0, 255) as u8;
            let green = ((base - coeff.green_from_u * cb - coeff.green_from_v * cr) >> 8)
                .clamp(0, 255) as u8;
            let blue = ((base + coeff.blue_from_u * cb) >> 8).clamp(0, 255) as u8;
            let at = col * 4;
            dst_row[at] = blue;
            dst_row[at + 1] = green;
            dst_row[at + 2] = red;
            dst_row[at + 3] = 0xff;
        }
    }
    Ok(())
}

impl Decoder for CpuDecoder {
    fn ready_on(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        None
    }

    fn ready_for(&self) -> PollFlags {
        PollFlags::empty()
    }

    fn feed(&mut self, number: u64, picture: &[u8]) -> Result<Fed, DecodeError> {
        match &mut self.backend {
            Backend::H264Avcodec(_) => {
                self.drain_avcodec(number)?;
                if self.slots.free.is_empty() {
                    return Ok(Fed::Full);
                }
                let pts = i64::try_from(number).unwrap_or(i64::MAX);
                let status = {
                    let Backend::H264Avcodec(decoder) = &mut self.backend else {
                        unreachable!();
                    };
                    decoder.send_packet(pts, picture)?
                };
                match status {
                    SendStatus::Full => {
                        self.drain_avcodec(number)?;
                        if self.slots.free.is_empty() {
                            return Ok(Fed::Full);
                        }
                        let Backend::H264Avcodec(decoder) = &mut self.backend else {
                            unreachable!();
                        };
                        match decoder.send_packet(pts, picture)? {
                            SendStatus::Full => return Ok(Fed::Full),
                            SendStatus::Accepted => {}
                        }
                    }
                    SendStatus::Accepted => {}
                }
                self.drain_avcodec(number)?;
                Ok(Fed::Accepted)
            }
            Backend::H264Openh264(decoder) => {
                if self.slots.free.is_empty() {
                    return Ok(Fed::Full);
                }
                match decoder
                    .decode_planes(picture, |planes| self.slots.write_planes(planes, number))?
                {
                    Some(Ok(true)) => Ok(Fed::Accepted),
                    Some(Ok(false)) => Ok(Fed::Full),
                    Some(Err(error)) => Err(error),
                    None => Ok(Fed::Skipped),
                }
            }
            Backend::H265(decoder) => {
                if self.slots.free.is_empty() {
                    return Ok(Fed::Full);
                }
                let pts = i64::try_from(number).unwrap_or(i64::MAX);
                for unit in nal::units(picture) {
                    decoder.push_pts(unit, pts)?;
                }
                self.drain_de265()?;
                Ok(Fed::Accepted)
            }
            Backend::Av1(decoder) => {
                if self.slots.free.is_empty() {
                    return Ok(Fed::Full);
                }
                match decoder.decode(picture) {
                    Ok(frame) => {
                        self.slots.write_planes(&frame.planes(), number)?;
                        Ok(Fed::Accepted)
                    }
                    Err(Dav1dError::NoPicture) => Ok(Fed::Skipped),
                    Err(err) => Err(DecodeError::Dav1d(err)),
                }
            }
            Backend::Vpx(decoder) => {
                if self.slots.free.is_empty() {
                    return Ok(Fed::Full);
                }
                let mut produced = false;
                let mut write_err: Option<DecodeError> = None;
                let slots = &mut self.slots;
                decoder.decode_each(picture, |planes| {
                    if write_err.is_some() {
                        return Ok(());
                    }
                    match slots.write_planes(planes, number) {
                        Ok(true) => produced = true,
                        Ok(false) => {}
                        Err(err) => write_err = Some(err),
                    }
                    Ok(())
                })?;
                if let Some(err) = write_err {
                    return Err(err);
                }
                Ok(if produced {
                    Fed::Accepted
                } else {
                    Fed::Skipped
                })
            }
        }
    }

    fn buffers(&self) -> DecodeBuffers<'_> {
        DecodeBuffers::Shm(&self.slots.buffers)
    }

    fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
        if self.slots.done.is_empty() {
            self.drain_avcodec(0)?;
            self.drain_de265()?;
        }
        Ok(self.slots.done.pop_front())
    }

    fn give_back(&mut self, buffer: usize) -> Result<(), DecodeError> {
        if buffer < self.slots.mapped.len()
            && !self.slots.free.contains(&buffer)
            && !self.slots.done.iter().any(|(slot, _)| *slot == buffer)
        {
            self.slots.free.push(buffer);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        match &mut self.backend {
            Backend::H264Avcodec(decoder) => {
                decoder.send_eof()?;
                self.drain_avcodec(0)?;
            }
            Backend::H265(decoder) => {
                decoder.flush()?;
                self.drain_de265()?;
            }
            Backend::H264Openh264(_) | Backend::Av1(_) | Backend::Vpx(_) => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuv_planes_convert_neutral_grey_to_opaque_bgrx() {
        let y = [128u8; 4];
        let u = [128u8; 1];
        let v = [128u8; 1];
        let planes = Planes {
            luma: Plane {
                samples: &y,
                stride: 2,
                width: 2,
                height: 2,
            },
            chroma: Some([
                Plane {
                    samples: &u,
                    stride: 1,
                    width: 1,
                    height: 1,
                },
                Plane {
                    samples: &v,
                    stride: 1,
                    width: 1,
                    height: 1,
                },
            ]),
            layout: Chroma::Half,
            depth: 8,
            siting: crate::planes::Siting::Left,
            colour: Colour::default(),
        };
        let mut target = vec![0u8; 2 * 2 * 4];
        yuv_planes_to_bgrx(&planes, &mut target, (2, 2)).expect("matching size converts");
        for pixel in target.chunks_exact(4) {
            assert_eq!(pixel[3], 0xff);
            assert_eq!(pixel[0], pixel[1]);
            assert_eq!(pixel[1], pixel[2]);
            assert!((126..=134).contains(&pixel[0]), "got {pixel:?}");
        }
    }

    #[test]
    fn yuv_planes_reject_size_mismatch() {
        let y = [128u8; 4];
        let planes = Planes {
            luma: Plane {
                samples: &y,
                stride: 2,
                width: 2,
                height: 2,
            },
            chroma: None,
            layout: Chroma::Mono,
            depth: 8,
            siting: crate::planes::Siting::Left,
            colour: Colour::default(),
        };
        let mut target = vec![0u8; 4 * 4 * 4];
        let err = yuv_planes_to_bgrx(&planes, &mut target, (4, 4));
        assert!(matches!(err, Err(DecodeError::SizeChanged)));
    }

    #[test]
    fn cpu_decoder_rejects_oversized_dimensions_and_invalid_plane_bounds() {
        assert!(matches!(
            allocate_shm_buffers((0, 100), "test"),
            Err(DecodeError::TooLarge(..))
        ));
        assert!(matches!(
            allocate_shm_buffers((MAX_FRAME_DIM + 1, 100), "test"),
            Err(DecodeError::TooLarge(..))
        ));

        let short_y = [128u8; 2];
        let planes = Planes {
            luma: Plane {
                samples: &short_y,
                stride: 2,
                width: 2,
                height: 2,
            },
            chroma: None,
            layout: Chroma::Mono,
            depth: 8,
            siting: crate::planes::Siting::Left,
            colour: Colour::default(),
        };
        let mut target = vec![0u8; 2 * 2 * 4];
        assert!(matches!(
            yuv_planes_to_bgrx(&planes, &mut target, (2, 2)),
            Err(DecodeError::SizeChanged)
        ));

        let mut high_depth = planes;
        high_depth.depth = 24;
        assert!(matches!(
            yuv_planes_to_bgrx(&high_depth, &mut target, (2, 2)),
            Err(DecodeError::SizeChanged)
        ));
    }
}
