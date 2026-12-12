//! Audio decoding through `libavcodec`, for HE-AAC without `libfdk-aac` and
//! for codecs no pure-Rust backend in the build decodes (AC-3, E-AC-3).

use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};

use super::{AV_NOPTS_VALUE, Api, AvcodecError, SendStatus, Session, load_symbol};

/// `AV_INPUT_BUFFER_PADDING_SIZE` since `libavcodec` 58: bytes past the end
/// of `extradata` that decoders may read.
const INPUT_PADDING: usize = 64;
/// Largest codec configuration copied into `extradata` (1 MiB, the Matroska
/// `CodecPrivate` bound).
const MAX_EXTRADATA_BYTES: usize = 1 << 20;
/// Most channels `libavcodec` decodes into one frame.
const MAX_CHANNELS: usize = 64;
/// Most samples per channel in one decoded frame (a FLAC block is at most 65535).
const MAX_FRAME_SAMPLES: usize = 1 << 16;

/// The leading `AVCodecParameters` fields, unchanged since `libavcodec` 57.
#[repr(C)]
struct AvCodecParametersHead {
    codec_type: c_int,
    codec_id: c_int,
    codec_tag: u32,
    extradata: *mut u8,
    extradata_size: c_int,
}

/// `AVChannelLayout` (`libavutil` 57.24 and later).
#[repr(C)]
struct AvChannelLayout {
    order: c_int,
    nb_channels: c_int,
    mask: u64,
    opaque: *mut c_void,
}

/// Entry points the audio decoder needs beyond the shared decoder API; they
/// exist from `libavutil` 57.24 (`av_opt_get_chlayout`) on.
pub(super) struct AudioApi {
    parameters_alloc: unsafe extern "C" fn() -> *mut AvCodecParametersHead,
    parameters_free: unsafe extern "C" fn(*mut *mut AvCodecParametersHead),
    parameters_from_context:
        unsafe extern "C" fn(*mut AvCodecParametersHead, *const c_void) -> c_int,
    parameters_to_context: unsafe extern "C" fn(*mut c_void, *const AvCodecParametersHead) -> c_int,
    mallocz: unsafe extern "C" fn(usize) -> *mut c_void,
    opt_get_int: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut i64) -> c_int,
    opt_get_chlayout:
        unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut AvChannelLayout) -> c_int,
    channel_layout_uninit: unsafe extern "C" fn(*mut AvChannelLayout),
}

impl AudioApi {
    pub(super) fn load(lib: &libloading::Library) -> Result<Self, AvcodecError> {
        Ok(Self {
            parameters_alloc: load_symbol(lib, b"avcodec_parameters_alloc\0")?,
            parameters_free: load_symbol(lib, b"avcodec_parameters_free\0")?,
            parameters_from_context: load_symbol(lib, b"avcodec_parameters_from_context\0")?,
            parameters_to_context: load_symbol(lib, b"avcodec_parameters_to_context\0")?,
            mallocz: load_symbol(lib, b"av_mallocz\0")?,
            opt_get_int: load_symbol(lib, b"av_opt_get_int\0")?,
            opt_get_chlayout: load_symbol(lib, b"av_opt_get_chlayout\0")?,
            channel_layout_uninit: load_symbol(lib, b"av_channel_layout_uninit\0")?,
        })
    }

    /// Copies `extradata` into the unopened context `ctx` through
    /// `AVCodecParameters`, whose leading fields are ABI-stable where the
    /// context's are not.
    fn set_extradata(&self, ctx: *mut c_void, extradata: &[u8]) -> Result<(), AvcodecError> {
        if extradata.len() > MAX_EXTRADATA_BYTES {
            return Err(AvcodecError::Call {
                what: "codec configuration too large",
                code: -libc::EINVAL,
            });
        }
        let size = c_int::try_from(extradata.len()).map_err(|_| AvcodecError::Call {
            what: "codec configuration length overflow",
            code: -libc::EINVAL,
        })?;
        // SAFETY: allocates default codec parameters, freed below.
        let mut parameters = unsafe { (self.parameters_alloc)() };
        if parameters.is_null() {
            return Err(AvcodecError::Call {
                what: "avcodec_parameters_alloc",
                code: -libc::ENOMEM,
            });
        }
        // SAFETY: `parameters` is valid; `ctx` is an allocated, unopened context;
        // the copied `extradata` buffer is owned by `parameters` once assigned
        // and freed by `avcodec_parameters_free`.
        let status = unsafe {
            let mut status = (self.parameters_from_context)(parameters, ctx);
            if status >= 0 {
                let buffer = (self.mallocz)(extradata.len() + INPUT_PADDING).cast::<u8>();
                if buffer.is_null() {
                    status = -libc::ENOMEM;
                } else {
                    ptr::copy_nonoverlapping(extradata.as_ptr(), buffer, extradata.len());
                    (*parameters).extradata = buffer;
                    (*parameters).extradata_size = size;
                    status = (self.parameters_to_context)(ctx, parameters);
                }
            }
            (self.parameters_free)(&raw mut parameters);
            status
        };
        if status < 0 {
            return Err(AvcodecError::Call {
                what: "avcodec_parameters_to_context",
                code: status,
            });
        }
        Ok(())
    }

