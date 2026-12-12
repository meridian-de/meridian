//! Runtime-loaded `libavcodec`: a software H.264 decoder for High-profile,
//! B-frame, 8x8dct, and scaling-list streams that `OpenH264` cannot decode
//! (`video` feature), and audio decoders for codecs no other backend in the
//! build handles (`audio` feature).
//!
//! Only `libavcodec`'s native decoders are selected by name, so distributions
//! shipping `libavcodec-free` without one cleanly fall back to the next backend.

#![expect(
    unsafe_code,
    reason = "libavcodec is loaded dynamically through its C ABI via libloading"
)]

#[cfg(feature = "audio")]
mod audio;

#[cfg(feature = "audio")]
pub(crate) use audio::AvcodecAudio;

use std::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    ptr,
    sync::OnceLock,
};

#[cfg(feature = "video")]
use crate::planes::{Chroma, Colour, Plane, Planes, Siting};

const LIBRARIES: [&str; 6] = [
    "libavcodec.so.63",
    "libavcodec.so.62",
    "libavcodec.so.61",
    "libavcodec.so.60",
    "libavcodec.so.59",
    "libavcodec.so.58",
];

#[cfg(feature = "video")]
const MAX_DIMENSION: u32 = 16_384;
/// Maximum input packet size accepted by `av_new_packet` (64 MiB).
const MAX_PACKET_BYTES: usize = 64 << 20;
const AV_NOPTS_VALUE: i64 = i64::MIN;
const AVERROR_EOF: c_int =
    -((b'E' as c_int) | ((b'O' as c_int) << 8) | ((b'F' as c_int) << 16) | ((b' ' as c_int) << 24));

#[derive(Debug, Clone, thiserror::Error)]
pub enum AvcodecError {
    #[error("libavcodec is unavailable: {0}")]
    Unavailable(String),
    #[error("libavcodec {what} failed (code {code})")]
    Call { what: &'static str, code: c_int },
    #[error("unsupported decoded pixel or sample format ({0}) or invalid dimensions")]
    UnsupportedFrame(c_int),
}

#[repr(C)]
struct AvPacketHead {
    buf: *mut c_void,
    pts: i64,
    dts: i64,
    data: *mut u8,
    size: c_int,
}

/// Outcome of submitting one packet to [`AvcodecH264::send_packet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendStatus {
    /// The decoder accepted the packet.
    Accepted,
    /// The decoder's internal output queue is full; drain with [`AvcodecH264::receive_frame`]
    /// and resubmit the same packet.
    Full,
}

#[repr(C)]
struct AvFrameHeadV60 {
    data: [*mut u8; 8],
    linesize: [c_int; 8],
    extended_data: *mut *mut u8,
    width: c_int,
    height: c_int,
    nb_samples: c_int,
    format: c_int,
    pict_type: c_int,
    sample_aspect_ratio: [c_int; 2],
    pts: i64,
}

#[repr(C)]
struct AvFrameHeadV59 {
    data: [*mut u8; 8],
    linesize: [c_int; 8],
    extended_data: *mut *mut u8,
    width: c_int,
    height: c_int,
    nb_samples: c_int,
    format: c_int,
    key_frame: c_int,
    pict_type: c_int,
    sample_aspect_ratio: [c_int; 2],
    pts: i64,
}

