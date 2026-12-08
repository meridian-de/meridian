//! What a decoder on the GPU has to be told of an H.265 stream, which it does
//! not read for itself: its parameter sets, each picture's slice header and
//! which earlier pictures it refers to. Main profile only, the one streams are
//! coded in.

use crate::{
    nal::{Bits, unescape},
    place::Depth,
};

pub const VPS: u8 = 32;
pub const SPS: u8 = 33;
pub const PPS: u8 = 34;
const IDR_W_RADL: u8 = 19;
const IDR_N_LP: u8 = 20;
const CRA: u8 = 21;
const FIRST_IRAP: u8 = 16;
const LAST_IRAP: u8 = 23;

const MAX_DPB: usize = 16;
pub const MAX_SUB_LAYERS: usize = 7;
/// The largest step between two pictures of a short-term set, less one.
const MAX_DELTA: u32 = (1 << 15) - 1;
const MAX_TILE_COLUMNS_MINUS1: u32 = 19;
const MAX_TILE_ROWS_MINUS1: u32 = 21;

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum H265Error {
    #[error("a {0} ends too soon")]
    Short(&'static str),
    #[error("the stream uses {0}, which is not decoded here")]
    Unsupported(&'static str),
    #[error("a picture refers to parameter set {0}, which was never told")]
    NoParameterSet(u32),
    #[error("the stream's {0} is out of its range")]
    OutOfRange(&'static str),
}

fn within(value: u32, most: u32, name: &'static str) -> Result<u32, H265Error> {
    if value <= most {
        Ok(value)
    } else {
        Err(H265Error::OutOfRange(name))
    }
}

macro_rules! get {
    ($read:expr) => {
        match $read {
            Some(value) => value,
            None => return Ok(None),
        }
    };
}

/// The general part of a profile, tier and level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProfileTierLevel {
    pub tier: bool,
    pub profile: u8,
    pub progressive: bool,
    pub interlaced: bool,
    pub non_packed: bool,
    pub frame_only: bool,
    pub level: u8,
}

fn profile_tier_level(bits: &mut Bits<'_>, sub_layers_minus1: usize) -> Option<ProfileTierLevel> {
    bits.skip(2)?;
    let tier = bits.bit()? == 1;
    let profile = bits.read(5)? as u8;
    bits.skip(32)?;
    let progressive = bits.bit()? == 1;
    let interlaced = bits.bit()? == 1;
    let non_packed = bits.bit()? == 1;
    let frame_only = bits.bit()? == 1;
    bits.skip(44)?;
    let level = bits.read(8)? as u8;
    let mut present = Vec::with_capacity(sub_layers_minus1);
    for _ in 0..sub_layers_minus1 {
        present.push((bits.bit()? == 1, bits.bit()? == 1));
    }
    if sub_layers_minus1 > 0 {
        bits.skip(2 * (8 - sub_layers_minus1))?;
    }
    for (has_profile, has_level) in present {
        bits.skip(usize::from(has_profile) * 88 + usize::from(has_level) * 8)?;
    }
    Some(ProfileTierLevel {
        tier,
        profile,
        progressive,
        interlaced,
        non_packed,
        frame_only,
        level,
    })
}

/// How many pictures each temporal layer needs kept, reordered and delayed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Buffering {
    pub max_dec_minus1: [u8; MAX_SUB_LAYERS],
    pub max_reorder: [u8; MAX_SUB_LAYERS],
    pub max_latency_plus1: [u32; MAX_SUB_LAYERS],
}

fn buffering(
    bits: &mut Bits<'_>,
    sub_layers_minus1: usize,
) -> Result<Option<(bool, Buffering)>, H265Error> {
    let all = get!(bits.bit()) == 1;
    let mut read = Buffering::default();
    let first = if all { 0 } else { sub_layers_minus1 };
    for layer in first..=sub_layers_minus1 {
        read.max_dec_minus1[layer] = within(
            get!(bits.golomb()),
            MAX_DPB as u32 - 1,
            "max_dec_pic_buffering_minus1",
        )? as u8;
        read.max_reorder[layer] = get!(bits.golomb()) as u8;
        read.max_latency_plus1[layer] = get!(bits.golomb());
    }
    // Told only for the highest layer, it holds for the lower ones too.
    for layer in 0..first {
        read.max_dec_minus1[layer] = read.max_dec_minus1[first];
        read.max_reorder[layer] = read.max_reorder[first];
        read.max_latency_plus1[layer] = read.max_latency_plus1[first];
    }
    Ok(Some((all, read)))
}

fn sub_layers(bits: &mut Bits<'_>, name: &'static str) -> Result<Option<usize>, H265Error> {
    let read = get!(bits.read(3));
    Ok(Some(within(read, MAX_SUB_LAYERS as u32 - 1, name)? as usize))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vps {
    pub id: u8,
    pub sub_layers_minus1: u8,
    pub temporal_nesting: bool,
    pub ordering_info_present: bool,
    pub profile: ProfileTierLevel,
    pub buffering: Buffering,
}

/// # Errors
/// When it is cut short, or holds a value out of its range.
pub fn parse_vps(unit: &[u8]) -> Result<Vps, H265Error> {
    let short = H265Error::Short("video parameter set");
    let rbsp = unescape(unit.get(2..).ok_or_else(|| short.clone())?);
    read_vps(&mut Bits::new(&rbsp))?.ok_or(short)
}

fn read_vps(bits: &mut Bits<'_>) -> Result<Option<Vps>, H265Error> {
    let id = get!(bits.read(4)) as u8;
    get!(bits.skip(2 + 6));
    let sub_layers_minus1 = get!(sub_layers(bits, "vps_max_sub_layers_minus1")?);
    let temporal_nesting = get!(bits.bit()) == 1;
    get!(bits.skip(16));
    let profile = get!(profile_tier_level(bits, sub_layers_minus1));
    let (ordering_info_present, buffering) = get!(buffering(bits, sub_layers_minus1)?);
    Ok(Some(Vps {
        id,
        sub_layers_minus1: sub_layers_minus1 as u8,
        temporal_nesting,
        ordering_info_present,
        profile,
        buffering,
    }))
}

/// A short-term reference picture set, as coded and as it comes out: the
/// distances back and forward of the pictures it keeps, each with whether the
/// picture it belongs to may refer to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortTermSet {
    pub predicted: bool,
    pub delta_index_minus1: u32,
    pub delta_sign: bool,
    pub abs_delta_minus1: u32,
    pub used_by_curr: u32,
    pub use_delta: u32,
    /// How many pictures the set it was predicted from keeps.
    pub reference_count: u8,
    pub before: Vec<(i32, bool)>,
    pub after: Vec<(i32, bool)>,
}

impl ShortTermSet {
    /// How far apart each is from the one before it, less one, as a decoder
    /// is told.
    pub fn steps_minus1(deltas: &[(i32, bool)]) -> [u16; MAX_DPB] {
        let mut steps = [0; MAX_DPB];
        let mut from = 0;
        for (step, (delta, _)) in steps.iter_mut().zip(deltas) {
            *step = (delta.abs_diff(from).saturating_sub(1)) as u16;
            from = *delta;
        }
        steps
    }

    /// The bits of who may be referred to, the first delta the lowest.
    pub fn used_bits(deltas: &[(i32, bool)]) -> u16 {
        deltas
            .iter()
            .enumerate()
            .fold(0, |bits, (at, (_, used))| bits | (u16::from(*used) << at))
    }
}

fn short_term_set(
    bits: &mut Bits<'_>,
    index: usize,
    count: usize,
    earlier: &[ShortTermSet],
) -> Result<Option<ShortTermSet>, H265Error> {
    let predicted = index != 0 && get!(bits.bit()) == 1;
    if !predicted {
        let most = MAX_DPB as u32;
        let negative = within(get!(bits.golomb()), most, "num_negative_pics")?;
        let positive = within(get!(bits.golomb()), most - negative, "num_positive_pics")?;
        let (negative, positive) = (negative as usize, positive as usize);
        let mut read_side = |sign: i32,
                             length: usize,
                             name: &'static str|
         -> Result<Option<Vec<(i32, bool)>>, H265Error> {
            let mut delta = 0;
            let mut side = Vec::with_capacity(length);
            for _ in 0..length {
                let step = within(get!(bits.golomb()), MAX_DELTA, name)?;
                delta += sign * (step.cast_signed() + 1);
                side.push((delta, get!(bits.bit()) == 1));
            }
            Ok(Some(side))
        };
        let before = get!(read_side(-1, negative, "delta_poc_s0_minus1")?);
        let after = get!(read_side(1, positive, "delta_poc_s1_minus1")?);
        return Ok(Some(ShortTermSet {
            before,
            after,
            ..ShortTermSet::default()
        }));
    }
    let delta_index_minus1 = if index == count {
        get!(bits.golomb())
    } else {
        0
    };
    let reference = get!(
        index
            .checked_sub(delta_index_minus1 as usize + 1)
            .and_then(|at| earlier.get(at))
    );
    let delta_sign = get!(bits.bit()) == 1;
    let abs_delta_minus1 = within(get!(bits.golomb()), MAX_DELTA, "abs_delta_rps_minus1")?;
    let delta = (1 - 2 * i32::from(delta_sign)) * (abs_delta_minus1.cast_signed() + 1);
    let kept = reference.before.len() + reference.after.len();
    let (mut used_by_curr, mut use_delta) = (0, 0);
    let mut flags = Vec::with_capacity(kept + 1);
    for at in 0..=kept {
        let used = get!(bits.bit()) == 1;
        let delta_used = used || get!(bits.bit()) == 1;
        used_by_curr |= u32::from(used) << at;
        use_delta |= u32::from(delta_used) << at;
        flags.push((used, delta_used));
    }
    // The equations 7-61 and 7-62: the reference's pictures moved by `delta`,
    // those on the wanted side, nearest first.
    let (before_count, after_count) = (reference.before.len(), reference.after.len());
    let mut before = Vec::new();
    for at in (0..after_count).rev() {
        let moved = reference.after[at].0 + delta;
        if moved < 0 && flags[before_count + at].1 {
            before.push((moved, flags[before_count + at].0));
        }
    }
    if delta < 0 && flags[kept].1 {
        before.push((delta, flags[kept].0));
    }
    for ((earlier, _), (used, kept_on)) in reference.before.iter().zip(&flags) {
        let moved = earlier + delta;
        if moved < 0 && *kept_on {
            before.push((moved, *used));
        }
    }
    let mut after = Vec::new();
    for at in (0..before_count).rev() {
        let moved = reference.before[at].0 + delta;
        if moved > 0 && flags[at].1 {
            after.push((moved, flags[at].0));
        }
    }
    if delta > 0 && flags[kept].1 {
        after.push((delta, flags[kept].0));
    }
    for at in 0..after_count {
        let moved = reference.after[at].0 + delta;
        if moved > 0 && flags[before_count + at].1 {
            after.push((moved, flags[before_count + at].0));
        }
    }
    // A set predicted from another may keep one picture more than it.
    if before.len() + after.len() > MAX_DPB {
        return Err(H265Error::OutOfRange("NumDeltaPocs"));
    }
    Ok(Some(ShortTermSet {
        predicted: true,
        delta_index_minus1,
        delta_sign,
        abs_delta_minus1,
        used_by_curr,
        use_delta,
        reference_count: kept as u8,
        before,
        after,
    }))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pcm {
    pub luma_bits_minus1: u8,
    pub chroma_bits_minus1: u8,
    pub log2_min_size_minus3: u8,
    pub log2_diff_size: u8,
    pub loop_filter_disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sps {
    pub vps_id: u8,
    pub id: u8,
    pub sub_layers_minus1: u8,
    pub temporal_nesting: bool,
    pub profile: ProfileTierLevel,
    pub chroma_format: u8,
    pub width: u32,
    pub height: u32,
    /// Left, right, top and bottom, in chroma samples.
    pub crop: Option<[u32; 4]>,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub log2_max_poc_lsb_minus4: u8,
    pub ordering_info_present: bool,
    pub buffering: Buffering,
    pub log2_min_cb_minus3: u8,
    pub log2_diff_cb: u8,
    pub log2_min_tb_minus2: u8,
    pub log2_diff_tb: u8,
    pub max_depth_inter: u8,
    pub max_depth_intra: u8,
    pub amp: bool,
    pub sao: bool,
    pub pcm: Option<Pcm>,
    pub short_term_sets: Vec<ShortTermSet>,
    pub long_term_present: bool,
    pub long_term_poc_lsb: Vec<u32>,
    pub long_term_used: Vec<bool>,
    pub temporal_mvp: bool,
    pub strong_intra: bool,
    pub signal: Signal,
}

/// How a stream's samples stand for colors, as its parameters say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signal {
    /// Whether luma and chroma use the full sample range.
    pub full_range: bool,
    /// Its number among H.273's matrix coefficients; 2 when unsaid.
    pub matrix: u8,
}

impl Signal {
    /// How much red and blue make up luma, by its matrix; BT.601's for one
    /// unsaid or not known here, as streams are coded unless they say.
    pub fn weights(self) -> (f32, f32) {
        match self.matrix {
            1 => (0.2126, 0.0722),
            9 | 10 => (0.2627, 0.0593),
            _ => (0.299, 0.114),
        }
    }
}

impl Default for Signal {
    fn default() -> Self {
        Self {
            full_range: false,
            matrix: 2,
        }
    }
}

impl Sps {
    /// How many bits its samples take.
    pub fn depth(&self) -> Depth {
        if self.bit_depth_luma_minus8 == 2 {
            Depth::Ten
        } else {
            Depth::Eight
        }
    }

    /// The largest number of pictures it keeps as references.
    pub fn references(&self) -> usize {
        let top = usize::from(self.sub_layers_minus1);
        usize::from(self.buffering.max_dec_minus1[top]) + 1
    }

    /// What shows of a picture.
    pub fn shown_size(&self) -> (u32, u32) {
        match self.crop {
            Some([left, right, top, bottom]) => (
                self.width
                    .saturating_sub(left.saturating_add(right).saturating_mul(2)),
                self.height
                    .saturating_sub(top.saturating_add(bottom).saturating_mul(2)),
            ),
            None => (self.width, self.height),
        }
    }
}

/// # Errors
/// When it is cut short, or uses what is not decoded here.
pub fn parse_sps(unit: &[u8]) -> Result<Sps, H265Error> {
    let short = H265Error::Short("sequence parameter set");
    let rbsp = unescape(unit.get(2..).ok_or_else(|| short.clone())?);
    read_sps(&mut Bits::new(&rbsp))?.ok_or(short)
}

/// Returns `(pic_width_in_luma_samples, pic_height_in_luma_samples)` from an
/// H.265 SPS NAL unit for any chroma format (including monochrome alpha).
///
/// # Errors
/// When the SPS is truncated or carries out-of-range header fields.
pub fn sps_size(unit: &[u8]) -> Result<(u32, u32), H265Error> {
    let short = H265Error::Short("sequence parameter set");
    let rbsp = unescape(unit.get(2..).ok_or_else(|| short.clone())?);
    let mut bits = Bits::new(&rbsp);
    let _vps_id = bits.read(4).ok_or_else(|| short.clone())?;
    let sub_layers_minus1 =
        sub_layers(&mut bits, "sps_max_sub_layers_minus1")?.ok_or_else(|| short.clone())?;
    let _temporal_nesting = bits.bit().ok_or_else(|| short.clone())?;
    let _profile = profile_tier_level(&mut bits, sub_layers_minus1).ok_or_else(|| short.clone())?;
    let _id = within(
        bits.golomb().ok_or_else(|| short.clone())?,
        15,
        "sps_seq_parameter_set_id",
    )?;
    let chroma_format = within(
        bits.golomb().ok_or_else(|| short.clone())?,
        3,
        "chroma_format_idc",
    )?;
    if chroma_format == 3 {
        let _separate_colour_plane = bits.bit().ok_or_else(|| short.clone())?;
    }
    let width = bits.golomb().ok_or_else(|| short.clone())?;
    let height = bits.golomb().ok_or_else(|| short.clone())?;
    Ok((width, height))
}

fn read_sps(bits: &mut Bits<'_>) -> Result<Option<Sps>, H265Error> {
    let vps_id = get!(bits.read(4)) as u8;
    let sub_layers_minus1 = get!(sub_layers(bits, "sps_max_sub_layers_minus1")?);
    let temporal_nesting = get!(bits.bit()) == 1;
    let profile = get!(profile_tier_level(bits, sub_layers_minus1));
    let id = within(get!(bits.golomb()), 15, "sps_seq_parameter_set_id")? as u8;
    let chroma_format = get!(bits.golomb()) as u8;
    if chroma_format != 1 {
        return Err(H265Error::Unsupported("anything but 4:2:0"));
    }
    let width = get!(bits.golomb());
    let height = get!(bits.golomb());
    let crop = if get!(bits.bit()) == 1 {
        Some(get!(read_conformance_window(bits, width, height)?))
    } else {
        None
    };
    let bit_depth_luma_minus8 = get!(bits.golomb()) as u8;
    let bit_depth_chroma_minus8 = get!(bits.golomb()) as u8;
    if !matches!(
        (bit_depth_luma_minus8, bit_depth_chroma_minus8),
        (0, 0) | (2, 2)
    ) {
        return Err(H265Error::Unsupported("samples of other than 8 or 10 bits"));
    }
    let log2_max_poc_lsb_minus4 =
        within(get!(bits.golomb()), 12, "log2_max_pic_order_cnt_lsb_minus4")? as u8;
    let (ordering_info_present, buffering) = get!(buffering(bits, sub_layers_minus1)?);
    let smallest_block = get!(bits.golomb());
    let block_range = get!(bits.golomb());
    let smallest_transform = get!(bits.golomb());
    let transform_range = get!(bits.golomb());
    block_sizes(
        smallest_block,
        block_range,
        smallest_transform,
        transform_range,
    )?;
    let max_depth_inter = get!(bits.golomb()) as u8;
    let max_depth_intra = get!(bits.golomb()) as u8;
    if get!(bits.bit()) == 1 {
        return Err(H265Error::Unsupported("scaling lists"));
    }
    let amp = get!(bits.bit()) == 1;
    let sao = get!(bits.bit()) == 1;
    let pcm = if get!(bits.bit()) == 1 {
        Some(get!(read_pcm(bits)))
    } else {
        None
    };
    let short_term_sets = get!(read_short_term_sets(bits)?);
    let (long_term_present, long_term_poc_lsb, long_term_used) =
        get!(read_long_term_refs(bits, log2_max_poc_lsb_minus4));
    let temporal_mvp = get!(bits.bit()) == 1;
    let strong_intra = get!(bits.bit()) == 1;
    let signal = if bits.bit() == Some(1) {
        video_signal(bits).unwrap_or_default()
    } else {
        Signal::default()
    };
    Ok(Some(Sps {
        vps_id,
        id,
        sub_layers_minus1: sub_layers_minus1 as u8,
        temporal_nesting,
        profile,
        chroma_format,
        width,
        height,
        crop,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
        log2_max_poc_lsb_minus4,
        ordering_info_present,
        buffering,
        log2_min_cb_minus3: smallest_block as u8,
        log2_diff_cb: block_range as u8,
        log2_min_tb_minus2: smallest_transform as u8,
        log2_diff_tb: transform_range as u8,
        max_depth_inter,
        max_depth_intra,
        amp,
        sao,
        pcm,
        short_term_sets,
        long_term_present,
        long_term_poc_lsb,
        long_term_used,
        temporal_mvp,
        strong_intra,
        signal,
    }))
}

fn read_conformance_window(
    bits: &mut Bits<'_>,
    width: u32,
    height: u32,
) -> Result<Option<[u32; 4]>, H265Error> {
    let left = get!(bits.golomb());
    let right = get!(bits.golomb());
    let top = get!(bits.golomb());
    let bottom = get!(bits.golomb());
    let crop_w = left
        .checked_add(right)
        .and_then(|sum| sum.checked_mul(2))
        .ok_or(H265Error::OutOfRange("conformance_window"))?;
    let crop_h = top
        .checked_add(bottom)
        .and_then(|sum| sum.checked_mul(2))
        .ok_or(H265Error::OutOfRange("conformance_window"))?;
    if crop_w >= width || crop_h >= height {
        return Err(H265Error::OutOfRange("conformance_window"));
    }
    Ok(Some([left, right, top, bottom]))
}

fn read_pcm(bits: &mut Bits<'_>) -> Option<Pcm> {
    let luma_bits_minus1 = bits.read(4)? as u8;
    let chroma_bits_minus1 = bits.read(4)? as u8;
    let log2_min_size_minus3 = bits.golomb()? as u8;
    let log2_diff_size = bits.golomb()? as u8;
    Some(Pcm {
        luma_bits_minus1,
        chroma_bits_minus1,
        log2_min_size_minus3,
        log2_diff_size,
        loop_filter_disabled: bits.bit()? == 1,
    })
}

fn read_short_term_sets(bits: &mut Bits<'_>) -> Result<Option<Vec<ShortTermSet>>, H265Error> {
    let set_count = get!(bits.golomb()) as usize;
    if set_count > 64 {
        return Ok(None);
    }
    let mut short_term_sets = Vec::with_capacity(set_count);
    for index in 0..set_count {
        let set = get!(short_term_set(bits, index, set_count, &short_term_sets)?);
        short_term_sets.push(set);
    }
    Ok(Some(short_term_sets))
}

fn read_long_term_refs(
    bits: &mut Bits<'_>,
    log2_max_poc_lsb_minus4: u8,
) -> Option<(bool, Vec<u32>, Vec<bool>)> {
    let present = bits.bit()? == 1;
    let (mut poc_lsb, mut used) = (Vec::new(), Vec::new());
    if present {
        let count = bits.golomb()?;
        if count > 32 {
            return None;
        }
        for _ in 0..count {
            poc_lsb.push(bits.read(u32::from(log2_max_poc_lsb_minus4) + 4)?);
            used.push(bits.bit()? == 1);
        }
    }
    Some((present, poc_lsb, used))
}

/// Refuses coding and transform block sizes out of 7.4.3.2.1's ranges, the
/// sizes a decoder lays its work out by: coding tree blocks of 16 to 64,
/// transform blocks smaller than the smallest coding block and at most 32.
fn block_sizes(
    smallest_block_minus3: u32,
    block_range: u32,
    smallest_transform_minus2: u32,
    transform_range: u32,
) -> Result<(), H265Error> {
    let smallest_block = smallest_block_minus3.saturating_add(3);
    let tree_block = smallest_block.saturating_add(block_range);
    let smallest_transform = smallest_transform_minus2.saturating_add(2);
    let largest_transform = smallest_transform.saturating_add(transform_range);
    if !(4..=6).contains(&tree_block) {
        return Err(H265Error::OutOfRange(
            "log2_diff_max_min_luma_coding_block_size",
        ));
    }
    if smallest_transform >= smallest_block {
        return Err(H265Error::OutOfRange(
            "log2_min_luma_transform_block_size_minus2",
        ));
    }
    if largest_transform > tree_block.min(5) {
        return Err(H265Error::OutOfRange(
            "log2_diff_max_min_luma_transform_block_size",
        ));
    }
    Ok(())
}

fn video_signal(bits: &mut Bits<'_>) -> Option<Signal> {
    if bits.bit()? == 1 {
        const EXTENDED_SAR: u32 = 255;
        if bits.read(8)? == EXTENDED_SAR {
            bits.read(32)?;
        }
    }
    if bits.bit()? == 1 {
        bits.bit()?;
    }
    if bits.bit()? == 0 {
        return Some(Signal::default());
    }
    bits.read(3)?;
    let full_range = bits.bit()? == 1;
    let matrix = if bits.bit()? == 1 {
        bits.read(16)?;
        bits.read(8)? as u8
    } else {
        2
    };
    Some(Signal { full_range, matrix })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tiles {
    pub uniform: bool,
    pub loop_filter_across: bool,
    pub columns_minus1: u8,
    pub rows_minus1: u8,
    pub column_widths_minus1: Vec<u16>,
    pub row_heights_minus1: Vec<u16>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pps {
    pub id: u8,
    pub sps_id: u8,
    pub dependent_slices: bool,
    pub output_flag_present: bool,
    pub extra_slice_header_bits: u8,
    pub sign_hiding: bool,
    pub cabac_init_present: bool,
    pub ref_l0_default_minus1: u8,
    pub ref_l1_default_minus1: u8,
    pub init_qp_minus26: i8,
    pub constrained_intra: bool,
    pub transform_skip: bool,
    pub cu_qp_delta: bool,
    pub diff_cu_qp_delta_depth: u8,
    pub cb_qp_offset: i8,
    pub cr_qp_offset: i8,
    pub slice_chroma_qp_offsets: bool,
    pub weighted_pred: bool,
    pub weighted_bipred: bool,
    pub transquant_bypass: bool,
    pub tiles: Option<Tiles>,
    pub entropy_sync: bool,
    pub loop_filter_across_slices: bool,
    pub deblocking_control: bool,
    pub deblocking_override: bool,
    pub deblocking_disabled: bool,
    pub beta_offset_div2: i8,
    pub tc_offset_div2: i8,
    pub lists_modification: bool,
    pub log2_parallel_merge_minus2: u8,
    pub slice_header_extension: bool,
}

/// # Errors
/// When it is cut short, or uses what is not decoded here.
pub fn parse_pps(unit: &[u8]) -> Result<Pps, H265Error> {
    let short = H265Error::Short("picture parameter set");
    let rbsp = unescape(unit.get(2..).ok_or_else(|| short.clone())?);
    read_pps(&mut Bits::new(&rbsp))?.ok_or(short)
}

fn read_pps(bits: &mut Bits<'_>) -> Result<Option<Pps>, H265Error> {
    macro_rules! flag {
        () => {
            get!(bits.bit()) == 1
        };
    }
    let mut pps = Pps {
        id: within(get!(bits.golomb()), 63, "pps_pic_parameter_set_id")? as u8,
        sps_id: within(get!(bits.golomb()), 15, "pps_seq_parameter_set_id")? as u8,
        dependent_slices: flag!(),
        output_flag_present: flag!(),
        extra_slice_header_bits: get!(bits.read(3)) as u8,
        sign_hiding: flag!(),
        cabac_init_present: flag!(),
        ref_l0_default_minus1: get!(bits.golomb()) as u8,
        ref_l1_default_minus1: get!(bits.golomb()) as u8,
        init_qp_minus26: get!(bits.signed_golomb()) as i8,
        constrained_intra: flag!(),
        transform_skip: flag!(),
        cu_qp_delta: flag!(),
        ..Pps::default()
    };
    if pps.cu_qp_delta {
        pps.diff_cu_qp_delta_depth = get!(bits.golomb()) as u8;
    }
    pps.cb_qp_offset = get!(bits.signed_golomb()) as i8;
    pps.cr_qp_offset = get!(bits.signed_golomb()) as i8;
    pps.slice_chroma_qp_offsets = flag!();
    pps.weighted_pred = flag!();
    pps.weighted_bipred = flag!();
    pps.transquant_bypass = flag!();
    let has_tiles = flag!();
    pps.entropy_sync = flag!();
    if has_tiles {
        let mut tiles = Tiles {
            columns_minus1: within(
                get!(bits.golomb()),
                MAX_TILE_COLUMNS_MINUS1,
                "num_tile_columns_minus1",
            )? as u8,
            rows_minus1: within(
                get!(bits.golomb()),
                MAX_TILE_ROWS_MINUS1,
                "num_tile_rows_minus1",
            )? as u8,
            uniform: flag!(),
            ..Tiles::default()
        };
        if !tiles.uniform {
            for _ in 0..tiles.columns_minus1 {
                tiles.column_widths_minus1.push(get!(bits.golomb()) as u16);
            }
            for _ in 0..tiles.rows_minus1 {
                tiles.row_heights_minus1.push(get!(bits.golomb()) as u16);
            }
        }
        tiles.loop_filter_across = flag!();
        pps.tiles = Some(tiles);
    }
    pps.loop_filter_across_slices = flag!();
    pps.deblocking_control = flag!();
    if pps.deblocking_control {
        pps.deblocking_override = flag!();
        pps.deblocking_disabled = flag!();
        if !pps.deblocking_disabled {
            pps.beta_offset_div2 = get!(bits.signed_golomb()) as i8;
            pps.tc_offset_div2 = get!(bits.signed_golomb()) as i8;
        }
    }
    if flag!() {
        return Err(H265Error::Unsupported("scaling lists"));
    }
    pps.lists_modification = flag!();
    pps.log2_parallel_merge_minus2 = get!(bits.golomb()) as u8;
    pps.slice_header_extension = flag!();
    Ok(Some(pps))
}

/// What of a picture's first slice header says which pictures it refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceHeader {
    pub nal_type: u8,
    pub temporal_id: u8,
    pub pps_id: u8,
    /// B, P or I, as 0, 1 or 2.
    pub slice_type: u32,
    pub poc_lsb: u32,
    pub set: ShortTermSet,
    /// Which of the sequence's sets it is, none where it is coded here.
    pub set_index: Option<u32>,
    /// How many bits the set took, when coded here.
    pub set_bits: u32,
    /// Those it keeps for long: POC, in full where it says, and whether it may
    /// refer to them.
    pub long_term: Vec<LongTerm>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LongTerm {
    pub poc_lsb: u32,
    pub used: bool,
    /// Added to tell it from others of the same low bits.
    pub msb_cycle: Option<u32>,
}

impl SliceHeader {
    pub fn is_idr(&self) -> bool {
        matches!(self.nal_type, IDR_W_RADL | IDR_N_LP)
    }

    pub fn is_irap(&self) -> bool {
        (FIRST_IRAP..=LAST_IRAP).contains(&self.nal_type)
    }

    /// Whether later pictures of its layer may refer to it.
    pub fn is_reference(&self) -> bool {
        // Those of even type below 16 are sub-layer non-reference.
        self.nal_type >= FIRST_IRAP || self.nal_type % 2 == 1
    }

    /// Whether this picture's POC counts from zero and refers to nothing before
    /// it: an IDR, or a picture that starts decoding.
    pub fn starts_sequence(&self, first: bool) -> bool {
        self.is_idr() || (first && self.nal_type == CRA)
    }
}

/// The first slice header of a picture's slice `unit`.
///
/// # Errors
/// When it is cut short, or refers to a set never told.
pub fn parse_slice(
    unit: &[u8],
    pps_of: impl Fn(u32) -> Option<(Pps, Sps)>,
) -> Result<SliceHeader, H265Error> {
    let short = H265Error::Short("slice header");
    let first = *unit.first().ok_or_else(|| short.clone())?;
    let second = *unit.get(1).ok_or_else(|| short.clone())?;
    let nal_type = (first >> 1) & 0x3f;
    let temporal_id = (second & 7).saturating_sub(1);
    // Far more than a header takes, where a picture's own bytes may not be
    // unescaped whole for it.
    let head = &unit[2..unit.len().min(2 + 512)];
    let rbsp = unescape(head);
    let mut bits = Bits::new(&rbsp);
    read_slice(&mut bits, nal_type, temporal_id, pps_of)?.ok_or(short)
}

/// The quantizer a picture's first slice `unit` starts from, coded with `pps`
/// and `sps`: none where its header cannot be read that far, as with weighted
/// prediction, which is never written here.
pub fn slice_quantizer(unit: &[u8], pps: &Pps, sps: &Sps) -> Option<i32> {
    const B: u32 = 0;
    const P: u32 = 1;
    let (&first, &second) = (unit.first()?, unit.get(1)?);
    let nal_type = (first >> 1) & 0x3f;
    let temporal_id = (second & 7).saturating_sub(1);
    let rbsp = unescape(&unit[2..unit.len().min(2 + 512)]);
    let mut bits = Bits::new(&rbsp);
    let header = read_slice(&mut bits, nal_type, temporal_id, |_| {
        Some((pps.clone(), sps.clone()))
    })
    .ok()??;
    let temporal_mvp = !header.is_idr() && sps.temporal_mvp && bits.bit()? == 1;
    if sps.sao {
        bits.skip(if sps.chroma_format == 0 { 1 } else { 2 })?;
    }
    if matches!(header.slice_type, B | P) {
        let b = header.slice_type == B;
        let (mut l0, mut l1) = (
            u32::from(pps.ref_l0_default_minus1),
            u32::from(pps.ref_l1_default_minus1),
        );
        if bits.bit()? == 1 {
            l0 = bits.golomb()?;
            if b {
                l1 = bits.golomb()?;
            }
        }
        let used = |deltas: &[(i32, bool)]| deltas.iter().filter(|(_, used)| *used).count();
        let total = used(&header.set.before)
            + used(&header.set.after)
            + header.long_term.iter().filter(|kept| kept.used).count();
        if pps.lists_modification && total > 1 {
            let entry = (usize::BITS - (total - 1).leading_zeros()) as usize;
            for (count, read) in [(l0, true), (l1, b)] {
                if read && bits.bit()? == 1 {
                    bits.skip((count as usize).checked_add(1)?.checked_mul(entry)?)?;
                }
            }
        }
        if b {
            bits.bit()?;
        }
        if pps.cabac_init_present {
            bits.bit()?;
        }
        if temporal_mvp {
            let from_l0 = !b || bits.bit()? == 1;
            if (from_l0 && l0 > 0) || (!from_l0 && l1 > 0) {
                bits.golomb()?;
            }
        }
        if (pps.weighted_pred && !b) || (pps.weighted_bipred && b) {
            return None;
        }
        bits.golomb()?;
    }
    26_i32
        .checked_add(i32::from(pps.init_qp_minus26))?
        .checked_add(bits.signed_golomb()?)
}

fn read_slice(
    bits: &mut Bits<'_>,
    nal_type: u8,
    temporal_id: u8,
    pps_of: impl Fn(u32) -> Option<(Pps, Sps)>,
) -> Result<Option<SliceHeader>, H265Error> {
    let irap = (FIRST_IRAP..=LAST_IRAP).contains(&nal_type);
    get!(bits.bit());
    if irap {
        get!(bits.bit());
    }
    let pps_id = within(get!(bits.golomb()), 63, "slice_pic_parameter_set_id")?;
    let (pps, sps) = pps_of(pps_id).ok_or(H265Error::NoParameterSet(pps_id))?;
    get!(bits.skip(usize::from(pps.extra_slice_header_bits)));
    let slice_type = get!(bits.golomb());
    if pps.output_flag_present {
        get!(bits.bit());
    }
    let mut header = SliceHeader {
        nal_type,
        temporal_id,
        pps_id: pps_id as u8,
        slice_type,
        poc_lsb: 0,
        set: ShortTermSet::default(),
        set_index: None,
        set_bits: 0,
        long_term: Vec::new(),
    };
    if matches!(nal_type, IDR_W_RADL | IDR_N_LP) {
        return Ok(Some(header));
    }
    header.poc_lsb = get!(bits.read(u32::from(sps.log2_max_poc_lsb_minus4) + 4));
    let count = sps.short_term_sets.len();
    if get!(bits.bit()) == 0 {
        let from = bits.position();
        header.set = get!(short_term_set(bits, count, count, &sps.short_term_sets)?);
        header.set_bits = (bits.position() - from) as u32;
    } else {
        let index = if count > 1 {
            get!(bits.read(usize::BITS - (count - 1).leading_zeros()))
        } else {
            0
        };
        header.set = get!(sps.short_term_sets.get(index as usize)).clone();
        header.set_index = Some(index);
    }
    if sps.long_term_present {
        let in_sequence = sps.long_term_poc_lsb.len();
        let from_sequence = if in_sequence > 0 {
            get!(bits.golomb()) as usize
        } else {
            0
        };
        let coded = get!(bits.golomb()) as usize;
        let index_bits = if in_sequence > 1 {
            usize::BITS - (in_sequence - 1).leading_zeros()
        } else {
            0
        };
        let mut cycle = 0_u32;
        let total_long_term = from_sequence
            .checked_add(coded)
            .ok_or(H265Error::OutOfRange("num_long_term_pics"))?;
        for at in 0..total_long_term {
            let (poc_lsb, used) = if at < from_sequence {
                let index = get!(bits.read(index_bits)) as usize;
                (
                    *get!(sps.long_term_poc_lsb.get(index)),
                    *get!(sps.long_term_used.get(index)),
                )
            } else {
                let lsb = get!(bits.read(u32::from(sps.log2_max_poc_lsb_minus4) + 4));
                (lsb, get!(bits.bit()) == 1)
            };
            // The cycles add up within each of the two lists (7-52).
            if at == 0 || at == from_sequence {
                cycle = 0;
            }
            let msb_cycle = if get!(bits.bit()) == 1 {
                cycle = cycle
                    .checked_add(get!(bits.golomb()))
                    .ok_or(H265Error::OutOfRange("delta_poc_msb_cycle_lt"))?;
                Some(cycle)
            } else {
                None
            };
            header.long_term.push(LongTerm {
                poc_lsb,
                used,
                msb_cycle,
            });
        }
    }
    Ok(Some(header))
}

/// Keeps track of the pictures a stream refers to, as 8.3.1 and 8.3.2 say: each
/// picture's POC, and which slot holds each picture it may refer to.
#[derive(Debug, Default)]
pub struct References {
    previous_poc: i32,
    kept: Vec<Kept>,
    started: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    pub slot: u8,
    pub poc: i32,
    pub long_term: bool,
}

/// Where a picture's references are, and where it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureReferences {
    pub poc: i32,
    pub slot: u8,
    /// Slots of those before it, after it and kept for long, that it may refer
    /// to; none for a picture lost.
    pub before: Vec<Option<u8>>,
    pub after: Vec<Option<u8>>,
    pub long_term: Vec<Option<u8>>,
    /// All it keeps, those it may refer to first.
    pub kept: Vec<Kept>,
    /// Whether a picture it needs is not there.
    pub missing: bool,
}

fn decode_poc(starts: bool, previous_poc: i32, lsb: i32, max_lsb: i32) -> Option<i32> {
    if starts {
        return Some(lsb);
    }
    let low = previous_poc & (max_lsb - 1);
    let high = previous_poc.checked_sub(low)?;
    let msb = if lsb < low && low.checked_sub(lsb)? >= max_lsb / 2 {
        high.checked_add(max_lsb)?
    } else if lsb > low && lsb.checked_sub(low)? > max_lsb / 2 {
        high.checked_sub(max_lsb)?
    } else {
        high
    };
    msb.checked_add(lsb)
}

fn long_term_poc(poc: i32, max_lsb: i32, term: &LongTerm) -> Option<i32> {
    match term.msb_cycle {
        Some(cycle) => i32::try_from(cycle)
            .ok()
            .and_then(|c| c.checked_mul(max_lsb))
            .and_then(|shift| poc.checked_sub(shift))
            .and_then(|base| base.checked_sub(poc & (max_lsb - 1)))
            .and_then(|base| base.checked_add(term.poc_lsb.cast_signed())),
        None => Some(term.poc_lsb.cast_signed()),
    }
}

impl References {
    /// Takes in a picture's first slice, with `slots` of them to keep pictures
    /// in. None when no slot is free, which a stream within its sequence's own
    /// limits never does.
    pub fn picture(
        &mut self,
        header: &SliceHeader,
        log2_max_poc_lsb: u32,
        slots: usize,
    ) -> Option<PictureReferences> {
        if !(4..=16).contains(&log2_max_poc_lsb) {
            return None;
        }
        let starts = header.starts_sequence(!self.started);
        self.started = true;
        let max_lsb = 1_i32 << log2_max_poc_lsb;
        let poc = decode_poc(
            starts,
            self.previous_poc,
            header.poc_lsb.cast_signed(),
            max_lsb,
        )?;
        if starts {
            self.kept.clear();
        }
        let mut still = Vec::new();
        let mut missing = false;
        let mut find = |wanted: i32, long_term: bool, whole: bool, kept: &[Kept]| {
            kept.iter()
                .find(|picture| {
                    if whole {
                        picture.poc == wanted
                    } else {
                        picture.poc & (max_lsb - 1) == wanted
                    }
                })
                .map(|picture| {
                    still.push(Kept {
                        long_term,
                        ..*picture
                    });
                    picture.slot
                })
        };
        let mut long_term = Vec::new();
        for term in &header.long_term {
            let whole = term.msb_cycle.is_some();
            let slot = long_term_poc(poc, max_lsb, term)
                .and_then(|target| find(target, true, whole, &self.kept));
            if term.used {
                missing |= slot.is_none();
                long_term.push(slot);
            }
        }
        let mut side = |deltas: &[(i32, bool)], missing: &mut bool| {
            let mut slots = Vec::new();
            for (delta, used) in deltas {
                let slot = poc
                    .checked_add(*delta)
                    .and_then(|target| find(target, false, true, &self.kept));
                if *used {
                    *missing |= slot.is_none();
                    slots.push(slot);
                }
            }
            slots
        };
        let before = side(&header.set.before, &mut missing);
        let after = side(&header.set.after, &mut missing);
        let slot = (0..u8::try_from(slots).unwrap_or(u8::MAX))
            .find(|slot| !still.iter().any(|kept| kept.slot == *slot))?;
        let references = PictureReferences {
            poc,
            slot,
            before,
            after,
            long_term,
            kept: still.clone(),
            missing,
        };
        if !missing {
            self.kept = still;
            self.kept.push(Kept {
                slot,
                poc,
                long_term: false,
            });
            // RASL, RADL and sub-layer non-reference pictures do not set the base.
            let leading = (6..=9).contains(&header.nal_type);
            if header.temporal_id == 0 && header.is_reference() && !leading {
                self.previous_poc = poc;
            }
        }
        Some(references)
    }
}

/// The unit's type, from its first byte.
pub fn nal_type(unit: &[u8]) -> Option<u8> {
    unit.first().map(|first| (first >> 1) & 0x3f)
}

/// Whether the unit is a slice of a picture.
pub fn is_slice(kind: u8) -> bool {
    kind < 32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or_default())
            .collect()
    }

    fn signal_of(hex: &str) -> Signal {
        parse_sps(&bytes(hex))
            .map(|sps| sps.signal)
            .unwrap_or_default()
    }

    #[test]
    fn a_slice_says_the_quantizer_it_starts_from() {
        // The sets the GPU's encoder wrote with sample adaptive offsets on, and
        // the start of a picture coded on its own and of three coded from the
        // one before.
        let sps = parse_sps(&bytes(
            "42010101400000030090000003000003007ba002e080391c233e593924295a26a02020c010",
        ))
        .unwrap();
        let pps = parse_pps(&bytes("4401e073c089")).unwrap();
        for (slice, quantizer) in [
            ("2601af582ad0a79b6dfffa86cc82c156c0609161f7c71d86", 27),
            ("0201d0097d15802db29b3e8e1b5d59f28f86db1c94c9fc2f", 31),
            ("0201d0297d36fbe143d85a4a7f340000079e7a4a64906b4b", 29),
            ("0201d1417d067847c281c5809b6164d61a69f53608f1c8e7", 1),
        ] {
            assert_eq!(slice_quantizer(&bytes(slice), &pps, &sps), Some(quantizer));
        }
    }

    #[test]
    fn a_sequence_says_how_its_samples_stand_for_colours() {
        // As streams are coded here, in limited range and in full.
        let ours = "42010101400000030090000003000003007ba002e080391c233e5ae490a548";
        assert_eq!(
            signal_of(&format!("{ours}9a8080830040")),
            Signal {
                full_range: false,
                matrix: 6
            }
        );
        assert_eq!(
            signal_of(&format!("{ours}9b8080830040")),
            Signal {
                full_range: true,
                matrix: 6
            }
        );
        // In ten bits a sample.
        assert_eq!(
            signal_of("42010102200000030090000003000003007ba00808081365ae490a5489b808083004"),
            Signal {
                full_range: true,
                matrix: 6
            }
        );
        // From another encoder, which says more before it.
        assert_eq!(
            signal_of(
                "42010101600000030090000003000003001ea020810596566924caf016e040402080000003008000000c84"
            ),
            Signal {
                full_range: true,
                matrix: 1
            }
        );
    }

    fn header(lsb: u32, idr: bool) -> SliceHeader {
        SliceHeader {
            nal_type: if idr { IDR_W_RADL } else { 1 },
            temporal_id: 0,
            pps_id: 0,
            slice_type: if idr { 2 } else { 1 },
            poc_lsb: lsb,
            set: ShortTermSet {
                before: if idr { Vec::new() } else { vec![(-1, true)] },
                ..ShortTermSet::default()
            },
            set_index: None,
            set_bits: 0,
            long_term: Vec::new(),
        }
    }

    #[test]
    fn each_picture_refers_to_the_one_before_it_in_its_slot() {
        let mut references = References::default();
        let first = references.picture(&header(0, true), 8, 2).unwrap();
        assert_eq!((first.poc, first.slot, first.missing), (0, 0, false));
        let second = references.picture(&header(1, false), 8, 2).unwrap();
        assert_eq!((second.poc, second.slot), (1, 1));
        assert_eq!(second.before, [Some(0)]);
        let third = references.picture(&header(2, false), 8, 2).unwrap();
        assert_eq!((third.poc, third.slot), (2, 0));
        assert_eq!(third.before, [Some(1)]);
        assert!(!third.missing);
    }

    #[test]
    fn the_count_carries_past_its_low_bits() {
        let mut references = References::default();
        references.picture(&header(0, true), 4, 2);
        let mut last = 0;
        for at in 1..40_u32 {
            last = references
                .picture(&header(at % 16, false), 4, 2)
                .unwrap()
                .poc;
        }
        assert_eq!(last, 39);
    }

    #[test]
    fn a_picture_whose_reference_was_lost_says_so() {
        let mut references = References::default();
        references.picture(&header(0, true), 8, 2);
        let skipped = references.picture(&header(5, false), 8, 2).unwrap();
        assert!(skipped.missing);
        assert_eq!(skipped.before, [None]);
    }

    #[test]
    fn a_new_idr_lets_go_of_everything() {
        let mut references = References::default();
        references.picture(&header(0, true), 8, 2);
        references.picture(&header(1, false), 8, 2);
        let idr = references.picture(&header(0, true), 8, 2).unwrap();
        assert_eq!((idr.poc, idr.slot), (0, 0));
        assert!(idr.kept.is_empty());
    }

    #[test]
    fn a_set_predicted_from_another_moves_its_pictures() {
        let earlier = [ShortTermSet {
            before: vec![(-1, true), (-3, true)],
            ..ShortTermSet::default()
        }];
        // predicted, delta sign 1 and magnitude 1 (ue 0): -1, all kept and used.
        let bytes = [0b1_1_1_1_1_1_1_1];
        let mut bits = Bits::new(&bytes);
        let set = short_term_set(&mut bits, 1, 2, &earlier).unwrap().unwrap();
        assert!(set.predicted);
        assert_eq!(set.before, [(-1, true), (-2, true), (-4, true)]);
    }

    #[derive(Default)]
    struct Writer(Vec<bool>);

    impl Writer {
        fn put(&mut self, value: u32, count: u32) -> &mut Self {
            for at in (0..count).rev() {
                self.0.push(at < 32 && (value >> at) & 1 == 1);
            }
            self
        }

        fn flag(&mut self, on: bool) -> &mut Self {
            self.put(u32::from(on), 1)
        }

        fn golomb(&mut self, value: u32) -> &mut Self {
            let coded = u64::from(value) + 1;
            let width = 64 - coded.leading_zeros();
            self.put(0, width - 1);
            for at in (0..width).rev() {
                self.0.push((coded >> at) & 1 == 1);
            }
            self
        }

        fn unit(&self, kind: u8) -> Vec<u8> {
            let mut bits = self.0.clone();
            bits.push(true);
            while !bits.len().is_multiple_of(8) {
                bits.push(false);
            }
            let mut unit = vec![kind << 1, 1];
            let mut zeros = 0;
            for byte in bits.chunks(8) {
                let byte = byte
                    .iter()
                    .fold(0_u8, |byte, &bit| byte << 1 | u8::from(bit));
                if zeros >= 2 && byte <= 3 {
                    unit.push(3);
                    zeros = 0;
                }
                unit.push(byte);
                zeros = if byte == 0 { zeros + 1 } else { 0 };
            }
            unit
        }
    }

    struct Fields {
        sub_layers_minus1: u32,
        id: u32,
        crop: Option<[u32; 4]>,
        log2_max_poc_lsb_minus4: u32,
        max_dec_minus1: u32,
        blocks: [u32; 4],
        sets: (u32, fn(&mut Writer)),
        long_term_present: bool,
    }

    impl Default for Fields {
        fn default() -> Self {
            Self {
                sub_layers_minus1: 0,
                id: 0,
                crop: None,
                log2_max_poc_lsb_minus4: 4,
                max_dec_minus1: 4,
                blocks: [0, 1, 0, 0],
                sets: (0, |_| {}),
                long_term_present: false,
            }
        }
    }

    impl Fields {
        fn sps(&self) -> Vec<u8> {
            let mut bits = Writer::default();
            bits.put(0, 4).put(self.sub_layers_minus1, 3).flag(true);
            // The profile, tier and level of a single layer.
            bits.put(0, 96);
            bits.golomb(self.id).golomb(1).golomb(64).golomb(64);
            if let Some([left, right, top, bottom]) = self.crop {
                bits.flag(true)
                    .golomb(left)
                    .golomb(right)
                    .golomb(top)
                    .golomb(bottom);
            } else {
                bits.flag(false);
            }
            bits.golomb(0)
                .golomb(0)
                .golomb(self.log2_max_poc_lsb_minus4);
            bits.flag(true)
                .golomb(self.max_dec_minus1)
                .golomb(0)
                .golomb(0);
            for size in self.blocks {
                bits.golomb(size);
            }
            bits.golomb(0).golomb(0);
            // No scaling lists, AMP, SAO or PCM.
            bits.put(0, 4);
            bits.golomb(self.sets.0);
            (self.sets.1)(&mut bits);
            bits.flag(self.long_term_present);
            if self.long_term_present {
                bits.golomb(0);
            }
            // No temporal prediction, smoothing, or usability information.
            bits.put(0, 3);
            bits.unit(SPS)
        }
    }

    fn pps(id: u32, sps_id: u32, tiles: Option<(u32, u32)>) -> Vec<u8> {
        let mut bits = Writer::default();
        bits.golomb(id).golomb(sps_id).put(0, 2 + 3 + 2);
        bits.golomb(0).golomb(0).golomb(0).put(0, 3);
        bits.golomb(0)
            .golomb(0)
            .put(0, 4)
            .flag(tiles.is_some())
            .flag(false);
        if let Some((columns, rows)) = tiles {
            bits.golomb(columns).golomb(rows).flag(true).flag(false);
        }
        bits.put(0, 4).golomb(0).flag(false);
        bits.unit(PPS)
    }

    fn sixteen_back(bits: &mut Writer) {
        bits.golomb(16).golomb(0);
        for _ in 0..16 {
            bits.golomb(0).flag(true);
        }
    }

    fn predicted_one_more(bits: &mut Writer) {
        bits.flag(true).flag(true).golomb(0);
        for _ in 0..=16 {
            bits.flag(true);
        }
    }

    fn out_of_range<T: std::fmt::Debug>(read: Result<T, H265Error>) -> &'static str {
        match read {
            Err(H265Error::OutOfRange(name)) => name,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_sets_made_up_here_read() {
        let sps = parse_sps(&Fields::default().sps()).unwrap();
        assert_eq!((sps.width, sps.log2_max_poc_lsb_minus4), (64, 4));
        let sps = parse_sps(
            &Fields {
                sets: (1, sixteen_back),
                ..Fields::default()
            }
            .sps(),
        )
        .unwrap();
        assert_eq!(sps.short_term_sets[0].before.len(), 16);
        assert_eq!(parse_pps(&pps(63, 15, Some((19, 21)))).unwrap().id, 63);
    }

    #[test]
    fn more_sub_layers_than_seven_are_refused() {
        let mut vps = Writer::default();
        vps.put(0, 4)
            .put(3, 2)
            .put(0, 6)
            .put(7, 3)
            .flag(true)
            .put(0xffff, 16);
        vps.put(0, 96 + 14 + 2)
            .flag(false)
            .golomb(0)
            .golomb(0)
            .golomb(0);
        assert_eq!(
            out_of_range(parse_vps(&vps.unit(VPS))),
            "vps_max_sub_layers_minus1"
        );
        let sps = Fields {
            sub_layers_minus1: 7,
            ..Fields::default()
        };
        assert_eq!(
            out_of_range(parse_sps(&sps.sps())),
            "sps_max_sub_layers_minus1"
        );
    }

    #[test]
    fn a_set_predicted_past_sixteen_pictures_is_refused() {
        let sps = Fields {
            sets: (2, |bits| {
                sixteen_back(bits);
                predicted_one_more(bits);
            }),
            ..Fields::default()
        };
        assert_eq!(out_of_range(parse_sps(&sps.sps())), "NumDeltaPocs");

        // The same, coded in a slice header.
        let sps = parse_sps(
            &Fields {
                sets: (1, sixteen_back),
                ..Fields::default()
            }
            .sps(),
        )
        .unwrap();
        let pps = parse_pps(&pps(0, 0, None)).unwrap();
        let mut slice = Writer::default();
        slice.flag(true).golomb(0).golomb(1).put(0, 8).flag(false);
        slice.flag(true).flag(true).golomb(0).golomb(0);
        for _ in 0..=16 {
            slice.flag(true);
        }
        let read = parse_slice(&slice.unit(1), |_| Some((pps.clone(), sps.clone())));
        assert_eq!(out_of_range(read), "NumDeltaPocs");

        let steps = Fields {
            sets: (1, |bits| {
                bits.golomb(1).golomb(0).golomb(1 << 15).flag(true);
            }),
            ..Fields::default()
        };
        assert_eq!(out_of_range(parse_sps(&steps.sps())), "delta_poc_s0_minus1");
        let moved = Fields {
            sets: (2, |bits| {
                bits.golomb(1).golomb(0).golomb(0).flag(true);
                bits.flag(true).flag(false).golomb(1 << 15);
            }),
            ..Fields::default()
        };
        assert_eq!(
            out_of_range(parse_sps(&moved.sps())),
            "abs_delta_rps_minus1"
        );
    }

    #[test]
    fn more_tiles_than_a_decoder_holds_are_refused() {
        assert_eq!(
            out_of_range(parse_pps(&pps(0, 0, Some((20, 0))))),
            "num_tile_columns_minus1"
        );
        assert_eq!(
            out_of_range(parse_pps(&pps(0, 0, Some((0, 22))))),
            "num_tile_rows_minus1"
        );
    }

    #[test]
    fn a_count_of_pictures_past_sixteen_bits_is_refused() {
        let sps = Fields {
            log2_max_poc_lsb_minus4: 13,
            ..Fields::default()
        };
        assert_eq!(
            out_of_range(parse_sps(&sps.sps())),
            "log2_max_pic_order_cnt_lsb_minus4"
        );
        let sps = Fields {
            max_dec_minus1: 16,
            ..Fields::default()
        };
        assert_eq!(
            out_of_range(parse_sps(&sps.sps())),
            "max_dec_pic_buffering_minus1"
        );
    }

    #[test]
    fn ids_past_their_range_are_refused() {
        let sps = Fields {
            id: 16,
            ..Fields::default()
        };
        assert_eq!(
            out_of_range(parse_sps(&sps.sps())),
            "sps_seq_parameter_set_id"
        );
        assert_eq!(
            out_of_range(parse_pps(&pps(64, 0, None))),
            "pps_pic_parameter_set_id"
        );
        assert_eq!(
            out_of_range(parse_pps(&pps(0, 16, None))),
            "pps_seq_parameter_set_id"
        );
    }

    #[test]
    fn block_sizes_out_of_range_are_refused() {
        for (blocks, name) in [
            ([0, 4, 0, 0], "log2_diff_max_min_luma_coding_block_size"),
            ([0, 0, 0, 0], "log2_diff_max_min_luma_coding_block_size"),
            ([0, 1, 1, 0], "log2_min_luma_transform_block_size_minus2"),
            ([1, 2, 0, 4], "log2_diff_max_min_luma_transform_block_size"),
        ] {
            let sps = Fields {
                blocks,
                ..Fields::default()
            };
            assert_eq!(out_of_range(parse_sps(&sps.sps())), name, "{blocks:?}");
        }
    }

    #[test]
    fn steps_are_told_between_neighbours() {
        let steps = ShortTermSet::steps_minus1(&[(-1, true), (-3, true)]);
        assert_eq!(&steps[..2], [0, 1]);
        assert_eq!(ShortTermSet::used_bits(&[(-1, true), (-3, false)]), 1);
    }

    #[test]
    fn conformance_crop_past_picture_size_is_refused() {
        for crop in [
            [20, 12, 0, 0],
            [0, 0, 16, 16],
            [u32::MAX - 1, 2, 0, 0],
            [0, 0, u32::MAX - 1, 2],
        ] {
            let sps = Fields {
                crop: Some(crop),
                ..Fields::default()
            };
            assert_eq!(
                out_of_range(parse_sps(&sps.sps())),
                "conformance_window",
                "{crop:?}"
            );
        }
    }

    #[test]
    fn large_signed_golomb_and_long_term_cycle_do_not_overflow() {
        let sps = parse_sps(
            &Fields {
                long_term_present: true,
                ..Fields::default()
            }
            .sps(),
        )
        .expect("SPS parses");
        let pps = parse_pps(&pps(0, 0, None)).expect("PPS parses");

        // IDR I-slice with signed Golomb code 0x8000_0000 (se(v) = -1_073_741_824).
        let mut neg_qp = Writer::default();
        neg_qp
            .flag(true)
            .flag(false)
            .golomb(0)
            .golomb(2)
            .golomb(0x8000_0000);
        assert_eq!(
            slice_quantizer(&neg_qp.unit(IDR_W_RADL), &pps, &sps),
            Some(26 - 1_073_741_824)
        );

        // IDR I-slice with signed Golomb code 0xFFFF_FFFD (se(v) = i32::MAX) overflows 26 + delta.
        let mut max_qp = Writer::default();
        max_qp
            .flag(true)
            .flag(false)
            .golomb(0)
            .golomb(2)
            .golomb(0xFFFF_FFFD);
        assert_eq!(slice_quantizer(&max_qp.unit(IDR_W_RADL), &pps, &sps), None);

        // Non-IDR slice with two coded long-term entries whose MSB cycles overflow u32.
        let mut lt_slice = Writer::default();
        lt_slice
            .flag(true)
            .golomb(0)
            .golomb(1)
            .put(0, 8)
            .flag(false)
            .golomb(0)
            .golomb(0)
            .golomb(2)
            .put(0, 8)
            .flag(true)
            .flag(true)
            .golomb(0x8000_0000)
            .put(0, 8)
            .flag(true)
            .flag(true)
            .golomb(0x8000_0000);
        assert_eq!(
            out_of_range(parse_slice(&lt_slice.unit(1), |_| Some((
                pps.clone(),
                sps.clone()
            )))),
            "delta_poc_msb_cycle_lt"
        );

        // Extreme POC deltas and long-term MSB cycles in References::picture must not panic.
        let mut refs = References {
            previous_poc: i32::MAX - 10,
            kept: Vec::new(),
            started: true,
        };
        let header = SliceHeader {
            nal_type: 1,
            temporal_id: 0,
            pps_id: 0,
            slice_type: 1,
            poc_lsb: 1,
            set: ShortTermSet {
                before: vec![(i32::MIN, true)],
                after: vec![(i32::MAX, true)],
                ..ShortTermSet::default()
            },
            set_index: None,
            set_bits: 0,
            long_term: vec![LongTerm {
                poc_lsb: 0,
                used: true,
                msb_cycle: Some(u32::MAX),
            }],
        };
        assert_eq!(refs.picture(&header, 8, 4), None);

        let mut refs_ok = References {
            previous_poc: 100,
            kept: Vec::new(),
            started: true,
        };
        let pic = refs_ok
            .picture(&header, 8, 4)
            .expect("valid POC with overflowing ref deltas reports missing");
        assert!(pic.missing);
        assert_eq!(pic.before, vec![None]);
        assert_eq!(pic.after, vec![None]);
        assert_eq!(pic.long_term, vec![None]);
    }
}
