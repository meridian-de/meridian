//! Runtime-loaded `libvpx` VP8 and VP9 decoder and realtime encoder.

#![expect(
    unsafe_code,
    reason = "libvpx is called through its C ABI via libloading"
)]

use std::{
    ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void},
    ptr,
    sync::OnceLock,
};

use crate::planes::{Chroma, Colour, Plane, Planes, Siting};

const LIBRARIES: [&str; 6] = [
    "libvpx.so.12",
    "libvpx.so.11",
    "libvpx.so.10",
    "libvpx.so.9",
    "libvpx.so.8",
    "libvpx.so.7",
];

// `VPX_DECODER_ABI_VERSION` stays 12 (`3 + 4 + 5`) across `libvpx.so.7`..`libvpx.so.12`.
const VERIFIED_DECODER_ABIS: [c_int; 1] = [12];
// `VPX_ENCODER_ABI_VERSION` spans `libvpx.so.7` (v1.11) through `libvpx.so.12` (v1.17 = 39).
const VERIFIED_ENCODER_ABI_MIN: c_int = 25;
const VERIFIED_ENCODER_ABI_MAX: c_int = 39;

/// Maximum frame dimension accepted by the VPX wrapper (16K).
const MAX_DIMENSION: u32 = 16_384;
/// Size of the opaque `vpx_codec_ctx_t` buffer in `u64` words (actual C struct is 56 bytes).
const CTX_WORDS: usize = 32;
/// Size of the opaque `vpx_codec_enc_cfg_t` buffer in `u64` words (actual C struct is ~504 bytes).
const ENC_CFG_WORDS: usize = 128;

const VPX_CODEC_OK: c_int = 0;
const VPX_CODEC_ABI_MISMATCH: c_int = 3;
const VPX_IMG_FMT_I420: c_uint = 0x102;
const VPX_IMG_FMT_YV12: c_uint = 0x301;
const VPX_IMG_FMT_I42016: c_uint = 0x902;
const VPX_CS_BT_709: c_uint = 2;
const VPX_EFLAG_FORCE_KF: c_long = 1;
const VPX_DL_REALTIME: c_ulong = 1;
const VPX_CODEC_CX_FRAME_PKT: c_uint = 0;
const VPX_FRAME_IS_KEY: c_uint = 0x1;
const VPX_CBR: c_uint = 1;
const VPX_KF_AUTO: c_uint = 1;
const VPX_ERROR_RESILIENT_DEFAULT: c_uint = 1;
const VP8E_SET_CPUUSED: c_int = 13;

#[repr(C)]
struct VpxRational {
    num: c_int,
    den: c_int,
}

#[repr(C)]
struct VpxFixedBuf {
    buf: *mut c_void,
    sz: usize,
}

#[repr(C)]
struct VpxEncCfgPrefix {
    g_usage: c_uint,
    g_threads: c_uint,
    g_profile: c_uint,
    g_w: c_uint,
    g_h: c_uint,
    g_bit_depth: c_uint,
    g_input_bit_depth: c_uint,
    g_timebase: VpxRational,
    g_error_resilient: c_uint,
    g_pass: c_uint,
    g_lag_in_frames: c_uint,
    rc_dropframe_thresh: c_uint,
    rc_resize_allowed: c_uint,
    rc_scaled_width: c_uint,
    rc_scaled_height: c_uint,
    rc_resize_up_thresh: c_uint,
    rc_resize_down_thresh: c_uint,
    rc_end_usage: c_uint,
    rc_twopass_stats_in: VpxFixedBuf,
    rc_firstpass_mb_stats_in: VpxFixedBuf,
    rc_target_bitrate: c_uint,
    rc_min_quantizer: c_uint,
    rc_max_quantizer: c_uint,
    rc_undershoot_pct: c_uint,
    rc_overshoot_pct: c_uint,
    rc_buf_sz: c_uint,
    rc_buf_initial_sz: c_uint,
    rc_buf_optimal_sz: c_uint,
    rc_2pass_vbr_bias_pct: c_uint,
    rc_2pass_vbr_minsection_pct: c_uint,
    rc_2pass_vbr_maxsection_pct: c_uint,
    rc_2pass_vbr_corpus_complexity: c_uint,
    kf_mode: c_uint,
    kf_min_dist: c_uint,
    kf_max_dist: c_uint,
}

/// VPX video codec family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VpxCodec {
    Vp8,
    Vp9,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum VpxError {
    #[error("cannot load libvpx: {0}")]
    Load(String),
    #[error("invalid VPX dimensions {0}x{1}")]
    Dimensions(u32, u32),
    #[error("libvpx decode failed: {0}")]
    Decode(String),
    #[error("libvpx encode failed: {0}")]
    Encode(String),
}

