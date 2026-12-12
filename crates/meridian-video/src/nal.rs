//! H.264 and H.265 NAL units: split out of the Annex B streams encoders
//! write, and the parameter sets an MP4 file keeps apart from its samples.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
}

impl Codec {
    fn unit_type(self, unit: &[u8]) -> u8 {
        let Some(&first) = unit.first() else {
            return 0;
        };
        match self {
            Self::H264 => first & 0x1f,
            Self::H265 => (first >> 1) & 0x3f,
        }
    }

    fn is_picture(self, unit: &[u8]) -> bool {
        let kind = self.unit_type(unit);
        match self {
            Self::H264 => (1..=5).contains(&kind),
            Self::H265 => kind < 32,
        }
    }
}

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// The parameter sets a stream starts with, by kind.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParameterSets {
    pub vps: Option<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
}

impl ParameterSets {
    /// Takes in the parameter sets of `stream`, which may hold pictures
    /// too.
    pub fn hear(&mut self, codec: Codec, stream: &[u8]) {
        for unit in units(stream) {
            self.take(codec, unit);
        }
    }

    /// Takes in the parameter sets ahead of the first picture in `stream`,
    /// where a picture's own come, without reading the picture through.
    pub fn hear_ahead(&mut self, codec: Codec, stream: &[u8]) {
        let mut next = start_after(stream, 0);
        while let Some(start) = next.filter(|&start| !codec.is_picture(&stream[start..])) {
            next = start_after(stream, start);
            self.take(codec, unit_at(stream, start, next));
        }
    }

    fn take(&mut self, codec: Codec, unit: &[u8]) {
        let kept = match (codec, codec.unit_type(unit)) {
            (Codec::H265, 32) => &mut self.vps,
            (Codec::H264, 7) | (Codec::H265, 33) => &mut self.sps,
            (Codec::H264, 8) | (Codec::H265, 34) => &mut self.pps,
            _ => return,
        };
        *kept = Some(unit.to_vec());
    }

    /// The sets as they start an Annex B stream.
    pub fn annex_b(&self) -> Vec<u8> {
        let mut stream = Vec::new();
        for set in [&self.vps, &self.sps, &self.pps].into_iter().flatten() {
            stream.extend_from_slice(&START_CODE);
            stream.extend_from_slice(set);
        }
        stream
    }

    /// The decoder configuration record of an MP4 sample entry: the body
    /// of `avcC` or `hvcC`; none until every set needed is heard.
    pub fn config(&self, codec: Codec) -> Option<Vec<u8>> {
        let (sps, pps) = (self.sps.as_deref()?, self.pps.as_deref()?);
        match codec {
            Codec::H264 => avc_config(sps, pps),
            Codec::H265 => hevc_config(self.vps.as_deref()?, sps, pps),
        }
    }
}

/// The NAL units of an Annex B stream, without their start codes, found
/// as they are asked for.
pub fn units(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut next = start_after(stream, 0);
    std::iter::from_fn(move || {
        let start = next?;
        next = start_after(stream, start);
        Some(unit_at(stream, start, next))
    })
}

fn unit_at(stream: &[u8], start: usize, next: Option<usize>) -> &[u8] {
    // A four byte start code, or trailing zeros, end in zeros.
    let mut end = next.map_or(stream.len(), |next| next - 3);
    while end > start && stream[end - 1] == 0 {
        end -= 1;
    }
    &stream[start..end]
}

fn start_after(stream: &[u8], from: usize) -> Option<usize> {
    let mut at = from;
    while let Some(one) = stream.get(at + 2..)?.iter().position(|&byte| byte == 1) {
        let one = at + 2 + one;
        if stream[one - 2] == 0 && stream[one - 1] == 0 {
            return Some(one + 1);
        }
        at = one - 1;
    }
    None
}

