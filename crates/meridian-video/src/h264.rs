//! H.264 parameter-set, slice-header, POC, and DPB reference tracking for
//! Vulkan Video (`VK_KHR_video_decode_h264`). Supports Baseline, Main, and
//! High 8-bit 4:2:0 progressive streams (including 8x8dct, scaling lists,
//! B-frames, POC types 0/1/2, and MMCO reference marking).

use crate::{
    h265::Signal,
    nal::{Bits, unescape},
};

pub const NON_IDR: u8 = 1;
pub const IDR: u8 = 5;
pub const SPS: u8 = 7;
pub const PPS: u8 = 8;

const MAX_DPB: usize = 16;
/// Maximum slice NAL bytes unescaped when reading an H.264 slice header
/// (covers explicit weighted prediction tables and MMCO lists without copying
/// multi-megabyte slice payloads).
const MAX_SLICE_HEADER_BYTES: usize = 2048;

const DEFAULT_4X4_INTRA: [u8; 16] = [
    6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
];
const DEFAULT_4X4_INTER: [u8; 16] = [
    10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
];
const DEFAULT_8X8_INTRA: [u8; 64] = [
    6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25, 25,
    25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31,
    31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
];
const DEFAULT_8X8_INTER: [u8; 64] = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22, 22,
    22, 22, 22, 22, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27,
    27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum H264Error {
    #[error("an H.264 {0} ends too soon")]
    Short(&'static str),
    #[error("the H.264 stream uses {0}, which is not decoded here")]
    Unsupported(&'static str),
    #[error("an H.264 picture refers to parameter set {0}, which was never told")]
    NoParameterSet(u32),
    #[error("the H.264 stream's {0} is out of its range")]
    OutOfRange(&'static str),
}

#[must_use]
pub fn nal_type(unit: &[u8]) -> Option<u8> {
    unit.first().map(|&b| b & 0x1f)
}

#[must_use]
pub fn is_slice(kind: u8) -> bool {
    kind == NON_IDR || kind == IDR
}

fn within(value: u32, most: u32, name: &'static str) -> Result<u32, H264Error> {
    if value <= most {
        Ok(value)
    } else {
        Err(H264Error::OutOfRange(name))
    }
}

/// Custom or default scaling lists parsed from an SPS or PPS (zig-zag order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScalingLists {
    pub present_mask: u16,
    pub use_default_mask: u16,
    pub list_4x4: [[u8; 16]; 6],
    pub list_8x8: [[u8; 64]; 6],
}

impl Default for ScalingLists {
    fn default() -> Self {
        Self {
            present_mask: 0,
            use_default_mask: 0,
            list_4x4: [[16; 16]; 6],
            list_8x8: [[16; 64]; 6],
        }
    }
}

fn read_scaling_list(bits: &mut Bits<'_>, dst: &mut [u8]) -> Result<bool, H264Error> {
    let mut last_scale = 8i32;
    let mut next_scale = 8i32;
    for (idx, slot) in dst.iter_mut().enumerate() {
        if next_scale != 0 {
            let delta = bits
                .signed_golomb()
                .ok_or(H264Error::Short("scaling list"))?;
            if !(-128..=127).contains(&delta) {
                return Err(H264Error::OutOfRange("delta_scale"));
            }
            next_scale = (last_scale + delta).rem_euclid(256);
            if idx == 0 && next_scale == 0 {
                return Ok(true);
            }
        }
        *slot = if next_scale == 0 {
            last_scale as u8
        } else {
            next_scale as u8
        };
        last_scale = i32::from(*slot);
    }
    Ok(false)
}

fn fill_absent_scaling_list(lists: &mut ScalingLists, index: usize) {
    if index < 6 {
        lists.list_4x4[index] = match index {
            0 => DEFAULT_4X4_INTRA,
            3 => DEFAULT_4X4_INTER,
            _ => lists.list_4x4[index - 1],
        };
    } else {
        let idx = index - 6;
        lists.list_8x8[idx] = match idx {
            0 => DEFAULT_8X8_INTRA,
            1 => DEFAULT_8X8_INTER,
            _ => lists.list_8x8[idx - 2],
        };
    }
}

fn read_or_default_scaling_list(
    bits: &mut Bits<'_>,
    dst: &mut [u8],
    default: &[u8],
) -> Result<bool, H264Error> {
    let use_default = read_scaling_list(bits, dst)?;
    if use_default {
        dst.copy_from_slice(default);
    }
    Ok(use_default)
}

fn read_scaling_entry(
    bits: &mut Bits<'_>,
    lists: &mut ScalingLists,
    index: usize,
) -> Result<(), H264Error> {
    lists.present_mask |= 1u16 << index;
    let use_default = if index < 6 {
        let default = if index < 3 {
            &DEFAULT_4X4_INTRA
        } else {
            &DEFAULT_4X4_INTER
        };
        read_or_default_scaling_list(bits, &mut lists.list_4x4[index], default)?
    } else {
        let idx = index - 6;
        let default = if idx.is_multiple_of(2) {
            &DEFAULT_8X8_INTRA
        } else {
            &DEFAULT_8X8_INTER
        };
        read_or_default_scaling_list(bits, &mut lists.list_8x8[idx], default)?
    };
    if use_default {
        lists.use_default_mask |= 1u16 << index;
    }
    Ok(())
}

fn parse_scaling_lists(bits: &mut Bits<'_>, count: usize) -> Result<ScalingLists, H264Error> {
    let mut lists = ScalingLists::default();
    for i in 0..count {
        let present = bits.bit().ok_or(H264Error::Short("scaling list"))? == 1;
        if present {
            read_scaling_entry(bits, &mut lists, i)?;
        } else {
            fill_absent_scaling_list(&mut lists, i);
        }
    }
    Ok(lists)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sps {
    pub id: u8,
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    pub chroma_format_idc: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub qpprime_y_zero_transform_bypass: bool,
    pub scaling_lists: Option<ScalingLists>,
    pub log2_max_frame_num_minus4: u8,
    pub pic_order_cnt_type: u8,
    pub log2_max_pic_order_cnt_lsb_minus4: u8,
    pub delta_pic_order_always_zero: bool,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    pub offset_for_ref_frame: Vec<i32>,
    pub max_num_ref_frames: u8,
    pub gaps_in_frame_num_allowed: bool,
    pub pic_width_in_mbs_minus1: u32,
    pub pic_height_in_map_units_minus1: u32,
    pub frame_mbs_only: bool,
    pub mb_adaptive_frame_field: bool,
    pub direct_8x8_inference: bool,
    pub crop: Option<[u32; 4]>,
    pub signal: Signal,
    pub max_num_reorder_frames: Option<u8>,
    pub max_dec_frame_buffering: Option<u8>,
}

impl Sps {
    /// Coded width and height in luma samples (macroblock-aligned).
    #[must_use]
    pub fn coded_size(&self) -> (u32, u32) {
        let width = (self.pic_width_in_mbs_minus1 + 1) * 16;
        let height_mult = if self.frame_mbs_only { 16 } else { 32 };
        let height = (self.pic_height_in_map_units_minus1 + 1) * height_mult;
        (width, height)
    }

    /// Cropped display offset `(left, top)` in luma samples.
    #[must_use]
    pub fn crop_offset(&self) -> (u32, u32) {
        let Some([left, _, top, _]) = self.crop else {
            return (0, 0);
        };
        let unit_y = if self.frame_mbs_only { 2 } else { 4 };
        (left * 2, top * unit_y)
    }

    /// Cropped display size `(width, height)` in luma samples.
    #[must_use]
    pub fn shown_size(&self) -> (u32, u32) {
        let (coded_w, coded_h) = self.coded_size();
        let Some([left, right, top, bottom]) = self.crop else {
            return (coded_w, coded_h);
        };
        let unit_y = if self.frame_mbs_only { 2 } else { 4 };
        let shown_w = coded_w.saturating_sub((left + right) * 2).max(2);
        let shown_h = coded_h.saturating_sub((top + bottom) * unit_y).max(2);
        (shown_w, shown_h)
    }

    /// Number of DPB slots needed (active references + 1 for the picture being decoded).
    #[must_use]
    pub fn dpb_slots(&self) -> usize {
        let refs = usize::from(self.max_num_ref_frames)
            .max(usize::from(self.max_dec_frame_buffering.unwrap_or(0)));
        (refs + 1).clamp(2, MAX_DPB + 1)
    }

    /// Reorder queue depth for B-frames.
    #[must_use]
    pub fn reorder_depth(&self) -> usize {
        if self.profile_idc == 66 || self.pic_order_cnt_type == 2 {
            return 0;
        }
        if let Some(depth) = self.max_num_reorder_frames {
            return usize::from(depth).min(MAX_DPB);
        }
        usize::from(self.max_num_ref_frames).clamp(1, MAX_DPB)
    }
}

fn is_high_profile(profile_idc: u8) -> bool {
    matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    )
}

fn skip_hrd(bits: &mut Bits<'_>) -> Option<()> {
    let cpb_cnt_minus1 = bits.golomb()?;
    if cpb_cnt_minus1 > 31 {
        return None;
    }
    bits.skip(8)?; // bit_rate_scale + cpb_size_scale
    for _ in 0..=cpb_cnt_minus1 {
        bits.golomb()?;
        bits.golomb()?;
        bits.bit()?;
    }
    bits.skip(20)?; // 4 x 5-bit delay lengths
    Some(())
}

struct SpsHighProfile {
    chroma_format_idc: u8,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
    qpprime_y_zero_transform_bypass: bool,
    scaling_lists: Option<ScalingLists>,
}

impl Default for SpsHighProfile {
    fn default() -> Self {
        Self {
            chroma_format_idc: 1,
            bit_depth_luma_minus8: 0,
            bit_depth_chroma_minus8: 0,
            qpprime_y_zero_transform_bypass: false,
            scaling_lists: None,
        }
    }
}

fn parse_sps_high_profile(bits: &mut Bits<'_>) -> Result<SpsHighProfile, H264Error> {
    let chroma_format_idc = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        3,
        "chroma_format_idc",
    )? as u8;
    if chroma_format_idc == 3 {
        let _separate = bits.bit().ok_or(H264Error::Short("SPS"))?;
        return Err(H264Error::Unsupported("4:4:4 chroma"));
    }
    if chroma_format_idc != 1 {
        return Err(H264Error::Unsupported("non-4:2:0 chroma"));
    }
    let bit_depth_luma_minus8 = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        6,
        "bit_depth_luma_minus8",
    )? as u8;
    let bit_depth_chroma_minus8 = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        6,
        "bit_depth_chroma_minus8",
    )? as u8;
    if bit_depth_luma_minus8 != 0 || bit_depth_chroma_minus8 != 0 {
        return Err(H264Error::Unsupported("more than 8-bit H.264"));
    }
    let qpprime_y_zero_transform_bypass = bits.bit().ok_or(H264Error::Short("SPS"))? == 1;
    let scaling_lists = if bits.bit().ok_or(H264Error::Short("SPS"))? == 1 {
        Some(parse_scaling_lists(bits, 8)?)
    } else {
        None
    };
    Ok(SpsHighProfile {
        chroma_format_idc,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
        qpprime_y_zero_transform_bypass,
        scaling_lists,
    })
}