#[cfg(feature = "video")]
struct PixFmts {
    yuv420p: c_int,
    yuvj420p: c_int,
    yuv420p10le: c_int,
    yuv422p: c_int,
    yuvj422p: c_int,
    yuv444p: c_int,
    yuvj444p: c_int,
    gray8: c_int,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameLayout {
    V59,
    V60,
}

fn frame_layout_for_abi(
    avcodec_major: u32,
    avutil_major: u32,
) -> Result<FrameLayout, AvcodecError> {
    if !(58..=63).contains(&avcodec_major) {
        return Err(AvcodecError::Unavailable(format!(
            "unsupported libavcodec ABI major {avcodec_major}"
        )));
    }
    match avutil_major {
        56..=59 => Ok(FrameLayout::V59),
        60..=61 => Ok(FrameLayout::V60),
        _ => Err(AvcodecError::Unavailable(format!(
            "unsupported libavutil ABI major {avutil_major}"
        ))),
    }
}

struct Api {
    _lib: libloading::Library,
    frame_layout: FrameLayout,
    #[cfg(feature = "video")]
    pix: PixFmts,
    #[cfg(feature = "audio")]
    audio: Result<audio::AudioApi, AvcodecError>,
    find_decoder_by_name: unsafe extern "C" fn(*const c_char) -> *const c_void,
    alloc_context3: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    open2: unsafe extern "C" fn(*mut c_void, *const c_void, *mut *mut c_void) -> c_int,
    send_packet: unsafe extern "C" fn(*mut c_void, *const AvPacketHead) -> c_int,
    receive_frame: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    flush_buffers: unsafe extern "C" fn(*mut c_void),
    free_context: unsafe extern "C" fn(*mut *mut c_void),
    packet_alloc: unsafe extern "C" fn() -> *mut AvPacketHead,
    new_packet: unsafe extern "C" fn(*mut AvPacketHead, c_int) -> c_int,
    packet_unref: unsafe extern "C" fn(*mut AvPacketHead),
    packet_free: unsafe extern "C" fn(*mut *mut AvPacketHead),
    frame_alloc: unsafe extern "C" fn() -> *mut c_void,
    frame_unref: unsafe extern "C" fn(*mut c_void),
    frame_free: unsafe extern "C" fn(*mut *mut c_void),
}

// SAFETY: `Api` holds function pointers resolved from a process-lifetime shared library.
unsafe impl Send for Api {}
// SAFETY: all resolved C entry points are safe to invoke concurrently on independent contexts.
unsafe impl Sync for Api {}

impl Api {
    #[cfg(feature = "video")]
    fn has_decoder(&self, name: &CStr) -> bool {
        // SAFETY: `name` is a valid NUL-terminated C string.
        !unsafe { (self.find_decoder_by_name)(name.as_ptr()) }.is_null()
    }
}

static API: OnceLock<Result<Api, AvcodecError>> = OnceLock::new();

fn load_symbol<T: Copy>(lib: &libloading::Library, name: &[u8]) -> Result<T, AvcodecError> {
    // SAFETY: caller provides the exact C function pointer signature for `name`.
    let sym =
        unsafe { lib.get::<T>(name) }.map_err(|err| AvcodecError::Unavailable(err.to_string()))?;
    Ok(*sym)
}

#[cfg(feature = "video")]
fn resolve_pix_fmts(lib: &libloading::Library) -> Result<PixFmts, AvcodecError> {
    let get_pix_fmt: unsafe extern "C" fn(*const c_char) -> c_int =
        load_symbol(lib, b"av_get_pix_fmt\0")?;
    let pix_id = |fmt: &CStr| -> c_int {
        // SAFETY: static NUL-terminated ASCII name.
        unsafe { get_pix_fmt(fmt.as_ptr()) }
    };
    Ok(PixFmts {
        yuv420p: pix_id(c"yuv420p"),
        yuvj420p: pix_id(c"yuvj420p"),
        yuv420p10le: pix_id(c"yuv420p10le"),
        yuv422p: pix_id(c"yuv422p"),
        yuvj422p: pix_id(c"yuvj422p"),
        yuv444p: pix_id(c"yuv444p"),
        yuvj444p: pix_id(c"yuvj444p"),
        gray8: pix_id(c"gray"),
    })
}

fn try_load_library(name: &str) -> Result<Api, AvcodecError> {
    // SAFETY: loading a standard system shared library by soname.
    let lib = unsafe { libloading::Library::new(name) }
        .map_err(|err| AvcodecError::Unavailable(err.to_string()))?;
    let avcodec_version: unsafe extern "C" fn() -> c_uint =
        load_symbol(&lib, b"avcodec_version\0")?;
    let avutil_version: unsafe extern "C" fn() -> c_uint = load_symbol(&lib, b"avutil_version\0")?;
    // SAFETY: pure version queries.
    let (avcodec_major, avutil_major) =
        unsafe { (avcodec_version() >> 16, avutil_version() >> 16) };
    let frame_layout = frame_layout_for_abi(avcodec_major, avutil_major)?;
    Ok(Api {
        frame_layout,
        #[cfg(feature = "video")]
        pix: resolve_pix_fmts(&lib)?,
        #[cfg(feature = "audio")]
        audio: audio::AudioApi::load(&lib),
        find_decoder_by_name: load_symbol(&lib, b"avcodec_find_decoder_by_name\0")?,
        alloc_context3: load_symbol(&lib, b"avcodec_alloc_context3\0")?,
        open2: load_symbol(&lib, b"avcodec_open2\0")?,
        send_packet: load_symbol(&lib, b"avcodec_send_packet\0")?,
        receive_frame: load_symbol(&lib, b"avcodec_receive_frame\0")?,
        flush_buffers: load_symbol(&lib, b"avcodec_flush_buffers\0")?,
        free_context: load_symbol(&lib, b"avcodec_free_context\0")?,
        packet_alloc: load_symbol(&lib, b"av_packet_alloc\0")?,
        new_packet: load_symbol(&lib, b"av_new_packet\0")?,
        packet_unref: load_symbol(&lib, b"av_packet_unref\0")?,
        packet_free: load_symbol(&lib, b"av_packet_free\0")?,
        frame_alloc: load_symbol(&lib, b"av_frame_alloc\0")?,
        frame_unref: load_symbol(&lib, b"av_frame_unref\0")?,
        frame_free: load_symbol(&lib, b"av_frame_free\0")?,
        _lib: lib,
    })
}

fn load_api() -> Result<&'static Api, AvcodecError> {
    API.get_or_init(|| {
        let mut last = AvcodecError::Unavailable("no libavcodec library found".to_owned());
        for name in LIBRARIES {
            match try_load_library(name) {
                Ok(api) => return Ok(api),
                Err(err) => last = err,
            }
        }
        Err(last)
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// One opened `libavcodec` decoder with the packet and frame it reuses.
struct Session {
    api: &'static Api,
    ctx: *mut c_void,
    packet: *mut AvPacketHead,
    frame: *mut c_void,
}

// SAFETY: `Session` owns its decoder context, packet, and frame exclusively.
unsafe impl Send for Session {}

/// The leading `AVFrame` fields both supported `libavutil` layouts share.
#[cfg_attr(
    not(all(feature = "video", feature = "audio")),
    expect(
        dead_code,
        reason = "video reads the picture fields, audio the sample fields"
    )
)]
struct FrameFields {
    data: [*mut u8; 8],
    linesize: [c_int; 8],
    extended_data: *mut *mut u8,
    width: c_int,
    height: c_int,
    nb_samples: c_int,
    format: c_int,
    pts: i64,
}

impl Session {
    /// Opens the native decoder `name`; `configure` runs on the allocated
    /// context before `avcodec_open2`.
    fn open(
        name: &CStr,
        configure: impl FnOnce(&Api, *mut c_void) -> Result<(), AvcodecError>,
    ) -> Result<Self, AvcodecError> {
        let api = load_api()?;
        // SAFETY: `name` is a valid NUL-terminated C string.
        let codec = unsafe { (api.find_decoder_by_name)(name.as_ptr()) };
        if codec.is_null() {
            return Err(AvcodecError::Unavailable(format!(
                "missing '{}' decoder",
                name.to_string_lossy()
            )));
        }
        // SAFETY: `codec` is non-null.
        let ctx = unsafe { (api.alloc_context3)(codec) };
        if ctx.is_null() {
            return Err(AvcodecError::Call {
                what: "avcodec_alloc_context3",
                code: -libc::ENOMEM,
            });
        }
        let mut session = Self {
            api,
            ctx,
            packet: ptr::null_mut(),
            frame: ptr::null_mut(),
        };
        configure(api, ctx)?;
        // SAFETY: `ctx` was allocated for `codec` and is not yet opened.
        let opened = unsafe { (api.open2)(ctx, codec, ptr::null_mut()) };
        if opened < 0 {
            return Err(AvcodecError::Call {
                what: "avcodec_open2",
                code: opened,
            });
        }
        // SAFETY: allocates an empty AVPacket and an empty AVFrame.
        (session.packet, session.frame) = unsafe { ((api.packet_alloc)(), (api.frame_alloc)()) };
        if session.packet.is_null() || session.frame.is_null() {
            return Err(AvcodecError::Call {
                what: "av_packet_alloc/av_frame_alloc",
                code: -libc::ENOMEM,
            });
        }
        Ok(session)
    }