#[repr(C)]
struct VpxImage {
    fmt: c_uint,
    cs: c_uint,
    range: c_uint,
    w: c_uint,
    h: c_uint,
    bit_depth: c_uint,
    d_w: c_uint,
    d_h: c_uint,
    r_w: c_uint,
    r_h: c_uint,
    x_chroma_shift: c_uint,
    y_chroma_shift: c_uint,
    planes: [*mut u8; 4],
    stride: [c_int; 4],
    bps: c_int,
    user_priv: *mut c_void,
    img_data: *mut u8,
    img_data_owner: c_int,
    self_allocd: c_int,
    fb_priv: *mut c_void,
}

#[repr(C)]
struct CxFramePacket {
    kind: c_uint,
    _pad: c_uint,
    buf: *mut c_void,
    sz: usize,
    pts: i64,
    duration: c_ulong,
    flags: c_uint,
}

struct Api {
    dec_abi: c_int,
    enc_abi: c_int,
    vp8_dx: unsafe extern "C" fn() -> *const c_void,
    vp9_dx: unsafe extern "C" fn() -> *const c_void,
    vp8_cx: unsafe extern "C" fn() -> *const c_void,
    vp9_cx: unsafe extern "C" fn() -> *const c_void,
    dec_init:
        unsafe extern "C" fn(*mut c_void, *const c_void, *const c_void, c_long, c_int) -> c_int,
    decode: unsafe extern "C" fn(*mut c_void, *const u8, c_uint, *mut c_void, c_long) -> c_int,
    get_frame: unsafe extern "C" fn(*mut c_void, *mut *const c_void) -> *mut VpxImage,
    enc_config_default: unsafe extern "C" fn(*const c_void, *mut c_void, c_uint) -> c_int,
    enc_config_set: unsafe extern "C" fn(*mut c_void, *const c_void) -> c_int,
    enc_init:
        unsafe extern "C" fn(*mut c_void, *const c_void, *const c_void, c_long, c_int) -> c_int,
    encode:
        unsafe extern "C" fn(*mut c_void, *const VpxImage, i64, c_ulong, c_long, c_ulong) -> c_int,
    get_cx_data: unsafe extern "C" fn(*mut c_void, *mut *const c_void) -> *const CxFramePacket,
    control: unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int,
    destroy: unsafe extern "C" fn(*mut c_void) -> c_int,
    error: unsafe extern "C" fn(*const c_void) -> *const c_char,
    _library: libloading::Library,
}

// SAFETY: loaded function pointers and the `Library` handle are immutable after initialization.
unsafe impl Sync for Api {}
// SAFETY: same as above.
unsafe impl Send for Api {}

fn api() -> Result<&'static Api, VpxError> {
    static API: OnceLock<Result<Api, VpxError>> = OnceLock::new();
    API.get_or_init(load_api).as_ref().map_err(Clone::clone)
}

/// Whether a compatible `libvpx` shared library can be loaded on this machine.
pub fn available() -> bool {
    api().is_ok()
}

fn load_api() -> Result<Api, VpxError> {
    let failed = |err: libloading::Error| VpxError::Load(err.to_string());
    let mut tried = Vec::new();
    let library = LIBRARIES
        .iter()
        .find_map(|&name| {
            // SAFETY: loading `libvpx` has no unsafe static initialization side effects.
            match unsafe { libloading::Library::new(name) } {
                Ok(lib) => Some(lib),
                Err(err) => {
                    tried.push(format!("{name}: {err}"));
                    None
                }
            }
        })
        .ok_or_else(|| VpxError::Load(tried.join("; ")))?;

    // SAFETY: symbol signatures match upstream `vpx/vpx_decoder.h`, `vpx/vpx_encoder.h`,
    // `vpx/vp8dx.h`, and `vpx/vp8cx.h`; `_library` keeps the handle alive inside `Api`.
    let mut api = unsafe {
        Api {
            dec_abi: 0,
            enc_abi: 0,
            vp8_dx: *library.get(b"vpx_codec_vp8_dx\0").map_err(failed)?,
            vp9_dx: *library.get(b"vpx_codec_vp9_dx\0").map_err(failed)?,
            vp8_cx: *library.get(b"vpx_codec_vp8_cx\0").map_err(failed)?,
            vp9_cx: *library.get(b"vpx_codec_vp9_cx\0").map_err(failed)?,
            dec_init: *library.get(b"vpx_codec_dec_init_ver\0").map_err(failed)?,
            decode: *library.get(b"vpx_codec_decode\0").map_err(failed)?,
            get_frame: *library.get(b"vpx_codec_get_frame\0").map_err(failed)?,
            enc_config_default: *library
                .get(b"vpx_codec_enc_config_default\0")
                .map_err(failed)?,
            enc_config_set: *library.get(b"vpx_codec_enc_config_set\0").map_err(failed)?,
            enc_init: *library.get(b"vpx_codec_enc_init_ver\0").map_err(failed)?,
            encode: *library.get(b"vpx_codec_encode\0").map_err(failed)?,
            get_cx_data: *library.get(b"vpx_codec_get_cx_data\0").map_err(failed)?,
            control: *library.get(b"vpx_codec_control_\0").map_err(failed)?,
            destroy: *library.get(b"vpx_codec_destroy\0").map_err(failed)?,
            error: *library.get(b"vpx_codec_error\0").map_err(failed)?,
            _library: library,
        }
    };
    api.dec_abi = probe_decoder_abi(&api)?;
    api.enc_abi = probe_encoder_abi(&api)?;
    Ok(api)
}