#[derive(Default)]
struct SpsPoc {
    poc_type: u8,
    log2_max_pic_order_cnt_lsb_minus4: u8,
    delta_pic_order_always_zero: bool,
    offset_for_non_ref_pic: i32,
    offset_for_top_to_bottom_field: i32,
    offset_for_ref_frame: Vec<i32>,
}

fn parse_sps_poc(bits: &mut Bits<'_>) -> Result<SpsPoc, H264Error> {
    let poc_type = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        2,
        "pic_order_cnt_type",
    )? as u8;
    let mut poc = SpsPoc {
        poc_type,
        ..SpsPoc::default()
    };
    match poc_type {
        0 => {
            poc.log2_max_pic_order_cnt_lsb_minus4 = within(
                bits.golomb().ok_or(H264Error::Short("SPS"))?,
                12,
                "log2_max_pic_order_cnt_lsb_minus4",
            )? as u8;
        }
        1 => {
            poc.delta_pic_order_always_zero = bits.bit().ok_or(H264Error::Short("SPS"))? == 1;
            poc.offset_for_non_ref_pic = bits.signed_golomb().ok_or(H264Error::Short("SPS"))?;
            poc.offset_for_top_to_bottom_field =
                bits.signed_golomb().ok_or(H264Error::Short("SPS"))?;
            let cycle_len = within(
                bits.golomb().ok_or(H264Error::Short("SPS"))?,
                255,
                "num_ref_frames_in_pic_order_cnt_cycle",
            )? as usize;
            poc.offset_for_ref_frame.reserve(cycle_len);
            for _ in 0..cycle_len {
                poc.offset_for_ref_frame
                    .push(bits.signed_golomb().ok_or(H264Error::Short("SPS"))?);
            }
        }
        _ => {}
    }
    Ok(poc)
}

fn parse_sps_crop(
    bits: &mut Bits<'_>,
    pic_width_in_mbs_minus1: u32,
    pic_height_in_map_units_minus1: u32,
    frame_mbs_only: bool,
) -> Result<Option<[u32; 4]>, H264Error> {
    if bits.bit().ok_or(H264Error::Short("SPS"))? != 1 {
        return Ok(None);
    }
    let left = bits.golomb().ok_or(H264Error::Short("SPS"))?;
    let right = bits.golomb().ok_or(H264Error::Short("SPS"))?;
    let top = bits.golomb().ok_or(H264Error::Short("SPS"))?;
    let bottom = bits.golomb().ok_or(H264Error::Short("SPS"))?;
    let coded_w = (pic_width_in_mbs_minus1 + 1) * 16;
    let coded_h = (pic_height_in_map_units_minus1 + 1) * if frame_mbs_only { 16 } else { 32 };
    let unit_y = if frame_mbs_only { 2u32 } else { 4u32 };
    let crop_w = left
        .checked_add(right)
        .and_then(|s| s.checked_mul(2))
        .ok_or(H264Error::OutOfRange("frame_crop"))?;
    let crop_h = top
        .checked_add(bottom)
        .and_then(|s| s.checked_mul(unit_y))
        .ok_or(H264Error::OutOfRange("frame_crop"))?;
    if crop_w >= coded_w || crop_h >= coded_h {
        return Err(H264Error::OutOfRange("frame_crop"));
    }
    Ok(Some([left, right, top, bottom]))
}

#[derive(Clone, Copy)]
struct SpsGeometry {
    max_num_ref_frames: u8,
    gaps_in_frame_num_allowed: bool,
    pic_width_in_mbs_minus1: u32,
    pic_height_in_map_units_minus1: u32,
    frame_mbs_only: bool,
    mb_adaptive_frame_field: bool,
    direct_8x8_inference: bool,
    crop: Option<[u32; 4]>,
    signal: Signal,
    max_num_reorder_frames: Option<u8>,
    max_dec_frame_buffering: Option<u8>,
}