    fn send(&mut self, pts: i64, bytes: &[u8]) -> Result<SendStatus, AvcodecError> {
        if bytes.is_empty() {
            return Ok(SendStatus::Accepted);
        }
        if bytes.len() > MAX_PACKET_BYTES {
            return Err(AvcodecError::Call {
                what: "packet too large",
                code: -libc::EINVAL,
            });
        }
        let len = c_int::try_from(bytes.len()).map_err(|_| AvcodecError::Call {
            what: "packet length overflow",
            code: -libc::EINVAL,
        })?;
        // SAFETY: `self.packet` is owned and unreferenced between calls.
        unsafe {
            (self.api.packet_unref)(self.packet);
            let alloc = (self.api.new_packet)(self.packet, len);
            if alloc < 0 {
                return Err(AvcodecError::Call {
                    what: "av_new_packet",
                    code: alloc,
                });
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), (*self.packet).data, bytes.len());
            (*self.packet).pts = pts;
            (*self.packet).dts = AV_NOPTS_VALUE;
        }
        // SAFETY: `self.ctx` is open and `self.packet` holds `bytes`.
        let sent = unsafe { (self.api.send_packet)(self.ctx, self.packet) };
        // SAFETY: release our reference to packet buffer immediately.
        unsafe { (self.api.packet_unref)(self.packet) };
        if sent == -libc::EAGAIN {
            return Ok(SendStatus::Full);
        }
        if sent < 0 {
            return Err(AvcodecError::Call {
                what: "avcodec_send_packet",
                code: sent,
            });
        }
        Ok(SendStatus::Accepted)
    }