    /// The context's current sample rate and channel count, zero while the
    /// decoder has not learned them yet.
    fn format(&self, ctx: *mut c_void) -> Result<(u32, usize), AvcodecError> {
        let mut rate = 0i64;
        let mut layout = AvChannelLayout {
            order: 0,
            nb_channels: 0,
            mask: 0,
            opaque: ptr::null_mut(),
        };
        // SAFETY: `ctx` is an `AVCodecContext`, an AVOptions-enabled struct with
        // the "ar" and "ch_layout" options; `layout` is uninitialized on entry
        // and released with `av_channel_layout_uninit`.
        let (rate_status, layout_status) = unsafe {
            let rate_status = (self.opt_get_int)(ctx, c"ar".as_ptr(), 0, &raw mut rate);
            let layout_status =
                (self.opt_get_chlayout)(ctx, c"ch_layout".as_ptr(), 0, &raw mut layout);
            (rate_status, layout_status)
        };
        let channels = layout.nb_channels;
        if layout_status >= 0 {
            // SAFETY: `layout` was filled by `av_opt_get_chlayout`.
            unsafe { (self.channel_layout_uninit)(&raw mut layout) };
        }
        if rate_status < 0 || layout_status < 0 {
            return Err(AvcodecError::Call {
                what: "av_opt_get",
                code: rate_status.min(layout_status),
            });
        }
        let rate = u32::try_from(rate).map_err(|_| AvcodecError::UnsupportedFrame(-1))?;
        let channels = usize::try_from(channels)
            .ok()
            .filter(|&count| count <= MAX_CHANNELS)
            .ok_or(AvcodecError::UnsupportedFrame(channels))?;
        Ok((rate, channels))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleKind {
    U8,
    S16,
    S32,
    F32,
    F64,
    S64,
}

impl SampleKind {
    /// `AVSampleFormat` values, fixed in `libavutil`'s ABI, with whether the
    /// format keeps each channel in a plane of its own.
    fn from_format(format: c_int) -> Option<(Self, bool)> {
        let kind = match format {
            0 | 5 => Self::U8,
            1 | 6 => Self::S16,
            2 | 7 => Self::S32,
            3 | 8 => Self::F32,
            4 | 9 => Self::F64,
            10 | 11 => Self::S64,
            _ => return None,
        };
        Some((kind, matches!(format, 5..=9 | 11)))
    }

    /// Reads sample `index` of a plane as `f32` in `-1.0..=1.0`.
    ///
    /// # Safety
    /// `plane` must point to at least `index + 1` samples of this kind.
    #[expect(
        clippy::cast_ptr_alignment,
        reason = "samples are read with read_unaligned"
    )]
    unsafe fn read(self, plane: *const u8, index: usize) -> f32 {
        // SAFETY: the caller guarantees `index` lies inside the plane.
        unsafe {
            match self {
                Self::U8 => (f32::from(*plane.add(index)) - 128.0) / 128.0,
                Self::S16 => f32::from(plane.cast::<i16>().add(index).read_unaligned()) / 32768.0,
                Self::S32 => {
                    plane.cast::<i32>().add(index).read_unaligned() as f32 / 2_147_483_648.0
                }
                Self::F32 => plane.cast::<f32>().add(index).read_unaligned(),
                Self::F64 => plane.cast::<f64>().add(index).read_unaligned() as f32,
                Self::S64 => {
                    plane.cast::<i64>().add(index).read_unaligned() as f32
                        / 9_223_372_036_854_775_808.0
                }
            }
        }
    }
}

/// An audio decoder from runtime-loaded `libavcodec`, producing interleaved
/// `f32` samples in the stream's own channel count.
pub(crate) struct AvcodecAudio {
    session: Session,
    audio: &'static AudioApi,
    sample_rate: u32,
    channels: usize,
}