fn parse_sps_geometry(bits: &mut Bits<'_>) -> Result<SpsGeometry, H264Error> {
    let max_num_ref_frames = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        MAX_DPB as u32,
        "max_num_ref_frames",
    )? as u8;
    let gaps_in_frame_num_allowed = bits.bit().ok_or(H264Error::Short("SPS"))? == 1;
    let pic_width_in_mbs_minus1 = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        1023,
        "pic_width_in_mbs_minus1",
    )?;
    let pic_height_in_map_units_minus1 = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        1023,
        "pic_height_in_map_units_minus1",
    )?;
    let frame_mbs_only = bits.bit().ok_or(H264Error::Short("SPS"))? == 1;
    let mb_adaptive_frame_field =
        !frame_mbs_only && bits.bit().ok_or(H264Error::Short("SPS"))? == 1;
    let direct_8x8_inference = bits.bit().ok_or(H264Error::Short("SPS"))? == 1;
    let crop = parse_sps_crop(
        bits,
        pic_width_in_mbs_minus1,
        pic_height_in_map_units_minus1,
        frame_mbs_only,
    )?;
    let mut signal = Signal::default();
    let mut max_num_reorder_frames = None;
    let mut max_dec_frame_buffering = None;
    if bits.bit() == Some(1) {
        // VUI parameters: parse best-effort without rejecting minor trailing quirks.
        let _ = parse_vui(
            bits,
            &mut signal,
            &mut max_num_reorder_frames,
            &mut max_dec_frame_buffering,
        );
    }
    Ok(SpsGeometry {
        max_num_ref_frames,
        gaps_in_frame_num_allowed,
        pic_width_in_mbs_minus1,
        pic_height_in_map_units_minus1,
        frame_mbs_only,
        mb_adaptive_frame_field,
        direct_8x8_inference,
        crop,
        signal,
        max_num_reorder_frames,
        max_dec_frame_buffering,
    })
}

/// Parses an H.264 Sequence Parameter Set NAL unit (starting at the 1-byte NAL header).
///
/// # Errors
/// When the SPS is truncated, out of range, or uses unsupported chroma/bit depth.
pub fn parse_sps(unit: &[u8]) -> Result<Sps, H264Error> {
    if nal_type(unit) != Some(SPS) {
        return Err(H264Error::Short("sequence parameter set"));
    }
    let rbsp = unescape(unit.get(1..).ok_or(H264Error::Short("SPS"))?);
    let mut bits = Bits::new(&rbsp);
    let profile_idc = bits.read(8).ok_or(H264Error::Short("SPS"))? as u8;
    let constraint_flags = bits.read(6).ok_or(H264Error::Short("SPS"))? as u8;
    bits.skip(2).ok_or(H264Error::Short("SPS"))?;
    let level_idc = bits.read(8).ok_or(H264Error::Short("SPS"))? as u8;
    let id = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        31,
        "seq_parameter_set_id",
    )? as u8;
    let high = if is_high_profile(profile_idc) {
        parse_sps_high_profile(&mut bits)?
    } else {
        SpsHighProfile::default()
    };
    let log2_max_frame_num_minus4 = within(
        bits.golomb().ok_or(H264Error::Short("SPS"))?,
        12,
        "log2_max_frame_num_minus4",
    )? as u8;
    let poc = parse_sps_poc(&mut bits)?;
    let geom = parse_sps_geometry(&mut bits)?;
    Ok(build_sps(
        (
            id,
            profile_idc,
            constraint_flags,
            level_idc,
            log2_max_frame_num_minus4,
        ),
        high,
        poc,
        geom,
    ))
}

fn build_sps(
    (id, profile_idc, constraint_flags, level_idc, log2_max_frame_num_minus4): (u8, u8, u8, u8, u8),
    high: SpsHighProfile,
    poc: SpsPoc,
    geom: SpsGeometry,
) -> Sps {
    Sps {
        id,
        profile_idc,
        constraint_flags,
        level_idc,
        chroma_format_idc: high.chroma_format_idc,
        bit_depth_luma_minus8: high.bit_depth_luma_minus8,
        bit_depth_chroma_minus8: high.bit_depth_chroma_minus8,
        qpprime_y_zero_transform_bypass: high.qpprime_y_zero_transform_bypass,
        scaling_lists: high.scaling_lists,
        log2_max_frame_num_minus4,
        pic_order_cnt_type: poc.poc_type,
        log2_max_pic_order_cnt_lsb_minus4: poc.log2_max_pic_order_cnt_lsb_minus4,
        delta_pic_order_always_zero: poc.delta_pic_order_always_zero,
        offset_for_non_ref_pic: poc.offset_for_non_ref_pic,
        offset_for_top_to_bottom_field: poc.offset_for_top_to_bottom_field,
        offset_for_ref_frame: poc.offset_for_ref_frame,
        max_num_ref_frames: geom.max_num_ref_frames,
        gaps_in_frame_num_allowed: geom.gaps_in_frame_num_allowed,
        pic_width_in_mbs_minus1: geom.pic_width_in_mbs_minus1,
        pic_height_in_map_units_minus1: geom.pic_height_in_map_units_minus1,
        frame_mbs_only: geom.frame_mbs_only,
        mb_adaptive_frame_field: geom.mb_adaptive_frame_field,
        direct_8x8_inference: geom.direct_8x8_inference,
        crop: geom.crop,
        signal: geom.signal,
        max_num_reorder_frames: geom.max_num_reorder_frames,
        max_dec_frame_buffering: geom.max_dec_frame_buffering,
    }
}