fn probe_decoder_abi(api: &Api) -> Result<c_int, VpxError> {
    // SAFETY: `vp8_dx` returns a static codec interface descriptor.
    let iface = unsafe { (api.vp8_dx)() };
    for ver in VERIFIED_DECODER_ABIS {
        let mut ctx = [0u64; CTX_WORDS];
        // SAFETY: `ctx` is 8-byte aligned and larger than `vpx_codec_ctx_t`; `dec_init`
        // checks `ver` first and returns `VPX_CODEC_ABI_MISMATCH` without allocating on mismatch.
        let status = unsafe { (api.dec_init)(ctx.as_mut_ptr().cast(), iface, ptr::null(), 0, ver) };
        if status == VPX_CODEC_OK {
            // SAFETY: `ctx` was initialized above.
            let _ = unsafe { (api.destroy)(ctx.as_mut_ptr().cast()) };
            return Ok(ver);
        }
        if status != VPX_CODEC_ABI_MISMATCH {
            return Err(VpxError::Load(format!(
                "vpx decoder ABI probe failed ({status})"
            )));
        }
    }
    Err(VpxError::Load("unsupported libvpx decoder ABI".to_owned()))
}

fn probe_encoder_abi(api: &Api) -> Result<c_int, VpxError> {
    // SAFETY: `vp8_cx` returns a static codec interface descriptor.
    let iface = unsafe { (api.vp8_cx)() };
    let mut cfg = [0u64; ENC_CFG_WORDS];
    // SAFETY: `cfg` is 8-byte aligned and larger than `vpx_codec_enc_cfg_t`.
    let status = unsafe { (api.enc_config_default)(iface, cfg.as_mut_ptr().cast(), 0) };
    if status != VPX_CODEC_OK {
        return Err(VpxError::Load(format!(
            "vpx_codec_enc_config_default failed ({status})"
        )));
    }
    for ver in (VERIFIED_ENCODER_ABI_MIN..=VERIFIED_ENCODER_ABI_MAX).rev() {
        let mut ctx = [0u64; CTX_WORDS];
        // SAFETY: `ctx` and `cfg` are aligned and valid; `enc_init` validates `ver` first.
        let status =
            unsafe { (api.enc_init)(ctx.as_mut_ptr().cast(), iface, cfg.as_ptr().cast(), 0, ver) };
        if status == VPX_CODEC_OK {
            // SAFETY: `ctx` was initialized above.
            let _ = unsafe { (api.destroy)(ctx.as_mut_ptr().cast()) };
            return Ok(ver);
        }
        if status != VPX_CODEC_ABI_MISMATCH {
            return Err(VpxError::Load(format!(
                "vpx encoder ABI probe failed ({status})"
            )));
        }
    }
    Err(VpxError::Load("unsupported libvpx encoder ABI".to_owned()))
}

fn codec_error(api: &Api, ctx: &[u64; CTX_WORDS], status: c_int) -> String {
    // SAFETY: `ctx` is an initialized `vpx_codec_ctx_t`; `vpx_codec_error` returns a static C string.
    let ptr = unsafe { (api.error)(ctx.as_ptr().cast()) };
    if ptr.is_null() {
        return format!("code {status}");
    }
    // SAFETY: non-null static C string owned by libvpx.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn enc_cfg_prefix_mut(cfg: &mut [u64; ENC_CFG_WORDS]) -> &mut VpxEncCfgPrefix {
    const {
        assert!(size_of::<VpxEncCfgPrefix>() <= ENC_CFG_WORDS * size_of::<u64>());
        assert!(align_of::<VpxEncCfgPrefix>() <= align_of::<u64>());
    }
    // SAFETY: `cfg` is initialized by `vpx_codec_enc_config_default`, properly aligned for
    // `VpxEncCfgPrefix`, and strictly larger than `VpxEncCfgPrefix`.
    unsafe { &mut *cfg.as_mut_ptr().cast::<VpxEncCfgPrefix>() }
}

/// Decodes VP8 or VP9 compressed frames on the CPU via `libvpx`.
pub struct VpxDecoder {
    api: &'static Api,
    ctx: Box<[u64; CTX_WORDS]>,
}

// SAFETY: `VpxDecoder` owns its `vpx_codec_ctx_t` exclusively; no shared mutable state.
unsafe impl Send for VpxDecoder {}

