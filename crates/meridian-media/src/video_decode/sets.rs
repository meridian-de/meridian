//! A stream's parameter sets, as they are read and as Vulkan Video takes them.

use std::collections::BTreeMap;

use ash::vk::{self, native};

use crate::{
    h265::{self, Buffering, H265Error, Pps, ProfileTierLevel, ShortTermSet, Sps, Vps},
    video::zeroed,
};

/// The parameter sets a stream sent so far, each by its number.
#[derive(Default)]
pub struct ParameterSets {
    pub vps: BTreeMap<u8, Vps>,
    pub sps: BTreeMap<u8, Sps>,
    pub pps: BTreeMap<u8, Pps>,
}

fn replaced<T: PartialEq>(sets: &mut BTreeMap<u8, T>, id: u8, set: T) -> bool {
    if sets.get(&id) == Some(&set) {
        return false;
    }
    sets.insert(id, set);
    true
}

impl ParameterSets {
    /// Takes in a unit of the stream, if it is a set: whether anything changed.
    ///
    /// # Errors
    /// When it cannot be read.
    pub fn hear(&mut self, unit: &[u8]) -> Result<bool, H265Error> {
        Ok(match h265::nal_type(unit) {
            Some(h265::VPS) => {
                let set = h265::parse_vps(unit)?;
                replaced(&mut self.vps, set.id, set)
            }
            Some(h265::SPS) => {
                let set = h265::parse_sps(unit)?;
                replaced(&mut self.sps, set.id, set)
            }
            Some(h265::PPS) => {
                let set = h265::parse_pps(unit)?;
                replaced(&mut self.pps, set.id, set)
            }
            _ => false,
        })
    }

    /// The picture parameter set numbered `id` with the sequence it is of.
    pub fn of_picture(&self, id: u32) -> Option<(Pps, Sps)> {
        let pps = self.pps.get(&u8::try_from(id).ok()?)?;
        Some((pps.clone(), self.sps.get(&pps.sps_id)?.clone()))
    }
}

fn level(idc: u8) -> native::StdVideoH265LevelIdc {
    use native::{
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_1_0,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_2_0,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_2_1,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_3_0,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_3_1,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_0,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_1,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_0,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_1,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_2,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_0,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_1,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_2,
    };
    match idc {
        30 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_1_0,
        60 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_2_0,
        63 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_2_1,
        90 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_3_0,
        93 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_3_1,
        120 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_0,
        123 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_1,
        150 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_0,
        153 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_1,
        156 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_2,
        180 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_0,
        183 => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_1,
        _ => StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_2,
    }
}

fn tier_level(read: ProfileTierLevel) -> native::StdVideoH265ProfileTierLevel {
    let mut told: native::StdVideoH265ProfileTierLevel = zeroed();
    told.flags.set_general_tier_flag(u32::from(read.tier));
    told.flags
        .set_general_progressive_source_flag(u32::from(read.progressive));
    told.flags
        .set_general_interlaced_source_flag(u32::from(read.interlaced));
    told.flags
        .set_general_non_packed_constraint_flag(u32::from(read.non_packed));
    told.flags
        .set_general_frame_only_constraint_flag(u32::from(read.frame_only));
    told.general_profile_idc = u32::from(read.profile).cast_signed() as _;
    told.general_level_idc = level(read.level);
    told
}

fn buffer_manager(read: &Buffering) -> native::StdVideoH265DecPicBufMgr {
    native::StdVideoH265DecPicBufMgr {
        max_latency_increase_plus1: read.max_latency_plus1,
        max_dec_pic_buffering_minus1: read.max_dec_minus1,
        max_num_reorder_pics: read.max_reorder,
    }
}