    #[cfg(feature = "video")]
    fn send_eof(&mut self) -> Result<(), AvcodecError> {
        // SAFETY: sending NULL packet enters libavcodec drain mode.
        let sent = unsafe { (self.api.send_packet)(self.ctx, ptr::null()) };
        if sent < 0 && sent != AVERROR_EOF {
            return Err(AvcodecError::Call {
                what: "avcodec_send_packet(flush)",
                code: sent,
            });
        }
        Ok(())
    }

    /// Fills `self.frame` with the next decoded frame, returning `false` when
    /// none is ready. At EOF the decoder is flushed so it accepts new packets.
    fn receive(&mut self) -> Result<bool, AvcodecError> {
        // SAFETY: `self.ctx` is open and `self.frame` is valid.
        let got = unsafe { (self.api.receive_frame)(self.ctx, self.frame) };
        if got == -libc::EAGAIN {
            return Ok(false);
        }
        if got == AVERROR_EOF {
            self.flush();
            return Ok(false);
        }
        if got < 0 {
            return Err(AvcodecError::Call {
                what: "avcodec_receive_frame",
                code: got,
            });
        }
        Ok(true)
    }

    fn flush(&mut self) {
        // SAFETY: resets the open decoder's internal state.
        unsafe { (self.api.flush_buffers)(self.ctx) };
    }

    fn unref_frame(&mut self) {
        // SAFETY: releases the buffers of the frame filled by `receive`.
        unsafe { (self.api.frame_unref)(self.frame) };
    }