fn parse_vui(
    bits: &mut Bits<'_>,
    signal: &mut Signal,
    max_num_reorder_frames: &mut Option<u8>,
    max_dec_frame_buffering: &mut Option<u8>,
) -> Option<()> {
    if bits.bit()? == 1 {
        let aspect_ratio_idc = bits.read(8)?;
        if aspect_ratio_idc == 255 {
            bits.skip(32)?;
        }
    }
    if bits.bit()? == 1 {
        bits.bit()?;
    }
    if bits.bit()? == 1 {
        bits.skip(3)?; // video_format
        signal.full_range = bits.bit()? == 1;
        if bits.bit()? == 1 {
            bits.skip(16)?; // colour_primaries + transfer_characteristics
            signal.matrix = bits.read(8)? as u8;
        }
    }
    if bits.bit()? == 1 {
        bits.golomb()?;
        bits.golomb()?;
    }
    if bits.bit()? == 1 {
        bits.skip(65)?; // num_units_in_tick + time_scale + fixed_frame_rate_flag
    }
    let nal_hrd = bits.bit()? == 1;
    if nal_hrd {
        skip_hrd(bits)?;
    }
    let vcl_hrd = bits.bit()? == 1;
    if vcl_hrd {
        skip_hrd(bits)?;
    }
    if nal_hrd || vcl_hrd {
        bits.bit()?;
    }
    bits.bit()?; // pic_struct_present_flag
    if bits.bit()? == 1 {
        bits.bit()?; // motion_vectors_over_pic_boundaries_flag
        bits.golomb()?; // max_bytes_per_pic_denom
        bits.golomb()?; // max_bits_per_mb_denom
        bits.golomb()?; // log2_max_mv_length_horizontal
        bits.golomb()?; // log2_max_mv_length_vertical
        let reorder = bits.golomb()?;
        let buffering = bits.golomb()?;
        *max_num_reorder_frames = u8::try_from(reorder).ok();
        *max_dec_frame_buffering = u8::try_from(buffering).ok();
    }
    Some(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pps {
    pub id: u8,
    pub sps_id: u8,
    pub entropy_coding_mode: bool,
    pub bottom_field_pic_order_in_frame_present: bool,
    pub num_ref_idx_l0_default_active_minus1: u8,
    pub num_ref_idx_l1_default_active_minus1: u8,
    pub weighted_pred: bool,
    pub weighted_bipred_idc: u8,
    pub pic_init_qp_minus26: i8,
    pub pic_init_qs_minus26: i8,
    pub chroma_qp_index_offset: i8,
    pub second_chroma_qp_index_offset: i8,
    pub deblocking_filter_control_present: bool,
    pub constrained_intra_pred: bool,
    pub redundant_pic_cnt_present: bool,
    pub transform_8x8_mode: bool,
    pub scaling_lists: Option<ScalingLists>,
}

/// Parses an H.264 Picture Parameter Set NAL unit (starting at the 1-byte NAL header).
///
/// # Errors
/// When the PPS is truncated, out of range, or uses slice groups (FMO).
pub fn parse_pps(unit: &[u8]) -> Result<Pps, H264Error> {
    if nal_type(unit) != Some(PPS) {
        return Err(H264Error::Short("picture parameter set"));
    }
    let rbsp = unescape(unit.get(1..).ok_or(H264Error::Short("PPS"))?);
    let mut bits = Bits::new(&rbsp);

    let id = within(
        bits.golomb().ok_or(H264Error::Short("PPS"))?,
        255,
        "pic_parameter_set_id",
    )? as u8;
    let sps_id = within(
        bits.golomb().ok_or(H264Error::Short("PPS"))?,
        31,
        "seq_parameter_set_id",
    )? as u8;
    let entropy_coding_mode = bits.bit().ok_or(H264Error::Short("PPS"))? == 1;
    let bottom_field_pic_order_in_frame_present = bits.bit().ok_or(H264Error::Short("PPS"))? == 1;
    let num_slice_groups_minus1 = bits.golomb().ok_or(H264Error::Short("PPS"))?;
    if num_slice_groups_minus1 != 0 {
        return Err(H264Error::Unsupported("slice groups (FMO)"));
    }
    let num_ref_idx_l0_default_active_minus1 = within(
        bits.golomb().ok_or(H264Error::Short("PPS"))?,
        31,
        "num_ref_idx_l0_default_active_minus1",
    )? as u8;
    let num_ref_idx_l1_default_active_minus1 = within(
        bits.golomb().ok_or(H264Error::Short("PPS"))?,
        31,
        "num_ref_idx_l1_default_active_minus1",
    )? as u8;
    let weighted_pred = bits.bit().ok_or(H264Error::Short("PPS"))? == 1;
    let weighted_bipred_idc = bits.read(2).ok_or(H264Error::Short("PPS"))? as u8;
    let init_qp_minus26 = i8::try_from(bits.signed_golomb().ok_or(H264Error::Short("PPS"))?)
        .map_err(|_| H264Error::OutOfRange("pic_init_qp_minus26"))?;
    let slice_init_qs_minus26 = i8::try_from(bits.signed_golomb().ok_or(H264Error::Short("PPS"))?)
        .map_err(|_| H264Error::OutOfRange("pic_init_qs_minus26"))?;
    let chroma_qp_index_offset = i8::try_from(bits.signed_golomb().ok_or(H264Error::Short("PPS"))?)
        .map_err(|_| H264Error::OutOfRange("chroma_qp_index_offset"))?;
    let deblocking_filter_control_present = bits.bit().ok_or(H264Error::Short("PPS"))? == 1;
    let constrained_intra_pred = bits.bit().ok_or(H264Error::Short("PPS"))? == 1;
    let redundant_pic_cnt_present = bits.bit().ok_or(H264Error::Short("PPS"))? == 1;

    let mut transform_8x8_mode = false;
    let mut scaling_lists = None;
    let mut second_chroma_qp_index_offset = chroma_qp_index_offset;
    if bits.more_rbsp_data() {
        transform_8x8_mode = bits.bit().ok_or(H264Error::Short("PPS ext"))? == 1;
        if bits.bit().ok_or(H264Error::Short("PPS ext"))? == 1 {
            let count = if transform_8x8_mode { 8 } else { 6 };
            scaling_lists = Some(parse_scaling_lists(&mut bits, count)?);
        }
        second_chroma_qp_index_offset =
            i8::try_from(bits.signed_golomb().ok_or(H264Error::Short("PPS ext"))?)
                .map_err(|_| H264Error::OutOfRange("second_chroma_qp_index_offset"))?;
    }

    Ok(Pps {
        id,
        sps_id,
        entropy_coding_mode,
        bottom_field_pic_order_in_frame_present,
        num_ref_idx_l0_default_active_minus1,
        num_ref_idx_l1_default_active_minus1,
        weighted_pred,
        weighted_bipred_idc,
        pic_init_qp_minus26: init_qp_minus26,
        pic_init_qs_minus26: slice_init_qs_minus26,
        chroma_qp_index_offset,
        second_chroma_qp_index_offset,
        deblocking_filter_control_present,
        constrained_intra_pred,
        redundant_pic_cnt_present,
        transform_8x8_mode,
        scaling_lists,
    })
}

/// Memory management control operation parsed from `dec_ref_pic_marking`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mmco {
    /// Op 1: mark short-term reference picture unused for reference.
    UnusedShortTerm { difference_of_pic_nums_minus1: u32 },
    /// Op 2: mark long-term reference picture unused for reference.
    UnusedLongTerm { long_term_pic_num: u32 },
    /// Op 3: assign long-term frame index to a short-term reference picture.
    AssignLongTerm {
        difference_of_pic_nums_minus1: u32,
        long_term_frame_idx: u32,
    },
    /// Op 4: set max long-term frame index (`max_plus1 == 0` removes all long-term refs).
    MaxLongTerm { max_long_term_frame_idx_plus1: u32 },
    /// Op 5: mark all reference pictures unused and reset POC and `frame_num`.
    ClearAll,
    /// Op 6: mark the current picture as a long-term reference.
    MarkCurrentLongTerm { long_term_frame_idx: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceHeader {
    pub nal_ref_idc: u8,
    pub is_idr: bool,
    pub slice_type: u8,
    pub pps_id: u8,
    pub frame_num: u16,
    pub idr_pic_id: u16,
    pub pic_order_cnt_lsb: u32,
    pub delta_pic_order_cnt: [i32; 2],
    pub long_term_reference_flag: bool,
    pub mmco: Vec<Mmco>,
}

impl SliceHeader {
    #[must_use]
    pub fn is_reference(&self) -> bool {
        self.nal_ref_idc != 0
    }

    #[must_use]
    pub fn is_intra(&self) -> bool {
        self.slice_type == 2 || self.slice_type == 4
    }

    #[must_use]
    pub fn has_mmco5(&self) -> bool {
        self.mmco.contains(&Mmco::ClearAll)
    }
}

fn skip_ref_list_mod(bits: &mut Bits<'_>) -> Option<()> {
    if bits.bit()? != 1 {
        return Some(());
    }
    loop {
        match bits.golomb()? {
            0..=2 => {
                bits.golomb()?;
            }
            3 => return Some(()),
            _ => return None,
        }
    }
}

fn skip_ref_pic_list_modification(bits: &mut Bits<'_>, slice_type: u8) -> Option<()> {
    if matches!(slice_type, 0 | 1 | 3) {
        skip_ref_list_mod(bits)?;
    }
    if slice_type == 1 {
        skip_ref_list_mod(bits)?;
    }
    Some(())
}

fn skip_pred_weight_list(bits: &mut Bits<'_>, active_minus1: u32) -> Option<()> {
    for _ in 0..=active_minus1 {
        if bits.bit()? == 1 {
            bits.signed_golomb()?;
            bits.signed_golomb()?;
        }
        if bits.bit()? == 1 {
            for _ in 0..2 {
                bits.signed_golomb()?;
                bits.signed_golomb()?;
            }
        }
    }
    Some(())
}

fn skip_pred_weight_table(
    bits: &mut Bits<'_>,
    slice_type: u8,
    l0_active_minus1: u32,
    l1_active_minus1: u32,
) -> Option<()> {
    bits.golomb()?; // luma_log2_weight_denom
    bits.golomb()?; // chroma_log2_weight_denom (4:2:0)
    skip_pred_weight_list(bits, l0_active_minus1)?;
    if slice_type == 1 {
        skip_pred_weight_list(bits, l1_active_minus1)?;
    }
    Some(())
}

fn parse_slice_poc(
    bits: &mut Bits<'_>,
    sps: &Sps,
    pps: &Pps,
) -> Result<(u32, [i32; 2]), H264Error> {
    let mut pic_order_cnt_lsb = 0u32;
    let mut delta_pic_order_cnt = [0i32; 2];
    match sps.pic_order_cnt_type {
        0 => {
            let poc_bits = u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4;
            pic_order_cnt_lsb = bits.read(poc_bits).ok_or(H264Error::Short("slice"))?;
            if pps.bottom_field_pic_order_in_frame_present {
                let _delta_bottom = bits.signed_golomb().ok_or(H264Error::Short("slice"))?;
            }
        }
        1 if !sps.delta_pic_order_always_zero => {
            delta_pic_order_cnt[0] = bits.signed_golomb().ok_or(H264Error::Short("slice"))?;
            if pps.bottom_field_pic_order_in_frame_present {
                delta_pic_order_cnt[1] = bits.signed_golomb().ok_or(H264Error::Short("slice"))?;
            }
        }
        _ => {}
    }
    Ok((pic_order_cnt_lsb, delta_pic_order_cnt))
}

fn parse_mmco_op(bits: &mut Bits<'_>, op: u32) -> Result<Mmco, H264Error> {
    match op {
        1 => Ok(Mmco::UnusedShortTerm {
            difference_of_pic_nums_minus1: within(
                bits.golomb().ok_or(H264Error::Short("slice mmco 1"))?,
                65_535,
                "difference_of_pic_nums_minus1",
            )?,
        }),
        2 => Ok(Mmco::UnusedLongTerm {
            long_term_pic_num: within(
                bits.golomb().ok_or(H264Error::Short("slice mmco 2"))?,
                65_535,
                "long_term_pic_num",
            )?,
        }),
        3 => Ok(Mmco::AssignLongTerm {
            difference_of_pic_nums_minus1: within(
                bits.golomb().ok_or(H264Error::Short("slice mmco 3"))?,
                65_535,
                "difference_of_pic_nums_minus1",
            )?,
            long_term_frame_idx: within(
                bits.golomb().ok_or(H264Error::Short("slice mmco 3"))?,
                MAX_DPB as u32,
                "long_term_frame_idx",
            )?,
        }),
        4 => Ok(Mmco::MaxLongTerm {
            max_long_term_frame_idx_plus1: within(
                bits.golomb().ok_or(H264Error::Short("slice mmco 4"))?,
                (MAX_DPB + 1) as u32,
                "max_long_term_frame_idx_plus1",
            )?,
        }),
        5 => Ok(Mmco::ClearAll),
        6 => Ok(Mmco::MarkCurrentLongTerm {
            long_term_frame_idx: within(
                bits.golomb().ok_or(H264Error::Short("slice mmco 6"))?,
                MAX_DPB as u32,
                "long_term_frame_idx",
            )?,
        }),
        _ => Err(H264Error::OutOfRange("memory_management_control_operation")),
    }
}

fn parse_dec_ref_pic_marking(
    bits: &mut Bits<'_>,
    is_idr: bool,
) -> Result<(bool, Vec<Mmco>), H264Error> {
    if is_idr {
        let _no_output_of_prior_pics = bits.bit().ok_or(H264Error::Short("slice marking"))?;
        let long_term = bits.bit().ok_or(H264Error::Short("slice marking"))? == 1;
        return Ok((long_term, Vec::new()));
    }
    let mut mmco = Vec::new();
    if bits.bit().ok_or(H264Error::Short("slice marking"))? != 1 {
        return Ok((false, mmco));
    }
    for _ in 0..64 {
        let op = bits.golomb().ok_or(H264Error::Short("slice mmco"))?;
        if op == 0 {
            break;
        }
        mmco.push(parse_mmco_op(bits, op)?);
    }
    Ok((false, mmco))
}

/// Parses an H.264 slice header NAL unit (IDR = 5 or non-IDR = 1).
///
/// # Errors
/// When the slice header is truncated, references an unknown PPS/SPS, or uses
/// interlaced field coding.
pub fn parse_slice(
    unit: &[u8],
    of_picture: impl Fn(u32) -> Option<(Pps, Sps)>,
) -> Result<SliceHeader, H264Error> {
    let first = *unit.first().ok_or(H264Error::Short("slice"))?;
    let nal_ref_idc = (first >> 5) & 3;
    let kind = first & 0x1f;
    if !is_slice(kind) {
        return Err(H264Error::Short("slice"));
    }
    let is_idr = kind == IDR;
    let head = &unit[1..unit.len().min(1 + MAX_SLICE_HEADER_BYTES)];
    let rbsp = unescape(head);
    let mut bits = Bits::new(&rbsp);

    let _first_mb_in_slice = bits.golomb().ok_or(H264Error::Short("slice"))?;
    let slice_type = (bits.golomb().ok_or(H264Error::Short("slice"))? % 5) as u8;
    let pps_id = bits.golomb().ok_or(H264Error::Short("slice"))?;
    let (pps, sps) = of_picture(pps_id).ok_or(H264Error::NoParameterSet(pps_id))?;

    let frame_num_bits = u32::from(sps.log2_max_frame_num_minus4) + 4;
    let frame_num = bits.read(frame_num_bits).ok_or(H264Error::Short("slice"))? as u16;
    if !sps.frame_mbs_only && bits.bit().ok_or(H264Error::Short("slice"))? == 1 {
        return Err(H264Error::Unsupported("interlaced field pictures"));
    }
    let idr_pic_id = if is_idr {
        within(
            bits.golomb().ok_or(H264Error::Short("slice"))?,
            65_535,
            "idr_pic_id",
        )? as u16
    } else {
        0
    };
    let (pic_order_cnt_lsb, delta_pic_order_cnt) = parse_slice_poc(&mut bits, &sps, &pps)?;
    skip_slice_pred_tables(&mut bits, slice_type, &pps)?;
    let (long_term_reference_flag, mmco) = if nal_ref_idc != 0 {
        parse_dec_ref_pic_marking(&mut bits, is_idr)?
    } else {
        (false, Vec::new())
    };

    Ok(SliceHeader {
        nal_ref_idc,
        is_idr,
        slice_type,
        pps_id: pps.id,
        frame_num,
        idr_pic_id,
        pic_order_cnt_lsb,
        delta_pic_order_cnt,
        long_term_reference_flag,
        mmco,
    })
}

fn skip_slice_pred_tables(bits: &mut Bits<'_>, slice_type: u8, pps: &Pps) -> Result<(), H264Error> {
    if pps.redundant_pic_cnt_present {
        bits.golomb().ok_or(H264Error::Short("slice"))?;
    }
    if slice_type == 1 {
        bits.bit().ok_or(H264Error::Short("slice"))?; // direct_spatial_mv_pred_flag
    }
    let (l0_active_minus1, l1_active_minus1) = parse_ref_idx_overrides(bits, slice_type, pps)?;
    skip_ref_pic_list_modification(bits, slice_type)
        .ok_or(H264Error::Short("slice ref list mod"))?;
    if (pps.weighted_pred && matches!(slice_type, 0 | 3))
        || (pps.weighted_bipred_idc == 1 && slice_type == 1)
    {
        skip_pred_weight_table(bits, slice_type, l0_active_minus1, l1_active_minus1)
            .ok_or(H264Error::Short("slice pred weight"))?;
    }
    Ok(())
}

fn parse_ref_idx_overrides(
    bits: &mut Bits<'_>,
    slice_type: u8,
    pps: &Pps,
) -> Result<(u32, u32), H264Error> {
    let mut l0 = u32::from(pps.num_ref_idx_l0_default_active_minus1);
    let mut l1 = u32::from(pps.num_ref_idx_l1_default_active_minus1);
    if matches!(slice_type, 0 | 1 | 3) && bits.bit().ok_or(H264Error::Short("slice"))? == 1 {
        l0 = within(
            bits.golomb().ok_or(H264Error::Short("slice"))?,
            31,
            "num_ref_idx_l0_active_minus1",
        )?;
        if slice_type == 1 {
            l1 = within(
                bits.golomb().ok_or(H264Error::Short("slice"))?,
                31,
                "num_ref_idx_l1_active_minus1",
            )?;
        }
    }
    Ok((l0, l1))
}

/// One reference currently resident in the H.264 DPB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptRef {
    pub slot: u8,
    pub frame_num: u16,
    pub long_term_frame_idx: u16,
    pub poc: i32,
    pub long_term: bool,
}

/// DPB snapshot and assigned slot for decoding the current H.264 picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureReferences {
    pub slot: u8,
    pub poc: i32,
    pub frame_num: u16,
    pub long_term_frame_idx: u16,
    pub is_idr: bool,
    pub is_reference: bool,
    pub is_intra: bool,
    pub long_term: bool,
    /// References active in the DPB while decoding this picture.
    pub kept: Vec<KeptRef>,
}

/// Tracks H.264 POC state and DPB slots across frames.
#[derive(Default)]
pub struct References {
    kept: Vec<KeptRef>,
    prev_poc_msb: i32,
    prev_poc_lsb: i32,
    prev_frame_num: u32,
    prev_frame_num_offset: i32,
    max_long_term_frame_idx: Option<u32>,
}

impl References {
    /// Computes POC, chooses a free DPB slot, snapshots active references for the
    /// current decode command, and applies post-decode DPB marking.
    pub fn picture(
        &mut self,
        header: &SliceHeader,
        sps: &Sps,
        slot_count: usize,
    ) -> Option<PictureReferences> {
        let max_frame_num = 1i32 << (u32::from(sps.log2_max_frame_num_minus4) + 4);
        let poc = self.compute_poc(header, sps, max_frame_num);

        // An IDR clears prior references before decoding this picture.
        if header.is_idr {
            self.kept.clear();
            self.max_long_term_frame_idx = header.long_term_reference_flag.then_some(0);
        }

        // Pick a DPB slot not currently occupied by an active reference; if all
        // slots are occupied, evict before snapshotting `active_refs` so the
        // setup slot never collides with an active reference slot.
        let slot = (0..slot_count)
            .find(|&candidate| {
                !self
                    .kept
                    .iter()
                    .any(|entry| usize::from(entry.slot) == candidate)
            })
            .or_else(|| {
                self.evict_oldest_short_term(i32::from(header.frame_num), max_frame_num)
                    .map(usize::from)
            })? as u8;

        let active_refs = self.kept.clone();
        let (current_long_term, current_lt_idx) = if header.is_reference() {
            self.mark_reference(header, sps, slot, poc, max_frame_num)
        } else {
            (false, 0)
        };
        self.update_poc_state(header, sps, poc);

        Some(PictureReferences {
            slot,
            poc,
            frame_num: header.frame_num,
            long_term_frame_idx: current_lt_idx,
            is_idr: header.is_idr,
            is_reference: header.is_reference(),
            is_intra: header.is_intra(),
            long_term: current_long_term,
            kept: active_refs,
        })
    }

    fn mark_reference(
        &mut self,
        header: &SliceHeader,
        sps: &Sps,
        slot: u8,
        poc: i32,
        max_frame_num: i32,
    ) -> (bool, u16) {
        let mut current_long_term = false;
        let mut current_lt_idx = 0u16;
        if header.is_idr {
            current_long_term = header.long_term_reference_flag;
        } else if !header.mmco.is_empty() {
            for &op in &header.mmco {
                self.apply_mmco(
                    op,
                    header.frame_num,
                    max_frame_num,
                    &mut current_long_term,
                    &mut current_lt_idx,
                );
            }
        } else {
            let max_refs = usize::from(sps.max_num_ref_frames).max(1);
            while self.kept.len() >= max_refs
                && self
                    .evict_oldest_short_term(i32::from(header.frame_num), max_frame_num)
                    .is_some()
            {}
        }
        let stored_poc = if header.has_mmco5() { 0 } else { poc };
        let stored_frame_num = if header.has_mmco5() {
            0
        } else {
            header.frame_num
        };
        self.kept.retain(|r| r.slot != slot);
        self.kept.push(KeptRef {
            slot,
            frame_num: stored_frame_num,
            long_term_frame_idx: current_lt_idx,
            poc: stored_poc,
            long_term: current_long_term,
        });
        (current_long_term, current_lt_idx)
    }

    fn drop_long_term(&mut self, index: u32) {
        self.kept
            .retain(|r| !r.long_term || u32::from(r.long_term_frame_idx) != index);
    }

    fn assign_long_term(&mut self, target: u16, long_term_frame_idx: u32) {
        self.drop_long_term(long_term_frame_idx);
        if let Some(entry) = self
            .kept
            .iter_mut()
            .find(|r| !r.long_term && r.frame_num == target)
        {
            entry.long_term = true;
            entry.long_term_frame_idx = long_term_frame_idx as u16;
        }
    }

    fn apply_mmco(
        &mut self,
        op: Mmco,
        frame_num: u16,
        max_frame_num: i32,
        current_long_term: &mut bool,
        current_lt_idx: &mut u16,
    ) {
        let short_term_target = |diff: u32| -> u16 {
            (i64::from(frame_num) - (i64::from(diff) + 1)).rem_euclid(i64::from(max_frame_num))
                as u16
        };
        match op {
            Mmco::UnusedShortTerm {
                difference_of_pic_nums_minus1,
            } => {
                let target = short_term_target(difference_of_pic_nums_minus1);
                self.kept.retain(|r| r.long_term || r.frame_num != target);
            }
            Mmco::UnusedLongTerm { long_term_pic_num } => self.drop_long_term(long_term_pic_num),
            Mmco::AssignLongTerm {
                difference_of_pic_nums_minus1,
                long_term_frame_idx,
            } => self.assign_long_term(
                short_term_target(difference_of_pic_nums_minus1),
                long_term_frame_idx,
            ),
            Mmco::MaxLongTerm {
                max_long_term_frame_idx_plus1,
            } => {
                self.max_long_term_frame_idx = max_long_term_frame_idx_plus1.checked_sub(1);
                self.kept.retain(|r| {
                    !r.long_term
                        || self
                            .max_long_term_frame_idx
                            .is_some_and(|max| u32::from(r.long_term_frame_idx) <= max)
                });
            }
            Mmco::ClearAll => {
                self.kept.clear();
                self.max_long_term_frame_idx = None;
            }
            Mmco::MarkCurrentLongTerm {
                long_term_frame_idx,
            } => {
                self.drop_long_term(long_term_frame_idx);
                *current_long_term = true;
                *current_lt_idx = long_term_frame_idx as u16;
            }
        }
    }

    fn update_poc_state(&mut self, header: &SliceHeader, sps: &Sps, poc: i32) {
        if header.has_mmco5() {
            self.prev_poc_msb = 0;
            self.prev_poc_lsb = 0;
            self.prev_frame_num = 0;
            self.prev_frame_num_offset = 0;
            return;
        }
        if header.is_reference() && sps.pic_order_cnt_type == 0 {
            let max_poc_lsb = 1i32 << (u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4);
            self.prev_poc_lsb = header.pic_order_cnt_lsb.cast_signed() % max_poc_lsb;
            self.prev_poc_msb = poc.wrapping_sub(self.prev_poc_lsb);
        }
        self.prev_frame_num = u32::from(header.frame_num);
    }

    fn next_frame_num_offset(&mut self, frame_num: u16, max_frame_num: i32) -> i32 {
        let offset = if u32::from(frame_num) < self.prev_frame_num {
            self.prev_frame_num_offset.wrapping_add(max_frame_num)
        } else {
            self.prev_frame_num_offset
        };
        self.prev_frame_num_offset = offset;
        offset
    }

    fn compute_poc(&mut self, header: &SliceHeader, sps: &Sps, max_frame_num: i32) -> i32 {
        if header.is_idr {
            self.prev_poc_msb = 0;
            self.prev_poc_lsb = 0;
            self.prev_frame_num = 0;
            self.prev_frame_num_offset = 0;
            return 0;
        }
        match sps.pic_order_cnt_type {
            0 => {
                let max_poc_lsb = 1i32 << (u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4);
                let lsb = header.pic_order_cnt_lsb.cast_signed();
                let msb = if lsb < self.prev_poc_lsb && (self.prev_poc_lsb - lsb) >= max_poc_lsb / 2
                {
                    self.prev_poc_msb.wrapping_add(max_poc_lsb)
                } else if lsb > self.prev_poc_lsb && (lsb - self.prev_poc_lsb) > max_poc_lsb / 2 {
                    self.prev_poc_msb.wrapping_sub(max_poc_lsb)
                } else {
                    self.prev_poc_msb
                };
                msb.wrapping_add(lsb)
            }
            1 => {
                let frame_num_offset = self.next_frame_num_offset(header.frame_num, max_frame_num);
                compute_poc_type1(header, sps, frame_num_offset)
            }
            _ => {
                let frame_num_offset = self.next_frame_num_offset(header.frame_num, max_frame_num);
                let abs_frame_num = frame_num_offset.wrapping_add(i32::from(header.frame_num));
                if header.is_reference() {
                    abs_frame_num.wrapping_mul(2)
                } else {
                    abs_frame_num.wrapping_mul(2).wrapping_sub(1)
                }
            }
        }
    }

    fn evict_oldest_short_term(
        &mut self,
        current_frame_num: i32,
        max_frame_num: i32,
    ) -> Option<u8> {
        let idx = self
            .kept
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.long_term)
            .min_by_key(|(_, entry)| {
                let f = i32::from(entry.frame_num);
                if f > current_frame_num {
                    f - max_frame_num
                } else {
                    f
                }
            })
            .map(|(i, _)| i)?;
        Some(self.kept.remove(idx).slot)
    }
}