fn short_term(read: &ShortTermSet) -> native::StdVideoH265ShortTermRefPicSet {
    let mut told: native::StdVideoH265ShortTermRefPicSet = zeroed();
    told.flags
        .set_inter_ref_pic_set_prediction_flag(u32::from(read.predicted));
    told.flags.set_delta_rps_sign(u32::from(read.delta_sign));
    told.delta_idx_minus1 = read.delta_index_minus1;
    told.use_delta_flag = read.use_delta as u16;
    told.abs_delta_rps_minus1 = read.abs_delta_minus1 as u16;
    told.used_by_curr_pic_flag = read.used_by_curr as u16;
    told.used_by_curr_pic_s0_flag = ShortTermSet::used_bits(&read.before);
    told.used_by_curr_pic_s1_flag = ShortTermSet::used_bits(&read.after);
    told.num_negative_pics = read.before.len() as u8;
    told.num_positive_pics = read.after.len() as u8;
    told.delta_poc_s0_minus1 = ShortTermSet::steps_minus1(&read.before);
    told.delta_poc_s1_minus1 = ShortTermSet::steps_minus1(&read.after);
    told
}

fn long_term(read: &Sps) -> native::StdVideoH265LongTermRefPicsSps {
    let mut told: native::StdVideoH265LongTermRefPicsSps = zeroed();
    for (at, (lsb, used)) in read
        .long_term_poc_lsb
        .iter()
        .zip(&read.long_term_used)
        .enumerate()
    {
        told.lt_ref_pic_poc_lsb_sps[at] = *lsb;
        told.used_by_curr_pic_lt_sps_flag |= u32::from(*used) << at;
    }
    told
}

fn std_sps(
    read: &Sps,
    tier: &native::StdVideoH265ProfileTierLevel,
    buffering: &native::StdVideoH265DecPicBufMgr,
    sets: &[native::StdVideoH265ShortTermRefPicSet],
    long: &native::StdVideoH265LongTermRefPicsSps,
) -> native::StdVideoH265SequenceParameterSet {
    let mut told: native::StdVideoH265SequenceParameterSet = zeroed();
    let flags = &mut told.flags;
    flags.set_sps_temporal_id_nesting_flag(u32::from(read.temporal_nesting));
    flags.set_conformance_window_flag(u32::from(read.crop.is_some()));
    flags.set_sps_sub_layer_ordering_info_present_flag(u32::from(read.ordering_info_present));
    flags.set_amp_enabled_flag(u32::from(read.amp));
    flags.set_sample_adaptive_offset_enabled_flag(u32::from(read.sao));
    flags.set_pcm_enabled_flag(u32::from(read.pcm.is_some()));
    flags.set_long_term_ref_pics_present_flag(u32::from(read.long_term_present));
    flags.set_sps_temporal_mvp_enabled_flag(u32::from(read.temporal_mvp));
    flags.set_strong_intra_smoothing_enabled_flag(u32::from(read.strong_intra));
    told.chroma_format_idc =
        native::StdVideoH265ChromaFormatIdc_STD_VIDEO_H265_CHROMA_FORMAT_IDC_420;
    told.pic_width_in_luma_samples = read.width;
    told.pic_height_in_luma_samples = read.height;
    told.bit_depth_luma_minus8 = read.bit_depth_luma_minus8;
    told.bit_depth_chroma_minus8 = read.bit_depth_chroma_minus8;
    told.sps_video_parameter_set_id = read.vps_id;
    told.sps_max_sub_layers_minus1 = read.sub_layers_minus1;
    told.sps_seq_parameter_set_id = read.id;
    told.log2_max_pic_order_cnt_lsb_minus4 = read.log2_max_poc_lsb_minus4;
    told.log2_min_luma_coding_block_size_minus3 = read.log2_min_cb_minus3;
    told.log2_diff_max_min_luma_coding_block_size = read.log2_diff_cb;
    told.log2_min_luma_transform_block_size_minus2 = read.log2_min_tb_minus2;
    told.log2_diff_max_min_luma_transform_block_size = read.log2_diff_tb;
    told.max_transform_hierarchy_depth_inter = read.max_depth_inter;
    told.max_transform_hierarchy_depth_intra = read.max_depth_intra;
    told.num_short_term_ref_pic_sets = sets.len() as u8;
    told.num_long_term_ref_pics_sps = read.long_term_poc_lsb.len() as u8;
    if let Some(pcm) = read.pcm {
        told.flags
            .set_pcm_loop_filter_disabled_flag(u32::from(pcm.loop_filter_disabled));
        told.pcm_sample_bit_depth_luma_minus1 = pcm.luma_bits_minus1;
        told.pcm_sample_bit_depth_chroma_minus1 = pcm.chroma_bits_minus1;
        told.log2_min_pcm_luma_coding_block_size_minus3 = pcm.log2_min_size_minus3;
        told.log2_diff_max_min_pcm_luma_coding_block_size = pcm.log2_diff_size;
    }
    if let Some([left, right, top, bottom]) = read.crop {
        told.conf_win_left_offset = left;
        told.conf_win_right_offset = right;
        told.conf_win_top_offset = top;
        told.conf_win_bottom_offset = bottom;
    }
    told.pProfileTierLevel = tier;
    told.pDecPicBufMgr = buffering;
    told.pShortTermRefPicSet = sets.as_ptr();
    told.pLongTermRefPicsSps = long;
    told
}