/// Where each picture of an Annex B H.265 stream lies in it, with the parameter
/// sets before it.
pub fn h265_pictures(stream: &[u8]) -> Vec<&[u8]> {
    let mut pictures = Vec::new();
    let mut start = None;
    let mut has_slice = false;
    let at = |unit: &[u8]| unit.as_ptr() as usize - stream.as_ptr() as usize;
    for unit in units(stream) {
        let Some(&first) = unit.first() else { continue };
        let kind = (first >> 1) & 0x3f;
        let slice = kind < 32;
        // The first slice of a picture has its top bit set after the header.
        let starts_picture = slice && unit.get(2).is_some_and(|byte| byte & 0x80 != 0);
        let header = (32..=39).contains(&kind);
        let offset = at(unit);
        let start_code_len = if stream[..offset].ends_with(&START_CODE) {
            4
        } else {
            3
        };
        let begins = offset.saturating_sub(start_code_len);
        if has_slice && (starts_picture || header) {
            if let Some(from) = start.take() {
                pictures.push(&stream[from..begins]);
            }
            has_slice = false;
        }
        start.get_or_insert(begins);
        has_slice |= slice;
    }
    if let Some(from) = start {
        pictures.push(&stream[from..]);
    }
    pictures
}

/// The size an H.265 sequence parameter set's pictures are coded at, cropped
/// to what shows.
pub fn h265_size(sps: &[u8]) -> Option<(u32, u32)> {
    let rbsp = unescape(sps.get(2..)?);
    let mut bits = Bits::new(&rbsp);
    bits.skip(4)?;
    let sub_layers = bits.read(3)? as usize;
    bits.skip(1)?;
    // General profile, tier and level.
    bits.skip(88 + 8)?;
    let mut present = Vec::with_capacity(sub_layers);
    for _ in 0..sub_layers {
        present.push((bits.bit()? == 1, bits.bit()? == 1));
    }
    if sub_layers > 0 {
        bits.skip(2 * (8 - sub_layers))?;
    }
    for (profile, level) in present {
        bits.skip(if profile { 88 } else { 0 } + if level { 8 } else { 0 })?;
    }
    bits.golomb()?;
    let chroma = bits.golomb()?;
    if chroma == 3 {
        bits.skip(1)?;
    }
    let width = bits.golomb()?;
    let height = bits.golomb()?;
    if bits.bit()? == 0 {
        return Some((width, height));
    }
    let (sub_x, sub_y) = match chroma {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let (left, right) = (bits.golomb()?, bits.golomb()?);
    let (top, bottom) = (bits.golomb()?, bits.golomb()?);
    Some((
        width.checked_sub(left.checked_add(right)?.checked_mul(sub_x)?)?,
        height.checked_sub(top.checked_add(bottom)?.checked_mul(sub_y)?)?,
    ))
}

/// The size an H.264 sequence parameter set's pictures are coded at, cropped
/// to what shows.
pub fn h264_size(sps: &[u8]) -> Option<(u32, u32)> {
    let rbsp = unescape(sps.get(1..)?);
    let mut bits = Bits::new(&rbsp);
    let profile = bits.read(8)?;
    bits.skip(16)?;
    bits.golomb()?;
    let mut chroma = 1_u32;
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma = bits.golomb()?;
        if chroma == 3 {
            bits.skip(1)?;
        }
        bits.golomb()?;
        bits.golomb()?;
        bits.skip(1)?;
        if bits.bit()? == 1 {
            let count = if chroma == 3 { 12 } else { 8 };
            for i in 0..count {
                if bits.bit()? == 1 {
                    let size = if i < 6 { 16 } else { 64 };
                    let (mut last, mut next) = (8_i32, 8_i32);
                    for _ in 0..size {
                        if next != 0 {
                            let delta = bits.signed_golomb()?;
                            if !(-128..=127).contains(&delta) {
                                return None;
                            }
                            next = (last + delta).rem_euclid(256);
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    }
    bits.golomb()?;
    let poc_type = bits.golomb()?;
    if poc_type == 0 {
        bits.golomb()?;
    } else if poc_type == 1 {
        bits.skip(1)?;
        bits.golomb()?;
        bits.golomb()?;
        let n = bits.golomb()?;
        for _ in 0..n {
            bits.golomb()?;
        }
    }
    bits.golomb()?;
    bits.skip(1)?;
    let width_mbs = bits.golomb()?.checked_add(1)?;
    let height_map_units = bits.golomb()?.checked_add(1)?;
    let frame_mbs_only = bits.bit()?;
    if frame_mbs_only == 0 {
        bits.skip(1)?;
    }
    bits.skip(1)?;
    let width = width_mbs.checked_mul(16)?;
    let height = height_map_units
        .checked_mul(16)?
        .checked_mul(2 - frame_mbs_only)?;
    if bits.bit()? == 0 {
        return Some((width, height));
    }
    let (left, right) = (bits.golomb()?, bits.golomb()?);
    let (top, bottom) = (bits.golomb()?, bits.golomb()?);
    let (sub_x, sub_y) = match chroma {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let crop_y = sub_y * (2 - frame_mbs_only);
    Some((
        width.checked_sub(left.checked_add(right)?.checked_mul(sub_x)?)?,
        height.checked_sub(top.checked_add(bottom)?.checked_mul(crop_y)?)?,
    ))
}

/// The coded picture size from an SPS of `codec`.
pub fn size(codec: Codec, sps: &[u8]) -> Option<(u32, u32)> {
    match codec {
        Codec::H265 => h265_size(sps),
        Codec::H264 => h264_size(sps),
    }
}

/// Adds an MP4 sample to an Annex B stream: each unit after a start code
/// in place of its length.
pub fn annex_b_into(sample: &[u8], stream: &mut Vec<u8>) {
    let mut rest = sample;
    while let Some((length, tail)) = rest.split_first_chunk::<4>() {
        let length = (u32::from_be_bytes(*length) as usize).min(tail.len());
        let (unit, after) = tail.split_at(length);
        stream.extend_from_slice(&START_CODE);
        stream.extend_from_slice(unit);
        rest = after;
    }
}

/// The pictures of `stream` as an MP4 sample: each unit after its length
/// in four bytes, the parameter sets left out.
pub fn sample(codec: Codec, stream: &[u8]) -> Vec<u8> {
    let mut sample = Vec::with_capacity(stream.len());
    for unit in units(stream) {
        if matches!(
            (codec, codec.unit_type(unit)),
            (Codec::H264, 7..=9) | (Codec::H265, 32..=35)
        ) {
            continue;
        }
        let length = u32::try_from(unit.len()).unwrap_or(u32::MAX);
        sample.extend_from_slice(&length.to_be_bytes());
        sample.extend_from_slice(unit);
    }
    sample
}

fn avc_config(sps: &[u8], pps: &[u8]) -> Option<Vec<u8>> {
    let (&profile, &compatibility, &level) = (sps.get(1)?, sps.get(2)?, sps.get(3)?);
    let mut config = vec![1, profile, compatibility, level, 0xff, 0xe1];
    push_unit(&mut config, sps)?;
    config.push(1);
    push_unit(&mut config, pps)?;
    if matches!(profile, 100 | 110 | 122 | 144) {
        // 4:2:0 in eight bits, as both encoders write.
        config.extend_from_slice(&[0xfc | 1, 0xf8, 0xf8, 0]);
    }
    Some(config)
}

fn hevc_config(vps: &[u8], sps: &[u8], pps: &[u8]) -> Option<Vec<u8>> {
    let rbsp = unescape(sps.get(2..)?);
    let mut bits = Bits::new(&rbsp);
    bits.read(4)?;
    let sub_layers = bits.read(3)? + 1;
    let nested = bits.read(1)?;
    // The general profile, tier and level: twelve bytes copied as they are.
    let profile_tier_level = rbsp.get(1..13)?;
    bits.skip(12 * 8)?;
    for _ in 1..sub_layers {
        bits.read(2)?;
    }
    if sub_layers > 1 {
        for _ in sub_layers..=8 {
            bits.read(2)?;
        }
    }
    // Sub-layers' own profiles and levels, which this never writes.
    bits.golomb()?;
    let chroma_format = bits.golomb()?;
    if chroma_format == 3 {
        bits.read(1)?;
    }
    bits.golomb()?;
    bits.golomb()?;
    if bits.read(1)? == 1 {
        for _ in 0..4 {
            bits.golomb()?;
        }
    }
    let luma_depth = bits.golomb()?;
    let chroma_depth = bits.golomb()?;

    let mut config = vec![1];
    config.extend_from_slice(profile_tier_level);
    config.extend_from_slice(&[
        0xf0,
        0,
        0xfc,
        0xfc | u8::try_from(chroma_format).ok()?,
        0xf8 | u8::try_from(luma_depth).ok()?,
        0xf8 | u8::try_from(chroma_depth).ok()?,
        0,
        0,
        u8::try_from((sub_layers << 3) | (nested << 2) | 3).ok()?,
        3,
    ]);
    for (kind, unit) in [(32, vps), (33, sps), (34, pps)] {
        config.push(0x80 | kind);
        config.extend_from_slice(&1u16.to_be_bytes());
        push_unit(&mut config, unit)?;
    }
    Some(config)
}

fn push_unit(config: &mut Vec<u8>, unit: &[u8]) -> Option<()> {
    config.extend_from_slice(&u16::try_from(unit.len()).ok()?.to_be_bytes());
    config.extend_from_slice(unit);
    Some(())
}

/// The payload without the emulation prevention bytes put in to keep
/// start codes out of it.
pub(crate) fn unescape(escaped: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(escaped.len());
    let mut zeros = 0;
    for &byte in escaped {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        payload.push(byte);
    }
    payload
}

pub(crate) struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    #[cfg(feature = "video")]
    pub(crate) fn position(&self) -> usize {
        self.at
    }

    pub(crate) fn bit(&mut self) -> Option<u32> {
        let byte = self.bytes.get(self.at / 8)?;
        let bit = (byte >> (7 - self.at % 8)) & 1;
        self.at += 1;
        Some(u32::from(bit))
    }

    pub(crate) fn read(&mut self, count: u32) -> Option<u32> {
        (0..count).try_fold(0, |value, _| Some((value << 1) | self.bit()?))
    }

    pub(crate) fn skip(&mut self, count: usize) -> Option<()> {
        self.at = self.at.checked_add(count)?;
        (self.at <= self.bytes.len() * 8).then_some(())
    }

    pub(crate) fn golomb(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.read(zeros)?)
    }

    pub(crate) fn signed_golomb(&mut self) -> Option<i32> {
        let value = self.golomb()?;
        let magnitude = i32::try_from(value.div_ceil(2)).ok()?;
        Some(if value % 2 == 1 {
            magnitude
        } else {
            -magnitude
        })
    }

    /// ITU-T H.264 `more_rbsp_data()`: true while bits remain before the final
    /// `rbsp_stop_one_bit` (`1` followed by zero padding).
    #[cfg(feature = "video")]
    pub(crate) fn more_rbsp_data(&self) -> bool {
        let mut end = self.bytes.len();
        while end > 0 && self.bytes[end - 1] == 0 {
            end -= 1;
        }
        if end == 0 {
            return false;
        }
        let trailing_zeros = self.bytes[end - 1].trailing_zeros() as usize;
        let stop_bit_pos = end * 8 - 1 - trailing_zeros;
        self.at < stop_bit_pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // As VA-API writes them for a 256x128 Main picture.
    const VPS: &[u8] = &[
        0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0xb0, 0x00, 0x00,
        0x03, 0x00, 0x00, 0x03, 0x00, 0x1e, 0x2c, 0x0c, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00,
        0x03, 0x00, 0x07, 0xa0,
    ];
    const SPS: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0xb0, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x1e, 0xa0, 0x08, 0x08, 0x08, 0x16, 0x24, 0xb9, 0x24, 0x29, 0x5a, 0x30, 0x16,
        0x80, 0x80, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x03, 0x00, 0xe2,
    ];
    const PPS: &[u8] = &[0x44, 0x01, 0xe0, 0x71, 0x81, 0x12];

    fn annex_b(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|unit| [&[0, 0, 0, 1][..], unit].concat())
            .collect()
    }

    #[test]
    fn units_come_out_whole_whatever_the_start_codes() {
        let stream = [&[0, 0, 0, 1, 0x67, 1, 0][..], &[0, 0, 1, 0x68, 2, 3]].concat();
        let units: Vec<&[u8]> = units(&stream).collect();
        assert_eq!(units, [&[0x67, 1][..], &[0x68, 2, 3]]);
    }

    #[test]
    fn a_sample_turns_back_into_the_units_it_came_from() {
        const PICTURE: &[u8] = &[0x26, 0x01, 0xaf];
        let mut stream = Vec::new();
        annex_b_into(
            &sample(Codec::H265, &annex_b(&[PICTURE, PICTURE])),
            &mut stream,
        );
        assert_eq!(units(&stream).collect::<Vec<_>>(), [PICTURE, PICTURE]);
    }

    #[test]
    fn pictures_are_cut_where_each_starts_and_keep_their_sets() {
        // First slices of two pictures, the second with a second slice of
        // its own, then sets and a third.
        const FIRST: &[u8] = &[0x02, 0x01, 0x80];
        const NEXT: &[u8] = &[0x02, 0x01, 0x40];
        const SET: &[u8] = &[0x42, 0x01];
        let stream = annex_b(&[SET, FIRST, FIRST, NEXT, SET, FIRST]);
        let cut: Vec<Vec<&[u8]>> = h265_pictures(&stream)
            .into_iter()
            .map(|picture| units(picture).collect())
            .collect();
        assert_eq!(cut, [vec![SET, FIRST], vec![FIRST, NEXT], vec![SET, FIRST]]);
    }

    #[test]
    fn h265_pictures_preserves_three_byte_start_code_boundaries() {
        const SET: &[u8] = &[0x42, 0x01, 0xab];
        const FIRST_A: &[u8] = &[0x02, 0x01, 0x80, 0xaa];
        const FIRST_B: &[u8] = &[0x02, 0x01, 0x80, 0xbb];
        const FIRST_C: &[u8] = &[0x02, 0x01, 0x80, 0xcc];

        let mut stream = Vec::new();
        for unit in [SET, FIRST_A, FIRST_B] {
            stream.extend_from_slice(&[0, 0, 1]);
            stream.extend_from_slice(unit);
        }
        stream.extend_from_slice(&START_CODE);
        stream.extend_from_slice(FIRST_C);

        let pictures = h265_pictures(&stream);
        assert_eq!(pictures.len(), 3);
        assert_eq!(
            pictures[0],
            [0, 0, 1, 0x42, 0x01, 0xab, 0, 0, 1, 0x02, 0x01, 0x80, 0xaa]
        );
        assert_eq!(pictures[1], [0, 0, 1, 0x02, 0x01, 0x80, 0xbb]);
        assert_eq!(pictures[2], [0, 0, 0, 1, 0x02, 0x01, 0x80, 0xcc]);

        let cut: Vec<Vec<&[u8]>> = pictures
            .into_iter()
            .map(|picture| units(picture).collect())
            .collect();
        assert_eq!(cut, [vec![SET, FIRST_A], vec![FIRST_B], vec![FIRST_C]]);
    }

    #[test]
    fn the_size_of_a_sequence_is_read_cropped() {
        assert_eq!(h265_size(SPS), Some((256, 128)));
    }

    #[test]
    fn only_the_sets_ahead_of_a_picture_are_heard_ahead() {
        let slice: &[u8] = &[0x26, 0x01, 0xaf];
        let later: &[u8] = &[0x42, 0x01, 0x07];
        let mut sets = ParameterSets::default();
        sets.hear_ahead(Codec::H265, &annex_b(&[VPS, PPS, slice, later]));
        assert_eq!(sets.vps.as_deref(), Some(VPS));
        assert_eq!(sets.pps.as_deref(), Some(PPS));
        assert_eq!(sets.sps, None);
    }

    #[test]
    fn a_stream_starts_with_its_sets_in_order() {
        let sets = ParameterSets {
            vps: Some(vec![1]),
            sps: Some(vec![2]),
            pps: Some(vec![3]),
        };
        assert_eq!(
            units(&sets.annex_b()).collect::<Vec<_>>(),
            [&[1u8][..], &[2], &[3]]
        );
    }

    #[test]
    fn a_sample_has_lengths_and_no_parameter_sets() {
        let slice: &[u8] = &[0x26, 0x01, 0xaf];
        let stream = annex_b(&[VPS, SPS, PPS, slice]);
        assert_eq!(sample(Codec::H265, &stream), [0, 0, 0, 3, 0x26, 0x01, 0xaf]);
    }

    #[test]
    fn hevc_config_carries_the_profile_and_the_sets() {
        let mut sets = ParameterSets::default();
        sets.hear(Codec::H265, &annex_b(&[VPS, SPS, PPS]));
        let config = sets.config(Codec::H265).expect("a configuration record");
        // Main profile, main tier, level 1.
        assert_eq!(config[1], 0x01);
        assert_eq!(config[12], 30);
        // 4:2:0, eight bits.
        assert_eq!(config[16..19], [0xfd, 0xf8, 0xf8]);
        assert_eq!(config[22], 3);
        assert_eq!(config[23], 0x80 | 32);
        assert_eq!(config[26..28], [0, 34]);
    }

    #[test]
    fn avc_config_of_high_profile_says_its_chroma() {
        let sps: &[u8] = &[0x67, 100, 0, 40, 0xac];
        let pps: &[u8] = &[0x68, 0xee];
        let mut sets = ParameterSets::default();
        sets.hear(Codec::H264, &annex_b(&[sps, pps]));
        let config = sets.config(Codec::H264).expect("a configuration record");
        assert_eq!(config[..6], [1, 100, 0, 40, 0xff, 0xe1]);
        assert_eq!(config[config.len() - 4..], [0xfd, 0xf8, 0xf8, 0]);
    }

    #[test]
    fn unescaping_drops_only_the_prevention_bytes() {
        assert_eq!(unescape(&[0, 0, 3, 1, 0, 3]), [0, 0, 1, 0, 3]);
    }

    #[test]
    fn h264_sps_size_is_parsed_with_cropping() {
        // Baseline 1920x1080 SPS (120x68 MBs = 1920x1088, bottom crop = 4 -> 8 px).
        let sps: &[u8] = &[
            0x67, 0x42, 0xc0, 0x28, 0xd9, 0x00, 0x78, 0x02, 0x27, 0xe5, 0x84, 0x00, 0x00, 0x03,
            0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xf0, 0x3c, 0x60, 0xc6, 0x58,
        ];
        assert_eq!(h264_size(sps), Some((1920, 1080)));
    }

    #[test]
    fn h264_size_rejects_overflowing_scaling_list_delta() {
        // High-profile SPS: profile=100, flags=0, level=40, sps_id=0 (1),
        // chroma=1 (010), bit_depth_luma=0 (1), bit_depth_chroma=0 (1),
        // qpprime=0 (0), scaling_matrix_present=1 (1), list0_present=1 (1),
        // then delta_scale = ue(0xFFFF_FFFD) -> se = i32::MAX (31 zeros + 1 + 30 ones + 0).
        let mut bits = Vec::new();
        for byte in [100u8, 0, 40] {
            for shift in (0..8).rev() {
                bits.push((byte >> shift) & 1 == 1);
            }
        }
        bits.extend([true, false, true, false, true, true, false, true, true]);
        bits.extend(std::iter::repeat_n(false, 31));
        bits.push(true);
        bits.extend(std::iter::repeat_n(true, 30));
        bits.push(false);
        while !bits.len().is_multiple_of(8) {
            bits.push(false);
        }
        let mut sps = vec![0x67];
        let mut zeros = 0usize;
        for chunk in bits.chunks(8) {
            let byte = chunk
                .iter()
                .fold(0u8, |acc, &bit| (acc << 1) | u8::from(bit));
            if zeros >= 2 && byte <= 3 {
                sps.push(0x03);
                zeros = 0;
            }
            sps.push(byte);
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
        assert_eq!(h264_size(&sps), None);
    }
}
