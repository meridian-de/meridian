//! H.264 parameter sets as parsed from the stream and marshaled into Vulkan
//! Video (`StdVideoH264SequenceParameterSet` / `StdVideoH264PictureParameterSet`).

use std::collections::BTreeMap;

use ash::vk::{self, native};

use crate::{
    h264::{self, H264Error, Pps, ScalingLists, Sps},
    video::zeroed,
};

#[derive(Default)]
pub struct ParameterSets {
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
    /// Parses an H.264 SPS or PPS NAL unit and reports whether the set changed.
    ///
    /// # Errors
    /// When the parameter set cannot be parsed.
    pub fn hear(&mut self, unit: &[u8]) -> Result<bool, H264Error> {
        Ok(match h264::nal_type(unit) {
            Some(h264::SPS) => {
                let set = h264::parse_sps(unit)?;
                replaced(&mut self.sps, set.id, set)
            }
            Some(h264::PPS) => {
                let set = h264::parse_pps(unit)?;
                replaced(&mut self.pps, set.id, set)
            }
            _ => false,
        })
    }

    pub fn of_picture(&self, id: u32) -> Option<(Pps, Sps)> {
        let pps = self.pps.get(&u8::try_from(id).ok()?)?;
        Some((pps.clone(), self.sps.get(&pps.sps_id)?.clone()))
    }
}

pub fn profile_idc(idc: u8) -> native::StdVideoH264ProfileIdc {
    match idc {
        66 => native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_BASELINE,
        77 => native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN,
        _ => native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH,
    }
}

fn level_idc(idc: u8) -> native::StdVideoH264LevelIdc {
    use native::{
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_0,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_2,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_3,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_2_0,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_2_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_2_2,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_3_0,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_3_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_3_2,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_0,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_2,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_0,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_2,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_0,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_2,
    };
    match idc {
        10 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_0,
        11 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_1,
        12 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_2,
        13 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_3,
        20 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_2_0,
        21 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_2_1,
        22 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_2_2,
        30 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_3_0,
        31 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_3_1,
        32 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_3_2,
        40 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_0,
        41 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_1,
        42 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_2,
        50 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_0,
        51 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_1,
        52 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_2,
        60 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_0,
        61 => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_1,
        _ => StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_2,
    }
}

fn std_scaling_lists(src: &ScalingLists) -> native::StdVideoH264ScalingLists {
    native::StdVideoH264ScalingLists {
        scaling_list_present_mask: src.present_mask,
        use_default_scaling_matrix_mask: src.use_default_mask,
        ScalingList4x4: src.list_4x4,
        ScalingList8x8: src.list_8x8,
    }
}