fn std_pps(read: &Pps, vps_id: u8) -> native::StdVideoH265PictureParameterSet {
    let mut told: native::StdVideoH265PictureParameterSet = zeroed();
    let flags = &mut told.flags;
    flags.set_dependent_slice_segments_enabled_flag(u32::from(read.dependent_slices));
    flags.set_output_flag_present_flag(u32::from(read.output_flag_present));
    flags.set_sign_data_hiding_enabled_flag(u32::from(read.sign_hiding));
    flags.set_cabac_init_present_flag(u32::from(read.cabac_init_present));
    flags.set_constrained_intra_pred_flag(u32::from(read.constrained_intra));
    flags.set_transform_skip_enabled_flag(u32::from(read.transform_skip));
    flags.set_cu_qp_delta_enabled_flag(u32::from(read.cu_qp_delta));
    flags.set_pps_slice_chroma_qp_offsets_present_flag(u32::from(read.slice_chroma_qp_offsets));
    flags.set_weighted_pred_flag(u32::from(read.weighted_pred));
    flags.set_weighted_bipred_flag(u32::from(read.weighted_bipred));
    flags.set_transquant_bypass_enabled_flag(u32::from(read.transquant_bypass));
    flags.set_tiles_enabled_flag(u32::from(read.tiles.is_some()));
    flags.set_entropy_coding_sync_enabled_flag(u32::from(read.entropy_sync));
    flags.set_pps_loop_filter_across_slices_enabled_flag(u32::from(read.loop_filter_across_slices));
    flags.set_deblocking_filter_control_present_flag(u32::from(read.deblocking_control));
    flags.set_deblocking_filter_override_enabled_flag(u32::from(read.deblocking_override));
    flags.set_pps_deblocking_filter_disabled_flag(u32::from(read.deblocking_disabled));
    flags.set_lists_modification_present_flag(u32::from(read.lists_modification));
    flags.set_slice_segment_header_extension_present_flag(u32::from(read.slice_header_extension));
    told.pps_pic_parameter_set_id = read.id;
    told.pps_seq_parameter_set_id = read.sps_id;
    told.sps_video_parameter_set_id = vps_id;
    told.num_extra_slice_header_bits = read.extra_slice_header_bits;
    told.num_ref_idx_l0_default_active_minus1 = read.ref_l0_default_minus1;
    told.num_ref_idx_l1_default_active_minus1 = read.ref_l1_default_minus1;
    told.init_qp_minus26 = read.init_qp_minus26;
    told.diff_cu_qp_delta_depth = read.diff_cu_qp_delta_depth;
    told.pps_cb_qp_offset = read.cb_qp_offset;
    told.pps_cr_qp_offset = read.cr_qp_offset;
    told.pps_beta_offset_div2 = read.beta_offset_div2;
    told.pps_tc_offset_div2 = read.tc_offset_div2;
    told.log2_parallel_merge_level_minus2 = read.log2_parallel_merge_minus2;
    if let Some(tiles) = &read.tiles {
        told.flags
            .set_uniform_spacing_flag(u32::from(tiles.uniform));
        told.flags
            .set_loop_filter_across_tiles_enabled_flag(u32::from(tiles.loop_filter_across));
        told.num_tile_columns_minus1 = tiles.columns_minus1;
        told.num_tile_rows_minus1 = tiles.rows_minus1;
        for (into, width) in told
            .column_width_minus1
            .iter_mut()
            .zip(&tiles.column_widths_minus1)
        {
            *into = *width;
        }
        for (into, height) in told
            .row_height_minus1
            .iter_mut()
            .zip(&tiles.row_heights_minus1)
        {
            *into = *height;
        }
    }
    told
}