impl VpxDecoder {
    /// Opens a VP8 or VP9 decoder.
    ///
    /// # Errors
    /// When `libvpx` cannot be loaded or rejects initialization.
    pub fn new(codec: VpxCodec) -> Result<Self, VpxError> {
        let api = api()?;
        let mut ctx = Box::new([0u64; CTX_WORDS]);
        // SAFETY: `vp8_dx` and `vp9_dx` return static codec interface descriptors.
        let iface = unsafe {
            match codec {
                VpxCodec::Vp8 => (api.vp8_dx)(),
                VpxCodec::Vp9 => (api.vp9_dx)(),
            }
        };
        // SAFETY: `ctx` is 8-byte aligned and larger than `vpx_codec_ctx_t`.
        let status =
            unsafe { (api.dec_init)(ctx.as_mut_ptr().cast(), iface, ptr::null(), 0, api.dec_abi) };
        if status != VPX_CODEC_OK {
            return Err(VpxError::Decode(codec_error(api, &ctx, status)));
        }
        Ok(Self { api, ctx })
    }

    /// Decodes one compressed VP8/VP9 frame and invokes `on_frame` for each
    /// produced picture as borrowed [`Planes`].
    ///
    /// # Errors
    /// When `libvpx` fails to decode `packet` or produces an unsupported pixel format.
    pub fn decode_each(
        &mut self,
        packet: &[u8],
        mut on_frame: impl FnMut(&Planes<'_>) -> Result<(), VpxError>,
    ) -> Result<(), VpxError> {
        let len = u32::try_from(packet.len())
            .map_err(|_| VpxError::Decode("packet exceeds 4 GiB".to_owned()))?;
        let data = if packet.is_empty() {
            ptr::null()
        } else {
            packet.as_ptr()
        };
        // SAFETY: `ctx` is initialized and `data` is valid for `len` bytes.
        let status = unsafe {
            (self.api.decode)(self.ctx.as_mut_ptr().cast(), data, len, ptr::null_mut(), 0)
        };
        if status != VPX_CODEC_OK {
            return Err(VpxError::Decode(codec_error(self.api, &self.ctx, status)));
        }
        let mut iter: *const c_void = ptr::null();
        loop {
            // SAFETY: `ctx` is initialized and `iter` is a stack iterator pointer.
            let img_ptr =
                unsafe { (self.api.get_frame)(self.ctx.as_mut_ptr().cast(), &raw mut iter) };
            // SAFETY: `vpx_codec_get_frame` returns null or a valid `VpxImage` owned by libvpx.
            let img_opt = unsafe { img_ptr.as_ref() };
            let Some(img) = img_opt else {
                break;
            };
            let planes = planes_from_vpx_image(img)?;
            on_frame(&planes)?;
        }
        Ok(())
    }
}

impl Drop for VpxDecoder {
    fn drop(&mut self) {
        // SAFETY: `ctx` was initialized by `vpx_codec_dec_init_ver`.
        let _ = unsafe { (self.api.destroy)(self.ctx.as_mut_ptr().cast()) };
    }
}

fn planes_from_vpx_image(img: &VpxImage) -> Result<Planes<'_>, VpxError> {
    let depth = match img.fmt {
        VPX_IMG_FMT_I420 | VPX_IMG_FMT_YV12 => 8u8,
        VPX_IMG_FMT_I42016 => u8::try_from(img.bit_depth).unwrap_or(10),
        other => {
            return Err(VpxError::Decode(format!(
                "unsupported pixel format {other:#x}"
            )));
        }
    };
    let width = img.d_w;
    let height = img.d_h;
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(VpxError::Dimensions(width, height));
    }
    let x_div = 1u32
        .checked_shl(img.x_chroma_shift)
        .ok_or_else(|| VpxError::Decode("invalid chroma shift".to_owned()))?;
    let y_div = 1u32
        .checked_shl(img.y_chroma_shift)
        .ok_or_else(|| VpxError::Decode("invalid chroma shift".to_owned()))?;
    let uv_width = width.div_ceil(x_div);
    let uv_height = height.div_ceil(y_div);
    let (u_idx, v_idx) = if img.fmt == VPX_IMG_FMT_YV12 {
        (2, 1)
    } else {
        (1, 2)
    };
    let luma = plane_slice(img.planes[0], img.stride[0], width, height)?;
    let u = plane_slice(img.planes[u_idx], img.stride[u_idx], uv_width, uv_height)?;
    let v = plane_slice(img.planes[v_idx], img.stride[v_idx], uv_width, uv_height)?;
    let matrix = match img.cs {
        1 => 6,
        2 => 1,
        5 => 9,
        _ => 2,
    };
    Ok(Planes {
        luma,
        chroma: Some([u, v]),
        layout: Chroma::Half,
        depth,
        siting: Siting::Left,
        colour: Colour {
            primaries: 2,
            transfer: 2,
            matrix,
            full_range: img.range == 1,
        },
    })
}

fn plane_slice<'a>(
    ptr: *mut u8,
    stride: c_int,
    width: u32,
    height: u32,
) -> Result<Plane<'a>, VpxError> {
    if ptr.is_null() || stride <= 0 {
        return Err(VpxError::Decode(
            "invalid plane pointer or stride".to_owned(),
        ));
    }
    let stride_usize =
        usize::try_from(stride).map_err(|_| VpxError::Decode("bad stride".to_owned()))?;
    // SAFETY: libvpx guarantees each non-null plane holds `stride * height` readable bytes
    // until the next `vpx_codec_decode` or `vpx_codec_destroy`.
    let plane = unsafe { Plane::of(ptr.cast_const(), stride_usize, width, height) };
    if plane.samples.is_empty() {
        return Err(VpxError::Decode("plane size overflow".to_owned()));
    }
    Ok(plane)
}