impl AvcodecAudio {
    /// Opens the native decoder `name` (`"aac"`, `"ac3"`, ...) configured by
    /// `extradata`, which may be empty for self-describing streams. The
    /// container's `sample_rate` and `channels` stand until the decoder reads
    /// its own from the configuration or the first frame.
    pub(crate) fn new(
        name: &CStr,
        extradata: &[u8],
        sample_rate: u32,
        channels: usize,
    ) -> Result<Self, AvcodecError> {
        let api: &'static Api = super::load_api()?;
        let audio = api.audio.as_ref().map_err(Clone::clone)?;
        let session = Session::open(name, |_, ctx| {
            if extradata.is_empty() {
                Ok(())
            } else {
                audio.set_extradata(ctx, extradata)
            }
        })?;
        let (opened_rate, opened_channels) = audio.format(session.ctx)?;
        Ok(Self {
            session,
            audio,
            sample_rate: if opened_rate == 0 {
                sample_rate
            } else {
                opened_rate
            },
            channels: if opened_channels == 0 {
                channels
            } else {
                opened_channels
            },
        })
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub(crate) fn channels(&self) -> usize {
        self.channels
    }

    /// Decodes one packet, appending interleaved samples to `out`.
    pub(crate) fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<(), AvcodecError> {
        if self.session.send(AV_NOPTS_VALUE, packet)? == SendStatus::Full {
            self.drain(out)?;
            if self.session.send(AV_NOPTS_VALUE, packet)? == SendStatus::Full {
                return Err(AvcodecError::Call {
                    what: "avcodec_send_packet",
                    code: -libc::EAGAIN,
                });
            }
        }
        self.drain(out)
    }

    /// Clears decoder history after a seek.
    pub(crate) fn reset(&mut self) {
        self.session.flush();
    }

    fn drain(&mut self, out: &mut Vec<f32>) -> Result<(), AvcodecError> {
        while self.session.receive()? {
            let appended = self.append_frame(out);
            self.session.unref_frame();
            appended?;
        }
        Ok(())
    }

    fn append_frame(&mut self, out: &mut Vec<f32>) -> Result<(), AvcodecError> {
        let (sample_rate, channels) = self.audio.format(self.session.ctx)?;
        if channels == 0 {
            return Err(AvcodecError::UnsupportedFrame(0));
        }
        (self.sample_rate, self.channels) = (sample_rate, channels);
        let fields = self.session.frame_fields();
        let (kind, planar) = SampleKind::from_format(fields.format)
            .ok_or(AvcodecError::UnsupportedFrame(fields.format))?;
        let frames = usize::try_from(fields.nb_samples)
            .ok()
            .filter(|&count| count <= MAX_FRAME_SAMPLES)
            .ok_or(AvcodecError::UnsupportedFrame(fields.format))?;
        let channels = self.channels;
        let plane_count = if planar { channels } else { 1 };
        if fields.extended_data.is_null() {
            return Err(AvcodecError::UnsupportedFrame(fields.format));
        }
        // SAFETY: `extended_data` holds one pointer per plane: `channels` for
        // planar formats, one for interleaved ones.
        let planes: Vec<*const u8> = (0..plane_count)
            .map(|plane| unsafe { (*fields.extended_data.add(plane)).cast_const() })
            .collect();
        if planes.iter().any(|plane| plane.is_null()) {
            return Err(AvcodecError::UnsupportedFrame(fields.format));
        }
        out.reserve(frames * channels);
        for frame in 0..frames {
            for channel in 0..channels {
                let (plane, index) = if planar {
                    (planes[channel], frame)
                } else {
                    (planes[0], frame * channels + channel)
                };
                // SAFETY: a planar plane holds `nb_samples` samples, an
                // interleaved one `nb_samples * channels`, valid until unref.
                out.push(unsafe { kind.read(plane, index) });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_formats_map_to_kinds_and_planarity() {
        assert_eq!(SampleKind::from_format(1), Some((SampleKind::S16, false)));
        assert_eq!(SampleKind::from_format(8), Some((SampleKind::F32, true)));
        assert_eq!(SampleKind::from_format(11), Some((SampleKind::S64, true)));
        assert_eq!(SampleKind::from_format(12), None);
        assert_eq!(SampleKind::from_format(-1), None);

        let pcm = [i16::MIN, 0, 16384];
        // SAFETY: `pcm` holds three samples.
        let read = |index| unsafe { SampleKind::S16.read(pcm.as_ptr().cast(), index) };
        assert_eq!(
            [read(0), read(1), read(2)].map(f32::to_bits),
            [-1.0f32, 0.0, 0.5].map(f32::to_bits)
        );
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn parameter_and_layout_heads_match_64bit_linux_abi() {
        assert_eq!(std::mem::offset_of!(AvCodecParametersHead, codec_tag), 8);
        assert_eq!(std::mem::offset_of!(AvCodecParametersHead, extradata), 16);
        assert_eq!(
            std::mem::offset_of!(AvCodecParametersHead, extradata_size),
            24
        );
        assert_eq!(std::mem::size_of::<AvChannelLayout>(), 24);
    }

    #[test]
    fn decodes_configured_aac_when_the_system_has_libavcodec() {
        // AudioSpecificConfig of AAC-LC, 44.1 kHz, mono.
        let Ok(mut decoder) = AvcodecAudio::new(c"aac", &[0x12, 0x08], 48_000, 2) else {
            return;
        };
        // A single channel element with no spectral data: one frame of silence.
        let silent_frame = [0x01, 0x40, 0x20, 0x07];
        let mut pcm = Vec::new();
        for _ in 0..3 {
            decoder
                .decode(&silent_frame, &mut pcm)
                .expect("AAC frame decodes");
        }
        assert_eq!((decoder.sample_rate(), decoder.channels()), (44_100, 1));
        assert_eq!(pcm.len() % 1024, 0);
        assert!(pcm.len() >= 1024 * 2, "decoded {} samples", pcm.len());
        assert!(pcm.iter().all(|sample| sample.abs() < 1e-3));
    }
}