fn compute_poc_type1(header: &SliceHeader, sps: &Sps, frame_num_offset: i32) -> i32 {
    let abs_frame_num = if sps.offset_for_ref_frame.is_empty() {
        0
    } else {
        let mut n = frame_num_offset.wrapping_add(i32::from(header.frame_num));
        if !header.is_reference() && n > 0 {
            n -= 1;
        }
        n
    };
    let expected = if abs_frame_num > 0 && !sps.offset_for_ref_frame.is_empty() {
        let cycle_len = i32::try_from(sps.offset_for_ref_frame.len()).unwrap_or(1);
        let cycle_sum = sps
            .offset_for_ref_frame
            .iter()
            .fold(0i32, |acc, &v| acc.wrapping_add(v));
        let cycles = (abs_frame_num - 1) / cycle_len;
        let in_cycle = ((abs_frame_num - 1) % cycle_len) as usize;
        let partial = sps.offset_for_ref_frame[..=in_cycle]
            .iter()
            .fold(0i32, |acc, &v| acc.wrapping_add(v));
        cycles.wrapping_mul(cycle_sum).wrapping_add(partial)
    } else {
        0
    };
    let expected = if header.is_reference() {
        expected
    } else {
        expected.wrapping_add(sps.offset_for_non_ref_pic)
    };
    expected.wrapping_add(header.delta_pic_order_cnt[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        decode::VideoCodec,
        live::{LiveEncoderConfig, LiveVideoEncoder, supported_live_encoders},
        nal,
    };

    #[test]
    fn parses_openh264_sps_pps_and_idr_slice() {
        if !supported_live_encoders().contains(&VideoCodec::H264) {
            return;
        }
        let mut encoder = LiveVideoEncoder::open(LiveEncoderConfig {
            codec: VideoCodec::H264,
            width: 128,
            height: 96,
            fps: 30,
            bitrate_bps: 300_000,
        })
        .expect("encoder opens");
        let rgba = vec![128u8; 128 * 96 * 4];
        let packet = encoder
            .encode_rgba(&rgba, 128 * 4, std::time::Duration::ZERO)
            .expect("encode");

        let mut sps = None;
        let mut pps = None;
        let mut slice = None;
        for unit in nal::units(&packet.data) {
            match nal_type(unit) {
                Some(SPS) => sps = Some(parse_sps(unit).expect("parse SPS")),
                Some(PPS) => pps = Some(parse_pps(unit).expect("parse PPS")),
                Some(kind) if is_slice(kind) => {
                    let pair = (pps.clone().expect("pps"), sps.clone().expect("sps"));
                    slice = Some(parse_slice(unit, |_| Some(pair.clone())).expect("parse slice"));
                }
                _ => {}
            }
        }
        let sps = sps.expect("SPS present");
        let pps = pps.expect("PPS present");
        let slice = slice.expect("slice present");
        assert_eq!(sps.shown_size(), (128, 96));
        assert_eq!(pps.sps_id, sps.id);
        assert!(slice.is_idr);
        assert!(slice.is_reference());

        let mut refs = References::default();
        let pic = refs
            .picture(&slice, &sps, sps.dpb_slots())
            .expect("dpb slot");
        assert_eq!(pic.poc, 0);
        assert!(pic.kept.is_empty());
    }

    fn base_sps(poc_type: u8, max_refs: u8) -> Sps {
        Sps {
            id: 0,
            profile_idc: 100,
            constraint_flags: 0,
            level_idc: 31,
            chroma_format_idc: 1,
            bit_depth_luma_minus8: 0,
            bit_depth_chroma_minus8: 0,
            qpprime_y_zero_transform_bypass: false,
            scaling_lists: None,
            log2_max_frame_num_minus4: 0,
            pic_order_cnt_type: poc_type,
            log2_max_pic_order_cnt_lsb_minus4: 2,
            delta_pic_order_always_zero: false,
            offset_for_non_ref_pic: -1,
            offset_for_top_to_bottom_field: 0,
            offset_for_ref_frame: vec![2, 2],
            max_num_ref_frames: max_refs,
            gaps_in_frame_num_allowed: false,
            pic_width_in_mbs_minus1: 7,
            pic_height_in_map_units_minus1: 3,
            frame_mbs_only: true,
            mb_adaptive_frame_field: false,
            direct_8x8_inference: true,
            crop: None,
            signal: Signal::default(),
            max_num_reorder_frames: None,
            max_dec_frame_buffering: None,
        }
    }

    fn make_slice(
        is_idr: bool,
        nal_ref_idc: u8,
        frame_num: u16,
        poc_lsb: u32,
        mmco: Vec<Mmco>,
    ) -> SliceHeader {
        SliceHeader {
            nal_ref_idc,
            is_idr,
            slice_type: if is_idr { 2 } else { 0 },
            pps_id: 0,
            frame_num,
            idr_pic_id: 0,
            pic_order_cnt_lsb: poc_lsb,
            delta_pic_order_cnt: [0, 0],
            long_term_reference_flag: false,
            mmco,
        }
    }

    #[test]
    fn eviction_never_collides_setup_slot_with_active_refs() {
        // Stream announces 4 refs, but GPU only provides 2 DPB slots.
        let sps = base_sps(0, 4);
        let mut refs = References::default();
        let p0 = refs
            .picture(&make_slice(true, 3, 0, 0, vec![]), &sps, 2)
            .expect("slot 0");
        let p1 = refs
            .picture(&make_slice(false, 2, 1, 2, vec![]), &sps, 2)
            .expect("slot 1");
        let p2 = refs
            .picture(&make_slice(false, 2, 2, 4, vec![]), &sps, 2)
            .expect("evicted slot");
        assert_ne!(p0.slot, p1.slot);
        assert!(
            !p2.kept.iter().any(|entry| entry.slot == p2.slot),
            "setup slot {} must not also appear in active_refs {:?}",
            p2.slot,
            p2.kept
        );
    }

    #[test]
    fn mmco_and_poc_types_1_and_2_track_dpb_cleanly() {
        let sps0 = base_sps(0, 4);
        let mut refs = References::default();
        let _ = refs
            .picture(&make_slice(true, 3, 0, 0, vec![]), &sps0, 5)
            .expect("idr");
        // Mark frame 0 as long-term index 1 and current frame 1 as long-term index 0.
        let p1 = refs
            .picture(
                &make_slice(
                    false,
                    2,
                    1,
                    2,
                    vec![
                        Mmco::MaxLongTerm {
                            max_long_term_frame_idx_plus1: 2,
                        },
                        Mmco::AssignLongTerm {
                            difference_of_pic_nums_minus1: 0,
                            long_term_frame_idx: 1,
                        },
                        Mmco::MarkCurrentLongTerm {
                            long_term_frame_idx: 0,
                        },
                    ],
                ),
                &sps0,
                5,
            )
            .expect("mmco lt");
        assert!(p1.long_term);
        assert_eq!(p1.long_term_frame_idx, 0);

        // MMCO5 clears prior refs and resets POC/frame_num for subsequent frames.
        let p2 = refs
            .picture(&make_slice(false, 2, 2, 4, vec![Mmco::ClearAll]), &sps0, 5)
            .expect("mmco5");
        assert_eq!(p2.poc, 4);
        assert_eq!(p2.kept.len(), 2);
        assert!(p2.kept.iter().all(|r| r.long_term));

        let p3 = refs
            .picture(&make_slice(false, 2, 1, 2, vec![]), &sps0, 5)
            .expect("post-mmco5");
        assert_eq!(p3.poc, 2);
        assert_eq!(p3.kept.len(), 1);
        assert_eq!(p3.kept[0].poc, 0);
        assert_eq!(p3.kept[0].frame_num, 0);

        // POC type 1
        let sps1 = base_sps(1, 2);
        let mut refs1 = References::default();
        let poc1_idr = refs1
            .picture(&make_slice(true, 3, 0, 0, vec![]), &sps1, 3)
            .expect("poc1 idr");
        let poc1_ref = refs1
            .picture(&make_slice(false, 2, 1, 0, vec![]), &sps1, 3)
            .expect("poc1 ref");
        let poc1_non_ref = refs1
            .picture(&make_slice(false, 0, 2, 0, vec![]), &sps1, 3)
            .expect("poc1 non-ref");
        assert_eq!((poc1_idr.poc, poc1_ref.poc, poc1_non_ref.poc), (0, 2, 1));

        // POC type 2
        let sps2 = base_sps(2, 2);
        let mut refs2 = References::default();
        let poc2_idr = refs2
            .picture(&make_slice(true, 3, 0, 0, vec![]), &sps2, 3)
            .expect("poc2 idr");
        let poc2_ref = refs2
            .picture(&make_slice(false, 2, 1, 0, vec![]), &sps2, 3)
            .expect("poc2 ref");
        let poc2_non_ref = refs2
            .picture(&make_slice(false, 0, 2, 0, vec![]), &sps2, 3)
            .expect("poc2 non-ref");
        assert_eq!((poc2_idr.poc, poc2_ref.poc, poc2_non_ref.poc), (0, 2, 3));
    }

    #[test]
    fn parse_sps_and_pps_reject_invalid_headers() {
        assert!(matches!(parse_sps(&[]), Err(H264Error::Short(_))));
        assert!(matches!(parse_sps(&[0x67, 0x42]), Err(H264Error::Short(_))));
        assert!(matches!(parse_pps(&[0x68]), Err(H264Error::Short(_))));
        assert!(matches!(
            parse_slice(&[0x65], |_| None),
            Err(H264Error::Short(_))
        ));

        // High 4:4:4 profile (profile_idc=244, chroma_format_idc=3) is rejected as Unsupported.
        // RBSP: profile=244, flags=0, level=31, sps_id=0 (1), chroma=3 (00100), separate=0 (0)
        // Bits after 3 header bytes: 1_00100_0_0 = 0x90
        assert!(matches!(
            parse_sps(&[0x67, 244, 0, 31, 0x90]),
            Err(H264Error::Unsupported("4:4:4 chroma"))
        ));

        // High 10 profile (profile_idc=110, chroma=1, bit_depth_luma_minus8=2) is rejected.
        // Bits: sps_id=0 (1), chroma=1 (010), luma_minus8=2 (011), chroma_minus8=0 (1) => 1010_0111 = 0xa7
        assert!(matches!(
            parse_sps(&[0x67, 110, 0, 31, 0xa7]),
            Err(H264Error::Unsupported("more than 8-bit H.264"))
        ));

        // PPS with num_slice_groups_minus1 = 1 (FMO) is rejected as Unsupported.
        // Bits: pps_id=0 (1), sps_id=0 (1), cabac=0 (0), pic_order=0 (0), slice_groups_m1=1 (010), pad (0) => 1100_0100 = 0xc4
        assert!(matches!(
            parse_pps(&[0x68, 0xc4]),
            Err(H264Error::Unsupported("slice groups (FMO)"))
        ));
    }

    #[test]
    fn poc_type1_large_cycle_offsets_do_not_overflow() {
        let mut sps = base_sps(1, 2);
        sps.offset_for_ref_frame = vec![i32::MAX, i32::MAX];
        let mut refs = References::default();
        let _ = refs
            .picture(&make_slice(true, 3, 0, 0, vec![]), &sps, 3)
            .expect("idr");
        let next = refs
            .picture(&make_slice(false, 2, 1, 0, vec![]), &sps, 3)
            .expect("ref frame with extreme cycle offsets");
        assert_eq!(next.poc, i32::MAX);
        let second = refs
            .picture(&make_slice(false, 2, 2, 0, vec![]), &sps, 3)
            .expect("second ref frame wraps cycle sum without panicking");
        assert_eq!(second.poc, i32::MAX.wrapping_add(i32::MAX));
    }
}