/// Realtime VP8 or VP9 encoder with runtime bitrate control and on-demand keyframes.
pub struct VpxEncoder {
    api: &'static Api,
    codec: VpxCodec,
    ctx: Box<[u64; CTX_WORDS]>,
    cfg: Box<[u64; ENC_CFG_WORDS]>,
    width: u32,
    height: u32,
    u_scratch: Vec<u8>,
    v_scratch: Vec<u8>,
}

// SAFETY: `VpxEncoder` exclusively owns its `vpx_codec_ctx_t` and config buffers.
unsafe impl Send for VpxEncoder {}

impl VpxEncoder {
    /// Creates a realtime low-latency VP8 or VP9 encoder.
    ///
    /// # Errors
    /// When `libvpx` cannot be loaded or rejects the encoding parameters.
    pub fn new(
        codec: VpxCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Result<Self, VpxError> {
        if width < 2
            || height < 2
            || width > MAX_DIMENSION
            || height > MAX_DIMENSION
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
        {
            return Err(VpxError::Dimensions(width, height));
        }
        let api = api()?;
        let iface = encoder_iface(api, codec);
        let mut cfg = Box::new([0u64; ENC_CFG_WORDS]);
        // SAFETY: `cfg` is 8-byte aligned and larger than `vpx_codec_enc_cfg_t`.
        let status = unsafe { (api.enc_config_default)(iface, cfg.as_mut_ptr().cast(), 0) };
        if status != VPX_CODEC_OK {
            return Err(VpxError::Encode(format!(
                "vpx_codec_enc_config_default failed ({status})"
            )));
        }
        let fps = fps.clamp(1, 240);
        let target_kbps = (bitrate_bps / 1000).clamp(32, 100_000);
        let threads =
            std::thread::available_parallelism().map_or(1, |count| count.get().min(4)) as c_uint;
        {
            let prefix = enc_cfg_prefix_mut(&mut cfg);
            prefix.g_threads = threads;
            prefix.g_w = width;
            prefix.g_h = height;
            prefix.g_timebase = VpxRational {
                num: 1,
                den: fps.cast_signed(),
            };
            prefix.g_error_resilient = VPX_ERROR_RESILIENT_DEFAULT;
            prefix.g_lag_in_frames = 0;
            prefix.rc_end_usage = VPX_CBR;
            prefix.rc_target_bitrate = target_kbps;
            prefix.kf_mode = VPX_KF_AUTO;
            prefix.kf_max_dist = fps.saturating_mul(5);
        }

        let mut ctx = Box::new([0u64; CTX_WORDS]);
        // SAFETY: `ctx` and `cfg` are aligned, valid, and populated above.
        let init_status = unsafe {
            (api.enc_init)(
                ctx.as_mut_ptr().cast(),
                iface,
                cfg.as_ptr().cast(),
                0,
                api.enc_abi,
            )
        };
        if init_status != VPX_CODEC_OK {
            return Err(VpxError::Encode(codec_error(api, &ctx, init_status)));
        }
        let cpu_used = match codec {
            VpxCodec::Vp8 => 6,
            VpxCodec::Vp9 => 7,
        };
        // SAFETY: `vpx_codec_control_` is variadic and `VP8E_SET_CPUUSED` takes one `c_int`.
        let _ = unsafe { (api.control)(ctx.as_mut_ptr().cast(), VP8E_SET_CPUUSED, cpu_used) };

        let chroma_len = ((width as usize) / 2) * ((height as usize) / 2);
        Ok(Self {
            api,
            codec,
            ctx,
            cfg,
            width,
            height,
            u_scratch: vec![0u8; chroma_len],
            v_scratch: vec![0u8; chroma_len],
        })
    }

    pub fn codec(&self) -> VpxCodec {
        self.codec
    }

    /// Updates target bitrate in bits per second starting from the next frame.
    ///
    /// # Errors
    /// When `libvpx` rejects the updated configuration.
    pub fn set_bitrate(&mut self, bitrate_bps: u32) -> Result<(), VpxError> {
        let kbps = (bitrate_bps / 1000).clamp(32, 100_000);
        enc_cfg_prefix_mut(&mut self.cfg).rc_target_bitrate = kbps;
        // SAFETY: `ctx` and `cfg` are initialized encoder structures.
        let status = unsafe {
            (self.api.enc_config_set)(self.ctx.as_mut_ptr().cast(), self.cfg.as_ptr().cast())
        };
        if status != VPX_CODEC_OK {
            return Err(VpxError::Encode(codec_error(self.api, &self.ctx, status)));
        }
        Ok(())
    }

    /// Encodes an NV12 frame into a compressed VP8/VP9 packet and keyframe flag.
    ///
    /// # Errors
    /// When the input buffer is too small or `libvpx` fails.
    pub fn encode_nv12(
        &mut self,
        nv12: &[u8],
        stride: usize,
        coded_height: usize,
        pts: i64,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool), VpxError> {
        let width = self.width as usize;
        let height = self.height as usize;
        let uv_rows = height / 2;
        let uv_width = width / 2;
        let needed_y = stride.saturating_mul(coded_height);
        let needed_uv = stride.saturating_mul(uv_rows);
        if stride < width
            || coded_height < height
            || nv12.len() < needed_y.saturating_add(needed_uv)
        {
            return Err(VpxError::Encode(
                "NV12 buffer smaller than configured dimensions".to_owned(),
            ));
        }
        let chroma = &nv12[needed_y..];
        for row in 0..uv_rows {
            let src = &chroma[row * stride..row * stride + uv_width * 2];
            let u_row = &mut self.u_scratch[row * uv_width..(row + 1) * uv_width];
            let v_row = &mut self.v_scratch[row * uv_width..(row + 1) * uv_width];
            for (idx, pair) in src.as_chunks::<2>().0.iter().enumerate() {
                u_row[idx] = pair[0];
                v_row[idx] = pair[1];
            }
        }
        let y = &nv12[..stride * height];
        self.encode_i420_inner(y, stride, uv_width, pts, force_keyframe)
    }

    /// Encodes a planar I420 frame into a compressed VP8/VP9 packet and keyframe flag.
    ///
    /// # Errors
    /// When any plane is too small or `libvpx` fails.
    #[expect(
        clippy::too_many_arguments,
        reason = "planar Y/U/V slices, strides, timestamp, and keyframe flag"
    )]
    pub fn encode_i420(
        &mut self,
        y: &[u8],
        u: &[u8],
        v: &[u8],
        y_stride: usize,
        uv_stride: usize,
        pts: i64,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool), VpxError> {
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
            return Err(VpxError::Encode(
                "I420 plane smaller than configured dimensions".to_owned(),
            ));
        }
        self.encode_planes(
            y.as_ptr(),
            u.as_ptr(),
            v.as_ptr(),
            y_stride,
            uv_stride,
            pts,
            force_keyframe,
        )
    }

    fn encode_i420_inner(
        &mut self,
        y: &[u8],
        y_stride: usize,
        uv_stride: usize,
        pts: i64,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool), VpxError> {
        let u_ptr = self.u_scratch.as_ptr();
        let v_ptr = self.v_scratch.as_ptr();
        self.encode_planes(
            y.as_ptr(),
            u_ptr,
            v_ptr,
            y_stride,
            uv_stride,
            pts,
            force_keyframe,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "raw plane pointers and strides for libvpx wrap"
    )]
    fn encode_planes(
        &mut self,
        y_ptr: *const u8,
        u_ptr: *const u8,
        v_ptr: *const u8,
        y_stride: usize,
        uv_stride: usize,
        pts: i64,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool), VpxError> {
        let y_stride_i32 =
            c_int::try_from(y_stride).map_err(|_| VpxError::Encode("bad y stride".to_owned()))?;
        let uv_stride_i32 =
            c_int::try_from(uv_stride).map_err(|_| VpxError::Encode("bad uv stride".to_owned()))?;
        let image = VpxImage {
            fmt: VPX_IMG_FMT_I420,
            cs: VPX_CS_BT_709,
            range: 0,
            w: self.width,
            h: self.height,
            bit_depth: 8,
            d_w: self.width,
            d_h: self.height,
            r_w: 0,
            r_h: 0,
            x_chroma_shift: 1,
            y_chroma_shift: 1,
            planes: [
                y_ptr.cast_mut(),
                u_ptr.cast_mut(),
                v_ptr.cast_mut(),
                ptr::null_mut(),
            ],
            stride: [y_stride_i32, uv_stride_i32, uv_stride_i32, 0],
            bps: 12,
            user_priv: ptr::null_mut(),
            img_data: y_ptr.cast_mut(),
            img_data_owner: 0,
            self_allocd: 0,
            fb_priv: ptr::null_mut(),
        };
        let flags = if force_keyframe {
            VPX_EFLAG_FORCE_KF
        } else {
            0
        };
        // SAFETY: `image` planes remain valid for the duration of `vpx_codec_encode`,
        // which only reads from them.
        let status = unsafe {
            (self.api.encode)(
                self.ctx.as_mut_ptr().cast(),
                &raw const image,
                pts,
                1,
                flags,
                VPX_DL_REALTIME,
            )
        };
        if status != VPX_CODEC_OK {
            return Err(VpxError::Encode(codec_error(self.api, &self.ctx, status)));
        }
        let mut out = Vec::new();
        let mut keyframe = false;
        let mut iter: *const c_void = ptr::null();
        loop {
            // SAFETY: `ctx` is initialized and `iter` is a stack iterator pointer.
            let pkt_ptr =
                unsafe { (self.api.get_cx_data)(self.ctx.as_mut_ptr().cast(), &raw mut iter) };
            // SAFETY: `vpx_codec_get_cx_data` returns null or a valid `CxFramePacket` owned by libvpx.
            let pkt_opt = unsafe { pkt_ptr.as_ref() };
            let Some(pkt) = pkt_opt else {
                break;
            };
            if pkt.kind == VPX_CODEC_CX_FRAME_PKT && !pkt.buf.is_null() && pkt.sz > 0 {
                // SAFETY: libvpx guarantees `pkt.buf` points to `pkt.sz` readable bytes.
                let slice = unsafe { std::slice::from_raw_parts(pkt.buf.cast::<u8>(), pkt.sz) };
                out.extend_from_slice(slice);
                if pkt.flags & VPX_FRAME_IS_KEY != 0 {
                    keyframe = true;
                }
            }
        }
        Ok((out, keyframe))
    }
}