/// Calls `then` with a valid `VideoDecodeH264SessionParametersAddInfoKHR` borrowing
/// all converted SPS/PPS structures for the duration of the call.
#[expect(
    clippy::too_many_lines,
    reason = "populates Vulkan Video H.264 SPS and PPS structures while keeping pointer borrows alive"
)]
pub fn with_add_info<R>(
    sets: &ParameterSets,
    then: impl FnOnce(&vk::VideoDecodeH264SessionParametersAddInfoKHR<'_>) -> R,
) -> R {
    let sps_scalings: Vec<Option<native::StdVideoH264ScalingLists>> = sets
        .sps
        .values()
        .map(|s| s.scaling_lists.as_ref().map(std_scaling_lists))
        .collect();
    let sps_offsets: Vec<&[i32]> = sets
        .sps
        .values()
        .map(|s| s.offset_for_ref_frame.as_slice())
        .collect();

    let sps_list: Vec<native::StdVideoH264SequenceParameterSet> = sets
        .sps
        .values()
        .enumerate()
        .map(|(i, s)| {
            let mut std: native::StdVideoH264SequenceParameterSet = zeroed();
            std.flags
                .set_constraint_set0_flag(u32::from((s.constraint_flags >> 5) & 1));
            std.flags
                .set_constraint_set1_flag(u32::from((s.constraint_flags >> 4) & 1));
            std.flags
                .set_constraint_set2_flag(u32::from((s.constraint_flags >> 3) & 1));
            std.flags
                .set_constraint_set3_flag(u32::from((s.constraint_flags >> 2) & 1));
            std.flags
                .set_constraint_set4_flag(u32::from((s.constraint_flags >> 1) & 1));
            std.flags
                .set_constraint_set5_flag(u32::from(s.constraint_flags & 1));
            std.flags
                .set_direct_8x8_inference_flag(u32::from(s.direct_8x8_inference));
            std.flags
                .set_mb_adaptive_frame_field_flag(u32::from(s.mb_adaptive_frame_field));
            std.flags
                .set_frame_mbs_only_flag(u32::from(s.frame_mbs_only));
            std.flags
                .set_delta_pic_order_always_zero_flag(u32::from(s.delta_pic_order_always_zero));
            std.flags
                .set_gaps_in_frame_num_value_allowed_flag(u32::from(s.gaps_in_frame_num_allowed));
            std.flags
                .set_qpprime_y_zero_transform_bypass_flag(u32::from(
                    s.qpprime_y_zero_transform_bypass,
                ));
            std.flags
                .set_frame_cropping_flag(u32::from(s.crop.is_some()));
            std.flags
                .set_seq_scaling_matrix_present_flag(u32::from(s.scaling_lists.is_some()));

            std.profile_idc = profile_idc(s.profile_idc);
            std.level_idc = level_idc(s.level_idc);
            std.chroma_format_idc =
                native::StdVideoH264ChromaFormatIdc_STD_VIDEO_H264_CHROMA_FORMAT_IDC_420;
            std.seq_parameter_set_id = s.id;
            std.bit_depth_luma_minus8 = s.bit_depth_luma_minus8;
            std.bit_depth_chroma_minus8 = s.bit_depth_chroma_minus8;
            std.log2_max_frame_num_minus4 = s.log2_max_frame_num_minus4;
            std.pic_order_cnt_type = match s.pic_order_cnt_type {
                0 => native::StdVideoH264PocType_STD_VIDEO_H264_POC_TYPE_0,
                1 => native::StdVideoH264PocType_STD_VIDEO_H264_POC_TYPE_1,
                _ => native::StdVideoH264PocType_STD_VIDEO_H264_POC_TYPE_2,
            };
            std.offset_for_non_ref_pic = s.offset_for_non_ref_pic;
            std.offset_for_top_to_bottom_field = s.offset_for_top_to_bottom_field;
            std.log2_max_pic_order_cnt_lsb_minus4 = s.log2_max_pic_order_cnt_lsb_minus4;
            std.num_ref_frames_in_pic_order_cnt_cycle = s.offset_for_ref_frame.len() as u8;
            std.max_num_ref_frames = s.max_num_ref_frames;
            std.pic_width_in_mbs_minus1 = s.pic_width_in_mbs_minus1;
            std.pic_height_in_map_units_minus1 = s.pic_height_in_map_units_minus1;
            if let Some([left, right, top, bottom]) = s.crop {
                std.frame_crop_left_offset = left;
                std.frame_crop_right_offset = right;
                std.frame_crop_top_offset = top;
                std.frame_crop_bottom_offset = bottom;
            }
            if !sps_offsets[i].is_empty() {
                std.pOffsetForRefFrame = sps_offsets[i].as_ptr();
            }
            if let Some(scaling) = &sps_scalings[i] {
                std.pScalingLists = std::ptr::from_ref(scaling);
            }
            std
        })
        .collect();

    let pps_scalings: Vec<Option<native::StdVideoH264ScalingLists>> = sets
        .pps
        .values()
        .map(|p| p.scaling_lists.as_ref().map(std_scaling_lists))
        .collect();

    let pps_list: Vec<native::StdVideoH264PictureParameterSet> = sets
        .pps
        .values()
        .enumerate()
        .map(|(i, p)| {
            let mut std: native::StdVideoH264PictureParameterSet = zeroed();
            std.flags
                .set_transform_8x8_mode_flag(u32::from(p.transform_8x8_mode));
            std.flags
                .set_redundant_pic_cnt_present_flag(u32::from(p.redundant_pic_cnt_present));
            std.flags
                .set_constrained_intra_pred_flag(u32::from(p.constrained_intra_pred));
            std.flags.set_deblocking_filter_control_present_flag(u32::from(
                p.deblocking_filter_control_present,
            ));
            std.flags.set_weighted_pred_flag(u32::from(p.weighted_pred));
            std.flags.set_bottom_field_pic_order_in_frame_present_flag(
                u32::from(p.bottom_field_pic_order_in_frame_present),
            );
            std.flags
                .set_entropy_coding_mode_flag(u32::from(p.entropy_coding_mode));
            std.flags
                .set_pic_scaling_matrix_present_flag(u32::from(p.scaling_lists.is_some()));

            std.seq_parameter_set_id = p.sps_id;
            std.pic_parameter_set_id = p.id;
            std.num_ref_idx_l0_default_active_minus1 = p.num_ref_idx_l0_default_active_minus1;
            std.num_ref_idx_l1_default_active_minus1 = p.num_ref_idx_l1_default_active_minus1;
            std.weighted_bipred_idc = match p.weighted_bipred_idc {
                1 => native::StdVideoH264WeightedBipredIdc_STD_VIDEO_H264_WEIGHTED_BIPRED_IDC_EXPLICIT,
                2 => native::StdVideoH264WeightedBipredIdc_STD_VIDEO_H264_WEIGHTED_BIPRED_IDC_IMPLICIT,
                _ => native::StdVideoH264WeightedBipredIdc_STD_VIDEO_H264_WEIGHTED_BIPRED_IDC_DEFAULT,
            };
            std.pic_init_qp_minus26 = p.pic_init_qp_minus26;
            std.pic_init_qs_minus26 = p.pic_init_qs_minus26;
            std.chroma_qp_index_offset = p.chroma_qp_index_offset;
            std.second_chroma_qp_index_offset = p.second_chroma_qp_index_offset;
            if let Some(scaling) = &pps_scalings[i] {
                std.pScalingLists = std::ptr::from_ref(scaling);
            }
            std
        })
        .collect();

    let add = vk::VideoDecodeH264SessionParametersAddInfoKHR::default()
        .std_sp_ss(&sps_list)
        .std_pp_ss(&pps_list);
    then(&add)
}