    fn frame_fields(&self) -> FrameFields {
        // SAFETY: `self.frame` was just filled by `avcodec_receive_frame` and matches
        // the `libavutil` major version verified at load time.
        unsafe {
            match self.api.frame_layout {
                FrameLayout::V60 => {
                    let f = &*self.frame.cast::<AvFrameHeadV60>();
                    FrameFields {
                        data: f.data,
                        linesize: f.linesize,
                        extended_data: f.extended_data,
                        width: f.width,
                        height: f.height,
                        nb_samples: f.nb_samples,
                        format: f.format,
                        pts: f.pts,
                    }
                }
                FrameLayout::V59 => {
                    let f = &*self.frame.cast::<AvFrameHeadV59>();
                    FrameFields {
                        data: f.data,
                        linesize: f.linesize,
                        extended_data: f.extended_data,
                        width: f.width,
                        height: f.height,
                        nb_samples: f.nb_samples,
                        format: f.format,
                        pts: f.pts,
                    }
                }
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: frees the libavcodec objects owned by `self`; each free
        // function ignores a null pointer.
        unsafe {
            (self.api.frame_free)(&raw mut self.frame);
            (self.api.packet_free)(&raw mut self.packet);
            (self.api.free_context)(&raw mut self.ctx);
        }
    }
}

/// Whether `libavcodec` with its native `"h264"` software decoder can be loaded.
#[cfg(feature = "video")]
#[must_use]
pub fn h264_available() -> bool {
    load_api().is_ok_and(|api| api.has_decoder(c"h264"))
}

/// Software H.264 decoder backed by runtime-loaded `libavcodec`'s native `"h264"`
/// decoder (supporting Baseline, Main, High, High 10, 8x8dct, scaling lists, and B-frames).
#[cfg(feature = "video")]
pub struct AvcodecH264 {
    session: Session,
}

#[cfg(feature = "video")]
impl AvcodecH264 {
    /// Opens `libavcodec`'s native `"h264"` software decoder.
    ///
    /// # Errors
    /// When `libavcodec` or its native `"h264"` decoder cannot be loaded or opened.
    pub fn new() -> Result<Self, AvcodecError> {
        Ok(Self {
            session: Session::open(c"h264", |_, _| Ok(()))?,
        })
    }

    /// Submits one Annex B H.264 packet with presentation timestamp `pts`.
    ///
    /// Returns [`SendStatus::Full`] without consuming the packet if internal
    /// decoded frames must be drained with [`Self::receive_frame`] first.
    ///
    /// # Errors
    /// When `libavcodec` rejects the packet or allocation fails.
    pub fn send_packet(&mut self, pts: i64, picture: &[u8]) -> Result<SendStatus, AvcodecError> {
        self.session.send(pts, picture)
    }

    /// Enters drain mode so buffered reordered frames (e.g. B-frames) can be
    /// pulled with [`Self::receive_frame`].
    ///
    /// # Errors
    /// When `libavcodec` rejects the drain signal.
    pub fn send_eof(&mut self) -> Result<(), AvcodecError> {
        self.session.send_eof()
    }

    /// Pulls at most one decoded picture and passes its planes and PTS to `on_frame`.
    ///
    /// Automatically calls `avcodec_flush_buffers` once EOF is reached so the
    /// decoder can accept new packets after draining.
    ///
    /// # Errors
    /// When `libavcodec` returns a decode error or an unsupported frame layout.
    pub fn receive_frame<T, E>(
        &mut self,
        fallback_pts: i64,
        on_frame: impl FnOnce(&Planes<'_>, i64) -> Result<T, E>,
    ) -> Result<Option<Result<T, E>>, AvcodecError> {
        if !self.session.receive()? {
            return Ok(None);
        }
        let res = self.emit_current_frame(fallback_pts, on_frame);
        self.session.unref_frame();
        res.map(Some)
    }

    fn emit_current_frame<T, E>(
        &self,
        fallback_pts: i64,
        on_frame: impl FnOnce(&Planes<'_>, i64) -> Result<T, E>,
    ) -> Result<Result<T, E>, AvcodecError> {
        let head = self.session.frame_fields();
        let (width, height) = validated_dimensions(head.width, head.height, head.format)?;
        let (layout, depth, full_range) = resolve_pix_fmt(&self.session.api.pix, head.format)?;
        let bytes_per_sample = if depth > 8 { 2usize } else { 1usize };
        let luma = slice_plane(
            head.data[0],
            head.linesize[0],
            width,
            height,
            bytes_per_sample,
            head.format,
        )?;
        let chroma = slice_chroma_planes(&head, (width, height), layout, bytes_per_sample)?;
        let planes = Planes {
            luma,
            chroma,
            layout,
            depth,
            siting: Siting::Left,
            colour: Colour {
                full_range,
                // BT.709 for HD (>= 720p), BT.601 for SD.
                matrix: if height >= 720 { 1 } else { 6 },
                ..Colour::default()
            },
        };
        let pts = if head.pts == AV_NOPTS_VALUE {
            fallback_pts
        } else {
            head.pts
        };
        Ok(on_frame(&planes, pts))
    }
}

#[cfg(feature = "video")]
fn slice_chroma_planes<'a>(
    head: &FrameFields,
    (width, height): (u32, u32),
    layout: Chroma,
    bytes_per_sample: usize,
) -> Result<Option<[Plane<'a>; 2]>, AvcodecError> {
    if layout == Chroma::Mono {
        return Ok(None);
    }
    let (cw, ch) = match layout {
        Chroma::Half => (width.div_ceil(2), height.div_ceil(2)),
        Chroma::HalfWidth => (width.div_ceil(2), height),
        Chroma::Full | Chroma::Mono => (width, height),
    };
    let u = slice_plane(
        head.data[1],
        head.linesize[1],
        cw,
        ch,
        bytes_per_sample,
        head.format,
    )?;
    let v = slice_plane(
        head.data[2],
        head.linesize[2],
        cw,
        ch,
        bytes_per_sample,
        head.format,
    )?;
    Ok(Some([u, v]))
}

#[cfg(feature = "video")]
fn validated_dimensions(
    width_i: c_int,
    height_i: c_int,
    format: c_int,
) -> Result<(u32, u32), AvcodecError> {
    if format < 0 {
        return Err(AvcodecError::UnsupportedFrame(format));
    }
    let width = u32::try_from(width_i).map_err(|_| AvcodecError::UnsupportedFrame(format))?;
    let height = u32::try_from(height_i).map_err(|_| AvcodecError::UnsupportedFrame(format))?;
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(AvcodecError::UnsupportedFrame(format));
    }
    Ok((width, height))
}

#[cfg(feature = "video")]
fn resolve_pix_fmt(pix: &PixFmts, format: c_int) -> Result<(Chroma, u8, bool), AvcodecError> {
    let table = [
        (pix.yuv420p, (Chroma::Half, 8u8, false)),
        (pix.yuvj420p, (Chroma::Half, 8, true)),
        (pix.yuv420p10le, (Chroma::Half, 10, false)),
        (pix.yuv422p, (Chroma::HalfWidth, 8, false)),
        (pix.yuvj422p, (Chroma::HalfWidth, 8, true)),
        (pix.yuv444p, (Chroma::Full, 8, false)),
        (pix.yuvj444p, (Chroma::Full, 8, true)),
        (pix.gray8, (Chroma::Mono, 8, true)),
    ];
    table
        .into_iter()
        .find_map(|(id, spec)| (id >= 0 && format == id).then_some(spec))
        .ok_or(AvcodecError::UnsupportedFrame(format))
}

#[cfg(feature = "video")]
fn slice_plane<'a>(
    ptr: *mut u8,
    stride_i: c_int,
    width: u32,
    height: u32,
    bytes_per_sample: usize,
    format: c_int,
) -> Result<Plane<'a>, AvcodecError> {
    if ptr.is_null() || stride_i <= 0 {
        return Err(AvcodecError::UnsupportedFrame(format));
    }
    let stride = stride_i as usize;
    let row_bytes = (width as usize)
        .checked_mul(bytes_per_sample)
        .ok_or(AvcodecError::UnsupportedFrame(format))?;
    if stride < row_bytes {
        return Err(AvcodecError::UnsupportedFrame(format));
    }
    let len = stride
        .checked_mul(height as usize)
        .ok_or(AvcodecError::UnsupportedFrame(format))?;
    // SAFETY: `ptr` points to an `AVFrame` plane valid until `av_frame_unref`, with
    // `stride * height` readable bytes.
    let samples = unsafe { std::slice::from_raw_parts(ptr.cast_const(), len) };
    Ok(Plane {
        samples,
        stride,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "video")]
    fn frame_validation_rejects_bad_dimensions_formats_and_planes() {
        let pix = PixFmts {
            yuv420p: 0,
            yuvj420p: 12,
            yuv420p10le: 62,
            yuv422p: 4,
            yuvj422p: 13,
            yuv444p: 5,
            yuvj444p: 14,
            gray8: 8,
        };
        assert!(matches!(
            resolve_pix_fmt(&pix, 999),
            Err(AvcodecError::UnsupportedFrame(999))
        ));
        assert!(matches!(
            resolve_pix_fmt(&pix, -1),
            Err(AvcodecError::UnsupportedFrame(-1))
        ));
        assert!(matches!(
            validated_dimensions(0, 16, 0),
            Err(AvcodecError::UnsupportedFrame(0))
        ));
        assert!(matches!(
            validated_dimensions(-4, 16, 0),
            Err(AvcodecError::UnsupportedFrame(0))
        ));
        assert!(matches!(
            validated_dimensions(MAX_DIMENSION.cast_signed() + 1, 16, 0),
            Err(AvcodecError::UnsupportedFrame(0))
        ));

        let mut buf = [0u8; 32];
        assert!(matches!(
            slice_plane(ptr::null_mut(), 8, 8, 4, 1, 0),
            Err(AvcodecError::UnsupportedFrame(0))
        ));
        assert!(matches!(
            slice_plane(buf.as_mut_ptr(), 0, 8, 4, 1, 0),
            Err(AvcodecError::UnsupportedFrame(0))
        ));
        assert!(matches!(
            slice_plane(buf.as_mut_ptr(), 4, 8, 4, 1, 0),
            Err(AvcodecError::UnsupportedFrame(0))
        ));
        assert!(slice_plane(buf.as_mut_ptr(), 8, 8, 4, 1, 0).is_ok());
    }