impl Drop for VpxEncoder {
    fn drop(&mut self) {
        // SAFETY: `ctx` was initialized by `vpx_codec_enc_init_ver`.
        let _ = unsafe { (self.api.destroy)(self.ctx.as_mut_ptr().cast()) };
    }
}

fn encoder_iface(api: &Api, codec: VpxCodec) -> *const c_void {
    // SAFETY: `vp8_cx` and `vp9_cx` return static codec interface descriptors.
    unsafe {
        match codec {
            VpxCodec::Vp8 => (api.vp8_cx)(),
            VpxCodec::Vp9 => (api.vp9_cx)(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip_codec(codec: VpxCodec) {
        if !available() {
            return;
        }
        let (width, height) = (64usize, 48usize);
        let mut encoder = VpxEncoder::new(codec, width as u32, height as u32, 30, 300_000).unwrap();
        let mut decoder = VpxDecoder::new(codec).unwrap();
        let luma = vec![128u8; width * height];
        let cb = vec![100u8; (width / 2) * (height / 2)];
        let cr = vec![150u8; (width / 2) * (height / 2)];

        let (pkt0, key0) = encoder
            .encode_i420(&luma, &cb, &cr, width, width / 2, 0, true)
            .unwrap();
        assert!(key0, "first forced frame must be keyframe");
        assert_ne!(pkt0, []);

        encoder.set_bitrate(500_000).unwrap();
        let (pkt1, _) = encoder
            .encode_i420(&luma, &cb, &cr, width, width / 2, 1, false)
            .unwrap();
        assert_ne!(pkt1, []);

        let (pkt2, key2) = encoder
            .encode_i420(&luma, &cb, &cr, width, width / 2, 2, true)
            .unwrap();
        assert!(key2, "PLI forced frame must be keyframe");

        let mut frame_count = 0usize;
        for pkt in [&pkt0, &pkt1, &pkt2] {
            decoder
                .decode_each(pkt, |planes| {
                    assert_eq!((planes.luma.width, planes.luma.height), (64, 48));
                    frame_count += 1;
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(frame_count, 3);
    }

    #[test]
    fn vp8_encode_and_decode_roundtrip() {
        roundtrip_codec(VpxCodec::Vp8);
    }

    #[test]
    fn vp9_encode_and_decode_roundtrip() {
        roundtrip_codec(VpxCodec::Vp9);
    }

    #[test]
    fn encoder_rejects_odd_dimensions() {
        assert!(matches!(
            VpxEncoder::new(VpxCodec::Vp8, 63, 48, 30, 300_000),
            Err(VpxError::Dimensions(63, 48))
        ));
        assert!(matches!(
            VpxEncoder::new(VpxCodec::Vp9, 64, 47, 30, 300_000),
            Err(VpxError::Dimensions(64, 47))
        ));
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn enc_cfg_prefix_matches_64bit_linux_abi() {
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_threads), 4);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_w), 12);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_h), 16);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_timebase), 28);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_error_resilient), 36);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_lag_in_frames), 44);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, rc_end_usage), 72);
        assert_eq!(
            std::mem::offset_of!(VpxEncCfgPrefix, rc_target_bitrate),
            112
        );
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, kf_mode), 160);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, kf_max_dist), 168);
    }

    unsafe extern "C" fn stub_iface() -> *const c_void {
        ptr::null()
    }

    unsafe extern "C" fn stub_destroy(_ctx: *mut c_void) -> c_int {
        VPX_CODEC_OK
    }

    unsafe extern "C" fn stub_config_default(
        _iface: *const c_void,
        _cfg: *mut c_void,
        _usage: c_uint,
    ) -> c_int {
        VPX_CODEC_OK
    }

    unsafe extern "C" fn accept_only_abi<const TARGET: c_int>(
        _ctx: *mut c_void,
        _iface: *const c_void,
        _cfg: *const c_void,
        _flags: c_long,
        ver: c_int,
    ) -> c_int {
        if ver == TARGET {
            VPX_CODEC_OK
        } else {
            VPX_CODEC_ABI_MISMATCH
        }
    }

    fn stub_api_for_abi<const DEC: c_int, const ENC: c_int>(base: &Api) -> Api {
        Api {
            dec_abi: 0,
            enc_abi: 0,
            vp8_dx: stub_iface,
            vp9_dx: base.vp9_dx,
            vp8_cx: stub_iface,
            vp9_cx: base.vp9_cx,
            dec_init: accept_only_abi::<DEC>,
            decode: base.decode,
            get_frame: base.get_frame,
            enc_config_default: stub_config_default,
            enc_config_set: base.enc_config_set,
            enc_init: accept_only_abi::<ENC>,
            encode: base.encode,
            get_cx_data: base.get_cx_data,
            control: base.control,
            destroy: stub_destroy,
            error: base.error,
            _library: libloading::os::unix::Library::this().into(),
        }
    }

    #[test]
    fn abi_probe_rejects_unverified_decoder_and_encoder_versions() {
        let Ok(base) = api() else {
            return;
        };
        assert_eq!(
            probe_decoder_abi(&stub_api_for_abi::<12, 39>(base)).expect("dec 12"),
            12
        );
        assert!(probe_decoder_abi(&stub_api_for_abi::<11, 39>(base)).is_err());
        assert!(probe_decoder_abi(&stub_api_for_abi::<13, 39>(base)).is_err());

        assert_eq!(
            probe_encoder_abi(&stub_api_for_abi::<12, 25>(base)).expect("enc 25"),
            25
        );
        assert_eq!(
            probe_encoder_abi(&stub_api_for_abi::<12, 39>(base)).expect("enc 39"),
            39
        );
        assert!(probe_encoder_abi(&stub_api_for_abi::<12, 24>(base)).is_err());
        assert!(probe_encoder_abi(&stub_api_for_abi::<12, 40>(base)).is_err());
    }

    #[test]
    fn soname_list_pins_explicit_major_versions() {
        assert_ne!(LIBRARIES.as_slice(), [""; 0]);
        for name in LIBRARIES {
            let major = name
                .strip_prefix("libvpx.so.")
                .and_then(|suffix| suffix.parse::<u32>().ok());
            assert!(
                major.is_some_and(|ver| (7..=12).contains(&ver)),
                "unexpected libvpx SONAME: {name}"
            );
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn vpx_image_and_cx_packet_match_64bit_linux_abi() {
        assert_eq!(size_of::<VpxImage>(), 136);
        assert_eq!(std::mem::offset_of!(VpxImage, fmt), 0);
        assert_eq!(std::mem::offset_of!(VpxImage, cs), 4);
        assert_eq!(std::mem::offset_of!(VpxImage, range), 8);
        assert_eq!(std::mem::offset_of!(VpxImage, w), 12);
        assert_eq!(std::mem::offset_of!(VpxImage, h), 16);
        assert_eq!(std::mem::offset_of!(VpxImage, bit_depth), 20);
        assert_eq!(std::mem::offset_of!(VpxImage, d_w), 24);
        assert_eq!(std::mem::offset_of!(VpxImage, d_h), 28);
        assert_eq!(std::mem::offset_of!(VpxImage, r_w), 32);
        assert_eq!(std::mem::offset_of!(VpxImage, r_h), 36);
        assert_eq!(std::mem::offset_of!(VpxImage, x_chroma_shift), 40);
        assert_eq!(std::mem::offset_of!(VpxImage, y_chroma_shift), 44);
        assert_eq!(std::mem::offset_of!(VpxImage, planes), 48);
        assert_eq!(std::mem::offset_of!(VpxImage, stride), 80);
        assert_eq!(std::mem::offset_of!(VpxImage, bps), 96);
        assert_eq!(std::mem::offset_of!(VpxImage, user_priv), 104);
        assert_eq!(std::mem::offset_of!(VpxImage, img_data), 112);
        assert_eq!(std::mem::offset_of!(VpxImage, img_data_owner), 120);
        assert_eq!(std::mem::offset_of!(VpxImage, self_allocd), 124);
        assert_eq!(std::mem::offset_of!(VpxImage, fb_priv), 128);

        assert_eq!(std::mem::offset_of!(CxFramePacket, kind), 0);
        assert_eq!(std::mem::offset_of!(CxFramePacket, buf), 8);
        assert_eq!(std::mem::offset_of!(CxFramePacket, sz), 16);
        assert_eq!(std::mem::offset_of!(CxFramePacket, pts), 24);
        assert_eq!(std::mem::offset_of!(CxFramePacket, duration), 32);
        assert_eq!(std::mem::offset_of!(CxFramePacket, flags), 40);

        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_usage), 0);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_profile), 8);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_bit_depth), 20);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_input_bit_depth), 24);
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, g_pass), 40);
        assert_eq!(
            std::mem::offset_of!(VpxEncCfgPrefix, rc_twopass_stats_in),
            80
        );
        assert_eq!(
            std::mem::offset_of!(VpxEncCfgPrefix, rc_firstpass_mb_stats_in),
            96
        );
        assert_eq!(std::mem::offset_of!(VpxEncCfgPrefix, kf_min_dist), 164);
    }
}