/// Runs `then` with every set told, as a session's parameters are made from.
pub fn with_add_info<R>(
    told: &ParameterSets,
    then: impl FnOnce(&vk::VideoDecodeH265SessionParametersAddInfoKHR<'_>) -> R,
) -> R {
    let vps_tiers: Vec<_> = told
        .vps
        .values()
        .map(|set| tier_level(set.profile))
        .collect();
    let vps_buffering: Vec<_> = told
        .vps
        .values()
        .map(|set| buffer_manager(&set.buffering))
        .collect();
    let vps: Vec<_> = told
        .vps
        .values()
        .zip(vps_tiers.iter().zip(&vps_buffering))
        .map(|(set, (tier, buffering))| {
            let mut std: native::StdVideoH265VideoParameterSet = zeroed();
            std.flags
                .set_vps_temporal_id_nesting_flag(u32::from(set.temporal_nesting));
            std.flags
                .set_vps_sub_layer_ordering_info_present_flag(u32::from(set.ordering_info_present));
            std.vps_video_parameter_set_id = set.id;
            std.vps_max_sub_layers_minus1 = set.sub_layers_minus1;
            std.pProfileTierLevel = tier;
            std.pDecPicBufMgr = buffering;
            std
        })
        .collect();
    let sps_tiers: Vec<_> = told
        .sps
        .values()
        .map(|set| tier_level(set.profile))
        .collect();
    let sps_buffering: Vec<_> = told
        .sps
        .values()
        .map(|set| buffer_manager(&set.buffering))
        .collect();
    let short_terms: Vec<Vec<_>> = told
        .sps
        .values()
        .map(|set| set.short_term_sets.iter().map(short_term).collect())
        .collect();
    let long_terms: Vec<_> = told.sps.values().map(long_term).collect();
    let sps: Vec<_> = told
        .sps
        .values()
        .enumerate()
        .map(|(at, set)| {
            std_sps(
                set,
                &sps_tiers[at],
                &sps_buffering[at],
                &short_terms[at],
                &long_terms[at],
            )
        })
        .collect();
    let pps: Vec<_> = told
        .pps
        .values()
        .map(|set| {
            let vps_id = told.sps.get(&set.sps_id).map_or(0, |sps| sps.vps_id);
            std_pps(set, vps_id)
        })
        .collect();
    then(
        &vk::VideoDecodeH265SessionParametersAddInfoKHR::default()
            .std_vp_ss(&vps)
            .std_sp_ss(&sps)
            .std_pp_ss(&pps),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h265::parse_sps;

    #[test]
    fn a_sequence_of_ten_bits_is_told_to_the_decoder_as_ten_bits() {
        // As the encoder here writes Main 10, 256 by 128.
        let hex = "42010102200000030090000003000003007ba00808081365ae490a5489b808083004";
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or_default())
            .collect();
        let read = parse_sps(&bytes).expect("the sequence parses");
        let told = std_sps(
            &read,
            &tier_level(read.profile),
            &buffer_manager(&read.buffering),
            &[],
            &long_term(&read),
        );
        assert_eq!(
            (told.bit_depth_luma_minus8, told.bit_depth_chroma_minus8),
            (2, 2)
        );
    }
}