    #[test]
    fn soname_list_pins_explicit_major_versions() {
        assert_ne!(LIBRARIES.as_slice(), [""; 0]);
        for name in LIBRARIES {
            let major = name
                .strip_prefix("libavcodec.so.")
                .and_then(|suffix| suffix.parse::<u32>().ok());
            assert!(
                major.is_some_and(|ver| (58..=63).contains(&ver)),
                "unexpected unpinned libavcodec SONAME: {name}"
            );
        }
    }

    #[test]
    fn abi_version_gate_accepts_verified_majors_and_rejects_unknown() {
        for avcodec_major in 58..=63 {
            for avutil_major in 56..=59 {
                assert_eq!(
                    frame_layout_for_abi(avcodec_major, avutil_major).expect("verified v59 ABI"),
                    FrameLayout::V59
                );
            }
            for avutil_major in 60..=61 {
                assert_eq!(
                    frame_layout_for_abi(avcodec_major, avutil_major).expect("verified v60 ABI"),
                    FrameLayout::V60
                );
            }
        }
        for bad_avcodec in [0, 57, 64, 99] {
            assert!(matches!(
                frame_layout_for_abi(bad_avcodec, 60),
                Err(AvcodecError::Unavailable(_))
            ));
        }
        for bad_avutil in [0, 55, 62, 99] {
            assert!(matches!(
                frame_layout_for_abi(63, bad_avutil),
                Err(AvcodecError::Unavailable(_))
            ));
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn packet_and_frame_heads_match_64bit_linux_abi() {
        assert_eq!(std::mem::offset_of!(AvPacketHead, buf), 0);
        assert_eq!(std::mem::offset_of!(AvPacketHead, pts), 8);
        assert_eq!(std::mem::offset_of!(AvPacketHead, dts), 16);
        assert_eq!(std::mem::offset_of!(AvPacketHead, data), 24);
        assert_eq!(std::mem::offset_of!(AvPacketHead, size), 32);

        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, data), 0);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, linesize), 64);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, extended_data), 96);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, width), 104);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, height), 108);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, nb_samples), 112);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, format), 116);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, key_frame), 120);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, pict_type), 124);
        assert_eq!(
            std::mem::offset_of!(AvFrameHeadV59, sample_aspect_ratio),
            128
        );
        assert_eq!(std::mem::offset_of!(AvFrameHeadV59, pts), 136);

        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, data), 0);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, linesize), 64);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, extended_data), 96);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, width), 104);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, height), 108);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, nb_samples), 112);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, format), 116);
        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, pict_type), 120);
        assert_eq!(
            std::mem::offset_of!(AvFrameHeadV60, sample_aspect_ratio),
            124
        );
        assert_eq!(std::mem::offset_of!(AvFrameHeadV60, pts), 136);
    }
}
