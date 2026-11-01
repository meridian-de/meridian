//! H.265 or H.264 encoded on the GPU through Vulkan Video: a picture
//! decoded on its own, then each picture from the one before, at a constant
//! quantizer, with no rate control.

#![expect(
    unsafe_code,
    reason = "Vulkan Video is called through raw function pointers"
)]

use std::{ptr, rc::Rc, time::Duration};

use ash::vk::{self, native};

use crate::{
    Encoded, Quality,
    gpu::{Called, Commands, Gpu, GpuError, Image, Readable},
    nal::{self, Codec, ParameterSets},
    place::Matrix,
};

const NO_REFERENCE: u8 = 0xff;

pub(crate) fn zeroed<T: Copy>() -> T {
    // SAFETY: only ever called for the bindgen structs of the std-video
    // headers: integers, bitfields and pointers, for which zero is valid.
    unsafe { std::mem::zeroed() }
}

struct Capabilities {
    alignment: u64,
    granularity: vk::Extent2D,
    smallest: vk::Extent2D,
    largest: vk::Extent2D,
    header_version: vk::ExtensionProperties,
    rate_control: vk::VideoEncodeRateControlModeFlagsKHR,
    qp: (i32, i32),
    ctb: u8,
    transform: (u8, u8),
    h264_syntax: vk::VideoEncodeH264StdFlagsKHR,
    level: u32,
}

fn with_profile<R>(codec: Codec, then: impl FnOnce(&vk::VideoProfileInfoKHR<'_>) -> R) -> R {
    let mut h265 = vk::VideoEncodeH265ProfileInfoKHR::default()
        .std_profile_idc(native::StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN);
    let mut h264 = vk::VideoEncodeH264ProfileInfoKHR::default()
        .std_profile_idc(native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH);
    let mut usage = vk::VideoEncodeUsageInfoKHR::default()
        .video_usage_hints(vk::VideoEncodeUsageFlagsKHR::RECORDING)
        .video_content_hints(vk::VideoEncodeContentFlagsKHR::DESKTOP)
        .tuning_mode(vk::VideoEncodeTuningModeKHR::LOW_LATENCY);
    let profile = vk::VideoProfileInfoKHR::default()
        .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
        .luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
        .chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8);
    let profile = match codec {
        Codec::H265 => profile
            .video_codec_operation(vk::VideoCodecOperationFlagsKHR::ENCODE_H265)
            .push_next(&mut h265),
        Codec::H264 => profile
            .video_codec_operation(vk::VideoCodecOperationFlagsKHR::ENCODE_H264)
            .push_next(&mut h264),
    }
    .push_next(&mut usage);
    then(&profile)
}

fn capabilities(gpu: &Gpu, codec: Codec) -> Result<Capabilities, GpuError> {
    let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
    with_profile(codec, |profile| {
        let mut h265 = vk::VideoEncodeH265CapabilitiesKHR::default();
        let mut h264 = vk::VideoEncodeH264CapabilitiesKHR::default();
        let mut encode = vk::VideoEncodeCapabilitiesKHR::default();
        let mut video = vk::VideoCapabilitiesKHR::default().push_next(&mut encode);
        video = match codec {
            Codec::H265 => video.push_next(&mut h265),
            Codec::H264 => video.push_next(&mut h264),
        };
        // SAFETY: the profile and the chain are valid for the call.
        unsafe {
            (encoding
                .video_instance
                .fp()
                .get_physical_device_video_capabilities_khr)(
                gpu.physical, profile, &raw mut video
            )
        }
        .result()
        .called("asking what the GPU encodes")?;
        let alignment = video.min_bitstream_buffer_size_alignment;
        let smallest = video.min_coded_extent;
        let largest = video.max_coded_extent;
        let header_version = video.std_header_version;
        let (ctb, transform, qp, level) = match codec {
            Codec::H265 => {
                let ctb = [
                    (vk::VideoEncodeH265CtbSizeFlagsKHR::TYPE_64, 6),
                    (vk::VideoEncodeH265CtbSizeFlagsKHR::TYPE_32, 5),
                    (vk::VideoEncodeH265CtbSizeFlagsKHR::TYPE_16, 4),
                ]
                .into_iter()
                .find(|(size, _)| h265.ctb_sizes.contains(*size))
                .map_or(4, |(_, log2)| log2);
                let sizes = [
                    (vk::VideoEncodeH265TransformBlockSizeFlagsKHR::TYPE_4, 2),
                    (vk::VideoEncodeH265TransformBlockSizeFlagsKHR::TYPE_8, 3),
                    (vk::VideoEncodeH265TransformBlockSizeFlagsKHR::TYPE_16, 4),
                    (vk::VideoEncodeH265TransformBlockSizeFlagsKHR::TYPE_32, 5),
                ];
                let supported: Vec<u8> = sizes
                    .into_iter()
                    .filter(|(size, _)| h265.transform_block_sizes.contains(*size))
                    .map(|(_, log2)| log2)
                    .collect();
                let transform = (
                    supported.first().copied().unwrap_or(2),
                    supported.last().copied().unwrap_or(5),
                );
                (
                    ctb,
                    transform,
                    (h265.min_qp, h265.max_qp),
                    h265.max_level_idc,
                )
            }
            Codec::H264 => (4, (2, 3), (h264.min_qp, h264.max_qp), h264.max_level_idc),
        };
        Ok(Capabilities {
            alignment,
            granularity: encode.encode_input_picture_granularity,
            smallest,
            largest,
            header_version,
            rate_control: encode.rate_control_modes,
            qp,
            ctb,
            transform,
            h264_syntax: h264.std_syntax_flags,
            level,
        })
    })
}

fn format(
    gpu: &Gpu,
    codec: Codec,
    usage: vk::ImageUsageFlags,
) -> Result<vk::VideoFormatPropertiesKHR<'static>, GpuError> {
    let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
    with_profile(codec, |profile| {
        let profiles = std::slice::from_ref(profile);
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
        let info = vk::PhysicalDeviceVideoFormatInfoKHR::default()
            .image_usage(usage)
            .push_next(&mut list);
        let query = encoding
            .video_instance
            .fp()
            .get_physical_device_video_format_properties_khr;
        let mut count = 0;
        // SAFETY: the info is valid; the first call asks the count, the
        // second fills room for it.
        unsafe {
            query(
                gpu.physical,
                &raw const info,
                &raw mut count,
                ptr::null_mut(),
            )
        }
        .result()
        .called("asking for the encoder's formats")?;
        let mut formats = vec![vk::VideoFormatPropertiesKHR::default(); count as usize];
        // SAFETY: as above.
        unsafe {
            query(
                gpu.physical,
                &raw const info,
                &raw mut count,
                formats.as_mut_ptr(),
            )
        }
        .result()
        .called("asking for the encoder's formats")?;
        formats
            .into_iter()
            .find(|format| format.format == vk::Format::G8_B8R8_2PLANE_420_UNORM)
            .map(|format| {
                vk::VideoFormatPropertiesKHR::default()
                    .format(format.format)
                    .image_create_flags(format.image_create_flags)
                    .image_type(format.image_type)
                    .image_tiling(format.image_tiling)
                    .image_usage_flags(format.image_usage_flags)
            })
            .ok_or(GpuError::NoEncoder)
    })
}

fn level(codec: Codec, (width, height): (u32, u32), rate: u32, largest: u32) -> u32 {
    let samples = u64::from(width) * u64::from(height);
    let per_second = samples * u64::from(rate);
    let level = match codec {
        Codec::H265 => {
            use native::{
                StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_1,
                StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_1,
                StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_2,
                StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_1,
                StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_2,
            };
            [
                (
                    2_228_224,
                    133_693_440,
                    StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_1,
                ),
                (
                    8_912_896,
                    534_773_760,
                    StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_1,
                ),
                (
                    8_912_896,
                    1_069_547_520,
                    StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_2,
                ),
                (
                    35_651_584,
                    2_139_095_040,
                    StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_1,
                ),
            ]
            .into_iter()
            .find(|&(most, most_per_second, _)| samples <= most && per_second <= most_per_second)
            .map_or(
                StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_2,
                |(_, _, level)| level,
            )
        }
        Codec::H264 => {
            use native::{
                StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_1,
                StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_1,
                StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_2,
                StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_1,
                StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_2,
            };
            let blocks = samples / 256;
            [
                (
                    8_192,
                    245_760,
                    StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_1,
                ),
                (
                    36_864,
                    983_040,
                    StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_1,
                ),
                (
                    36_864,
                    2_073_600,
                    StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_2,
                ),
                (
                    139_264,
                    8_355_840,
                    StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_1,
                ),
            ]
            .into_iter()
            .find(|&(most, most_per_second, _)| {
                blocks <= most && blocks * u64::from(rate) <= most_per_second
            })
            .map_or(
                StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_2,
                |(_, _, level)| level,
            )
        }
    };
    level.min(largest)
}

fn slot_index(slot: usize) -> i32 {
    i32::try_from(slot).unwrap_or(0)
}

/// The largest picture the GPU encodes in the codec it would pick.
pub fn largest(gpu: &Gpu) -> Option<(u32, u32)> {
    let encoding = gpu.encoding.as_ref()?;
    let codec = if encoding.h265 {
        Codec::H265
    } else {
        Codec::H264
    };
    let capabilities = capabilities(gpu, codec).ok()?;
    Some((capabilities.largest.width, capabilities.largest.height))
}

#[derive(Clone, Copy)]
struct Reference {
    slot: usize,
    /// Its order since the last picture decoded on its own.
    order: u32,
}

struct Flight {
    source: Image,
    bitstream: Readable,
    commands: Commands,
    encoding: Option<(Duration, bool)>,
}

/// Encodes on the GPU a picture behind: a picture's bits are read once the
/// one after it is handed over, so that the GPU encodes one while the next
/// is copied.
pub struct VideoEncoder {
    gpu: Rc<Gpu>,
    pub codec: Codec,
    matrix: Matrix,
    session: vk::VideoSessionKHR,
    memory: Vec<vk::DeviceMemory>,
    parameters: vk::VideoSessionParametersKHR,
    references: Image,
    slot_views: [vk::ImageView; 2],
    flights: [Flight; 2],
    next: usize,
    feedback: vk::QueryPool,
    sets: ParameterSets,
    /// The size encoded, past the picture where the encoder needs it.
    pub coded: (u32, u32),
    qp: i32,
    reference: Option<Reference>,
    keys: u32,
    started: bool,
}

impl VideoEncoder {
    /// An encoder of pictures `picture` large, at most `rate` a second, in
    /// the best codec the GPU encodes.
    ///
    /// # Errors
    /// When the GPU encodes neither codec at this size.
    pub fn new(
        gpu: &Rc<Gpu>,
        picture: (u32, u32),
        quality: Quality,
        rate: u32,
        matrix: Matrix,
    ) -> Result<Self, GpuError> {
        let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let mut failed = GpuError::NoEncoder;
        for (codec, offered) in [(Codec::H265, encoding.h265), (Codec::H264, encoding.h264)] {
            if !offered {
                continue;
            }
            match Self::with_codec(gpu, codec, picture, quality, rate, matrix) {
                Ok(encoder) => return Ok(encoder),
                Err(error) => {
                    tracing::warn!("cannot encode {codec:?} on the GPU: {error}");
                    failed = error;
                }
            }
        }
        Err(failed)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the encoder's parts, each made before what needs it"
    )]
    fn with_codec(
        gpu: &Rc<Gpu>,
        codec: Codec,
        picture: (u32, u32),
        quality: Quality,
        rate: u32,
        matrix: Matrix,
    ) -> Result<Self, GpuError> {
        let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let capabilities = capabilities(gpu, codec)?;
        if !capabilities
            .rate_control
            .contains(vk::VideoEncodeRateControlModeFlagsKHR::DISABLED)
        {
            return Err(GpuError::NoEncoder);
        }
        let align = |length: u32, granularity: u32, smallest: u32| {
            length.max(smallest).next_multiple_of(granularity.max(16))
        };
        let extent = (
            align(
                picture.0,
                capabilities.granularity.width,
                capabilities.smallest.width,
            ),
            align(
                picture.1,
                capabilities.granularity.height,
                capabilities.smallest.height,
            ),
        );
        if extent.0 > capabilities.largest.width || extent.1 > capabilities.largest.height {
            return Err(GpuError::TooLarge(extent));
        }
        let qp = match (codec, quality) {
            (Codec::H265, Quality::High) => 22,
            (Codec::H265, Quality::Standard) => 28,
            (Codec::H264, Quality::High) => 20,
            (Codec::H264, Quality::Standard) => 26,
        }
        .clamp(capabilities.qp.0, capabilities.qp.1);
        let source_format = format(
            gpu,
            codec,
            vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let reference_format = format(gpu, codec, vk::ImageUsageFlags::VIDEO_ENCODE_DPB_KHR)?;
        let device = &gpu.device;
        let video = &encoding.video;

        let references = video_image(gpu, codec, &reference_format, extent, false)?;
        let second = vk::ImageViewCreateInfo::default()
            .image(references.image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(reference_format.format)
            .subresource_range(crate::gpu::color_range().base_array_layer(1));
        // SAFETY: the info is valid for the call.
        let second = unsafe { device.create_image_view(&second, None) }
            .called("making the encoder's references")?;
        let slot_views = [references.view, second];
        let flight = || -> Result<Flight, GpuError> {
            let bitstream = with_profile(codec, |profile| {
                let profiles = std::slice::from_ref(profile);
                let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
                let size = u64::from(extent.0 * extent.1 * 3 / 2)
                    .next_multiple_of(capabilities.alignment.max(1));
                Readable::made(
                    gpu,
                    &vk::BufferCreateInfo::default()
                        .size(size)
                        .usage(vk::BufferUsageFlags::VIDEO_ENCODE_DST_KHR)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .push_next(&mut list),
                )
            })?;
            Ok(Flight {
                source: video_image(gpu, codec, &source_format, extent, true)?,
                bitstream,
                commands: Commands::new(gpu, encoding.family)?,
                encoding: None,
            })
        };
        let flights = [flight()?, flight()?];
        let session = with_profile(codec, |profile| {
            let info = vk::VideoSessionCreateInfoKHR::default()
                .queue_family_index(encoding.family)
                .video_profile(profile)
                .picture_format(source_format.format)
                .max_coded_extent(vk::Extent2D {
                    width: extent.0,
                    height: extent.1,
                })
                .reference_picture_format(reference_format.format)
                .max_dpb_slots(2)
                .max_active_reference_pictures(1)
                .std_header_version(&capabilities.header_version);
            let mut session = vk::VideoSessionKHR::null();
            // SAFETY: the info is valid for the call.
            unsafe {
                (video.fp().create_video_session_khr)(
                    device.handle(),
                    &raw const info,
                    ptr::null(),
                    &raw mut session,
                )
            }
            .result()
            .called("starting the encoder")
            .map(|()| session)
        })?;
        let mut encoder = Self {
            matrix,
            gpu: Rc::clone(gpu),
            codec,
            session,
            memory: Vec::new(),
            parameters: vk::VideoSessionParametersKHR::null(),
            references,
            slot_views,
            flights,
            next: 0,
            feedback: vk::QueryPool::null(),
            sets: ParameterSets::default(),
            coded: extent,
            qp,
            reference: None,
            keys: 0,
            started: false,
        };
        encoder.bind_memory()?;
        encoder.feedback = with_profile(codec, |profile| {
            let mut feedback = vk::QueryPoolVideoEncodeFeedbackCreateInfoKHR::default()
                .encode_feedback_flags(
                    vk::VideoEncodeFeedbackFlagsKHR::BITSTREAM_BUFFER_OFFSET
                        | vk::VideoEncodeFeedbackFlagsKHR::BITSTREAM_BYTES_WRITTEN,
                );
            let mut profile = *profile;
            let info = vk::QueryPoolCreateInfo::default()
                .query_type(vk::QueryType::VIDEO_ENCODE_FEEDBACK_KHR)
                .query_count(2)
                .push_next(&mut feedback)
                .push_next(&mut profile);
            // SAFETY: the chain is valid for the call.
            unsafe { device.create_query_pool(&info, None) }.called("making the encoder's feedback")
        })?;
        let level = level(codec, picture, rate, capabilities.level);
        encoder.parameters = match codec {
            Codec::H265 => encoder.h265_parameters(picture, &capabilities, level)?,
            Codec::H264 => encoder.h264_parameters(picture, &capabilities, level)?,
        };
        encoder.read_headers()?;
        Ok(encoder)
    }

    fn bind_memory(&mut self) -> Result<(), GpuError> {
        let encoding = self.gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let device = self.gpu.device.handle();
        let requirements = encoding
            .video
            .fp()
            .get_video_session_memory_requirements_khr;
        let mut count = 0;
        // SAFETY: the first call asks the count, the second fills room for
        // it.
        unsafe { requirements(device, self.session, &raw mut count, ptr::null_mut()) }
            .result()
            .called("asking the encoder's memory")?;
        let mut needed = vec![vk::VideoSessionMemoryRequirementsKHR::default(); count as usize];
        // SAFETY: as above.
        unsafe { requirements(device, self.session, &raw mut count, needed.as_mut_ptr()) }
            .result()
            .called("asking the encoder's memory")?;
        let mut binds = Vec::new();
        for need in &needed {
            let memory = self
                .gpu
                .allocate(
                    need.memory_requirements,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    "the encoder",
                )
                .or_else(|_| {
                    self.gpu.allocate(
                        need.memory_requirements,
                        vk::MemoryPropertyFlags::empty(),
                        "the encoder",
                    )
                })?;
            self.memory.push(memory);
            binds.push(
                vk::BindVideoSessionMemoryInfoKHR::default()
                    .memory_bind_index(need.memory_bind_index)
                    .memory(memory)
                    .memory_size(need.memory_requirements.size),
            );
        }
        // SAFETY: each memory was allocated for its requirement.
        unsafe {
            (encoding.video.fp().bind_video_session_memory_khr)(
                device,
                self.session,
                u32::try_from(binds.len()).unwrap_or(0),
                binds.as_ptr(),
            )
        }
        .result()
        .called("giving the encoder its memory")
    }

    fn create_parameters(
        &self,
        next: &mut dyn vk::ExtendsVideoSessionParametersCreateInfoKHR,
    ) -> Result<vk::VideoSessionParametersKHR, GpuError> {
        let encoding = self.gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let info = vk::VideoSessionParametersCreateInfoKHR::default()
            .video_session(self.session)
            .push_next(next);
        let mut parameters = vk::VideoSessionParametersKHR::null();
        // SAFETY: the info and its chain are valid for the call.
        unsafe {
            (encoding.video.fp().create_video_session_parameters_khr)(
                self.gpu.device.handle(),
                &raw const info,
                ptr::null(),
                &raw mut parameters,
            )
        }
        .result()
        .called("setting the encoder's parameters")?;
        Ok(parameters)
    }

    fn h265_parameters(
        &self,
        picture: (u32, u32),
        capabilities: &Capabilities,
        level: u32,
    ) -> Result<vk::VideoSessionParametersKHR, GpuError> {
        let mut tier_level: native::StdVideoH265ProfileTierLevel = zeroed();
        tier_level.flags.set_general_progressive_source_flag(1);
        tier_level.flags.set_general_frame_only_constraint_flag(1);
        tier_level.general_profile_idc =
            native::StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN;
        tier_level.general_level_idc = level;
        let mut buffering: native::StdVideoH265DecPicBufMgr = zeroed();
        buffering.max_dec_pic_buffering_minus1[0] = 1;

        let mut vps: native::StdVideoH265VideoParameterSet = zeroed();
        vps.flags.set_vps_temporal_id_nesting_flag(1);
        vps.flags.set_vps_sub_layer_ordering_info_present_flag(1);
        vps.pDecPicBufMgr = &raw const buffering;
        vps.pProfileTierLevel = &raw const tier_level;

        let mut vui: native::StdVideoH265SequenceParameterSetVui = zeroed();
        vui.flags.set_video_signal_type_present_flag(1);
        vui.flags.set_colour_description_present_flag(1);
        vui.video_format = 5;
        vui.colour_primaries = 1;
        vui.transfer_characteristics = 1;
        vui.matrix_coeffs = self.matrix.h273();

        let (width, height) = self.coded;
        let mut sps: native::StdVideoH265SequenceParameterSet = zeroed();
        sps.flags.set_sps_temporal_id_nesting_flag(1);
        sps.flags.set_sps_sub_layer_ordering_info_present_flag(1);
        sps.flags.set_amp_enabled_flag(1);
        sps.flags.set_vui_parameters_present_flag(1);
        if (width, height) != picture {
            sps.flags.set_conformance_window_flag(1);
            // In chroma samples, half the luma ones each way.
            sps.conf_win_right_offset = (width - picture.0) / 2;
            sps.conf_win_bottom_offset = (height - picture.1) / 2;
        }
        sps.chroma_format_idc =
            native::StdVideoH265ChromaFormatIdc_STD_VIDEO_H265_CHROMA_FORMAT_IDC_420;
        sps.pic_width_in_luma_samples = width;
        sps.pic_height_in_luma_samples = height;
        sps.log2_max_pic_order_cnt_lsb_minus4 = 4;
        sps.log2_min_luma_coding_block_size_minus3 = 0;
        sps.log2_diff_max_min_luma_coding_block_size = capabilities.ctb - 3;
        sps.log2_min_luma_transform_block_size_minus2 = capabilities.transform.0 - 2;
        sps.log2_diff_max_min_luma_transform_block_size =
            capabilities.transform.1 - capabilities.transform.0;
        let depth = capabilities.ctb - capabilities.transform.0;
        sps.max_transform_hierarchy_depth_inter = depth;
        sps.max_transform_hierarchy_depth_intra = depth;
        sps.pProfileTierLevel = &raw const tier_level;
        sps.pDecPicBufMgr = &raw const buffering;
        sps.pSequenceParameterSetVui = &raw const vui;

        let mut pps: native::StdVideoH265PictureParameterSet = zeroed();
        pps.flags.set_pps_loop_filter_across_slices_enabled_flag(1);

        let (vpss, spss, ppss) = ([vps], [sps], [pps]);
        let add = vk::VideoEncodeH265SessionParametersAddInfoKHR::default()
            .std_vp_ss(&vpss)
            .std_sp_ss(&spss)
            .std_pp_ss(&ppss);
        let mut info = vk::VideoEncodeH265SessionParametersCreateInfoKHR::default()
            .max_std_vps_count(1)
            .max_std_sps_count(1)
            .max_std_pps_count(1)
            .parameters_add_info(&add);
        self.create_parameters(&mut info)
    }

    fn h264_parameters(
        &self,
        picture: (u32, u32),
        capabilities: &Capabilities,
        level: u32,
    ) -> Result<vk::VideoSessionParametersKHR, GpuError> {
        let mut vui: native::StdVideoH264SequenceParameterSetVui = zeroed();
        vui.flags.set_video_signal_type_present_flag(1);
        vui.flags.set_color_description_present_flag(1);
        vui.video_format = 5;
        vui.colour_primaries = 1;
        vui.transfer_characteristics = 1;
        vui.matrix_coefficients = self.matrix.h273();

        let (width, height) = self.coded;
        let mut sps: native::StdVideoH264SequenceParameterSet = zeroed();
        sps.flags.set_direct_8x8_inference_flag(1);
        sps.flags.set_frame_mbs_only_flag(1);
        sps.flags.set_vui_parameters_present_flag(1);
        if (width, height) != picture {
            sps.flags.set_frame_cropping_flag(1);
            sps.frame_crop_right_offset = (width - picture.0) / 2;
            sps.frame_crop_bottom_offset = (height - picture.1) / 2;
        }
        sps.profile_idc = native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH;
        sps.level_idc = level;
        sps.chroma_format_idc =
            native::StdVideoH264ChromaFormatIdc_STD_VIDEO_H264_CHROMA_FORMAT_IDC_420;
        sps.log2_max_frame_num_minus4 = 5;
        sps.pic_order_cnt_type = native::StdVideoH264PocType_STD_VIDEO_H264_POC_TYPE_2;
        sps.max_num_ref_frames = 1;
        sps.pic_width_in_mbs_minus1 = width / 16 - 1;
        sps.pic_height_in_map_units_minus1 = height / 16 - 1;
        sps.pSequenceParameterSetVui = &raw const vui;

        let mut pps: native::StdVideoH264PictureParameterSet = zeroed();
        pps.flags.set_deblocking_filter_control_present_flag(1);
        if capabilities
            .h264_syntax
            .contains(vk::VideoEncodeH264StdFlagsKHR::ENTROPY_CODING_MODE_FLAG_SET)
        {
            pps.flags.set_entropy_coding_mode_flag(1);
        }
        if capabilities
            .h264_syntax
            .contains(vk::VideoEncodeH264StdFlagsKHR::TRANSFORM_8X8_MODE_FLAG_SET)
        {
            pps.flags.set_transform_8x8_mode_flag(1);
        }

        let (spss, ppss) = ([sps], [pps]);
        let add = vk::VideoEncodeH264SessionParametersAddInfoKHR::default()
            .std_sp_ss(&spss)
            .std_pp_ss(&ppss);
        let mut info = vk::VideoEncodeH264SessionParametersCreateInfoKHR::default()
            .max_std_sps_count(1)
            .max_std_pps_count(1)
            .parameters_add_info(&add);
        self.create_parameters(&mut info)
    }

    fn read_headers(&mut self) -> Result<(), GpuError> {
        let encoding = self.gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let mut h265 = vk::VideoEncodeH265SessionParametersGetInfoKHR::default()
            .write_std_vps(true)
            .write_std_sps(true)
            .write_std_pps(true);
        let mut h264 = vk::VideoEncodeH264SessionParametersGetInfoKHR::default()
            .write_std_sps(true)
            .write_std_pps(true);
        let info = vk::VideoEncodeSessionParametersGetInfoKHR::default()
            .video_session_parameters(self.parameters);
        let info = match self.codec {
            Codec::H265 => info.push_next(&mut h265),
            Codec::H264 => info.push_next(&mut h264),
        };
        let read = encoding
            .encode
            .fp()
            .get_encoded_video_session_parameters_khr;
        let device = self.gpu.device.handle();
        let mut size = 0;
        // SAFETY: the first call asks the size, the second fills room for
        // it.
        unsafe {
            read(
                device,
                &raw const info,
                ptr::null_mut(),
                &raw mut size,
                ptr::null_mut(),
            )
        }
        .result()
        .called("reading the parameter sets")?;
        let mut headers = vec![0u8; size];
        // SAFETY: as above.
        unsafe {
            read(
                device,
                &raw const info,
                ptr::null_mut(),
                &raw mut size,
                headers.as_mut_ptr().cast(),
            )
        }
        .result()
        .called("reading the parameter sets")?;
        headers.truncate(size);
        self.sets.hear(self.codec, &headers);
        Ok(())
    }

    /// The image to copy the next picture into, once `make_room` has made
    /// it free.
    pub fn source(&self) -> vk::Image {
        self.flights[self.next].source.image
    }

    /// The parameter sets, as an Annex B stream starts with them.
    pub fn parameter_sets(&self) -> Vec<u8> {
        self.sets.annex_b()
    }

    /// The `avcC` or `hvcC` record.
    pub fn config(&self) -> Option<Vec<u8>> {
        self.sets.config(self.codec)
    }

    /// Waits for the picture encoded two before the next, which the next
    /// takes the place of; its bits and when it was shown.
    ///
    /// # Errors
    /// When the GPU fails.
    pub fn make_room(&mut self) -> Result<Option<(Duration, Encoded)>, GpuError> {
        self.collect(self.next)
    }

    /// Encodes the picture copied into the source image, shown `at`, once
    /// `ready` is signaled, on its own when `key`, without waiting for it.
    ///
    /// # Errors
    /// When the GPU fails.
    pub fn encode(
        &mut self,
        ready: vk::SemaphoreSubmitInfo<'_>,
        key: bool,
        at: Duration,
    ) -> Result<(), GpuError> {
        let reference = if key { None } else { self.reference };
        let slot = reference.map_or(0, |reference| 1 - reference.slot);
        let order = reference.map_or(0, |reference| reference.order + 1);
        match self.codec {
            Codec::H265 => self.encode_h265(reference, slot, order)?,
            Codec::H264 => self.encode_h264(reference, slot, order)?,
        }
        let queue = self.queue();
        let flight = &mut self.flights[self.next];
        flight
            .commands
            .run(queue, std::slice::from_ref(&ready), &[])?;
        flight.encoding = Some((at, reference.is_none()));
        if reference.is_none() {
            self.keys += 1;
        }
        self.reference = Some(Reference { slot, order });
        self.next = 1 - self.next;
        Ok(())
    }

    /// Waits for every picture still being encoded; their bits, in order.
    ///
    /// # Errors
    /// When the GPU fails.
    pub fn finish(&mut self) -> Result<Vec<(Duration, Encoded)>, GpuError> {
        // The flight next to take a picture holds the older one.
        let older = self.collect(self.next)?;
        let newer = self.collect(1 - self.next)?;
        Ok(older.into_iter().chain(newer).collect())
    }

    fn collect(&mut self, index: usize) -> Result<Option<(Duration, Encoded)>, GpuError> {
        let flight = &mut self.flights[index];
        let Some((at, key)) = flight.encoding.take() else {
            return Ok(None);
        };
        flight.commands.wait()?;
        let mut feedback = [[0u32; 3]];
        // SAFETY: the query was ended in the run just waited for.
        unsafe {
            self.gpu.device.get_query_pool_results(
                self.feedback,
                u32::try_from(index).unwrap_or(0),
                &mut feedback,
                vk::QueryResultFlags::WAIT | vk::QueryResultFlags::WITH_STATUS_KHR,
            )
        }
        .called("reading what was encoded")?;
        let [offset, written, status] = feedback[0];
        if status.cast_signed() < 0 {
            return Err(GpuError::Encode(status.cast_signed()));
        }
        let bytes = flight.bitstream.bytes();
        let start = (offset as usize).min(bytes.len());
        let end = (start + written as usize).min(bytes.len());
        Ok(Some((
            at,
            Encoded {
                sample: nal::sample(self.codec, &bytes[start..end]),
                key,
            },
        )))
    }

    fn queue(&self) -> vk::Queue {
        self.gpu
            .encoding
            .as_ref()
            .map_or(self.gpu.queue, |encoding| encoding.queue)
    }

    fn picture(&self, slot: usize) -> vk::VideoPictureResourceInfoKHR<'static> {
        vk::VideoPictureResourceInfoKHR::default()
            .coded_extent(vk::Extent2D {
                width: self.coded.0,
                height: self.coded.1,
            })
            .image_view_binding(self.slot_views[slot])
    }

    fn encode_h265(
        &mut self,
        reference: Option<Reference>,
        slot: usize,
        order: u32,
    ) -> Result<(), GpuError> {
        use native::{
            StdVideoEncodeH265PictureInfo, StdVideoEncodeH265ReferenceInfo,
            StdVideoEncodeH265ReferenceListsInfo, StdVideoEncodeH265SliceSegmentHeader,
            StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_IDR,
            StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_P, StdVideoH265ShortTermRefPicSet,
            StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_I,
            StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_P,
        };
        let order = order.cast_signed();
        let picture_type = if reference.is_some() {
            StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_P
        } else {
            StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_IDR
        };
        let mut lists: StdVideoEncodeH265ReferenceListsInfo = zeroed();
        lists.RefPicList0 = [NO_REFERENCE; 15];
        lists.RefPicList1 = [NO_REFERENCE; 15];
        let mut rps: StdVideoH265ShortTermRefPicSet = zeroed();
        if let Some(reference) = reference {
            lists.RefPicList0[0] = reference.slot as u8;
            rps.num_negative_pics = 1;
            rps.used_by_curr_pic_s0_flag = 1;
        }
        let mut info: StdVideoEncodeH265PictureInfo = zeroed();
        info.flags.set_is_reference(1);
        info.flags.set_pic_output_flag(1);
        if reference.is_none() {
            info.flags.set_IrapPicFlag(1);
        }
        info.pic_type = picture_type;
        info.PicOrderCntVal = order;
        info.pRefLists = &raw const lists;
        info.pShortTermRefPicSet = &raw const rps;

        let mut header: StdVideoEncodeH265SliceSegmentHeader = zeroed();
        header.flags.set_first_slice_segment_in_pic_flag(1);
        header
            .flags
            .set_slice_loop_filter_across_slices_enabled_flag(1);
        header.slice_type = if reference.is_some() {
            StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_P
        } else {
            StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_I
        };
        header.MaxNumMergeCand = 5;
        let slices = [vk::VideoEncodeH265NaluSliceSegmentInfoKHR::default()
            .constant_qp(self.qp)
            .std_slice_segment_header(&header)];
        let mut picture = vk::VideoEncodeH265PictureInfoKHR::default()
            .nalu_slice_segment_entries(&slices)
            .std_picture_info(&info);

        let mut own: StdVideoEncodeH265ReferenceInfo = zeroed();
        own.pic_type = picture_type;
        own.PicOrderCntVal = order;
        let mut own = vk::VideoEncodeH265DpbSlotInfoKHR::default().std_reference_info(&own);
        let mut theirs: StdVideoEncodeH265ReferenceInfo = zeroed();
        let mut theirs_slot = vk::VideoEncodeH265DpbSlotInfoKHR::default();
        if let Some(reference) = reference {
            theirs.pic_type = if reference.order == 0 {
                StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_IDR
            } else {
                StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_P
            };
            theirs.PicOrderCntVal = reference.order.cast_signed();
            theirs_slot = theirs_slot.std_reference_info(&theirs);
        }
        self.record(reference, slot, &mut picture, &mut own, &mut theirs_slot)
    }

    fn encode_h264(
        &mut self,
        reference: Option<Reference>,
        slot: usize,
        order: u32,
    ) -> Result<(), GpuError> {
        use native::{
            StdVideoEncodeH264PictureInfo, StdVideoEncodeH264ReferenceInfo,
            StdVideoEncodeH264ReferenceListsInfo, StdVideoEncodeH264SliceHeader,
            StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_IDR,
            StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_P,
            StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_I,
            StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_P,
        };
        let picture_type = if reference.is_some() {
            StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_P
        } else {
            StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_IDR
        };
        let mut lists: StdVideoEncodeH264ReferenceListsInfo = zeroed();
        lists.RefPicList0 = [NO_REFERENCE; 32];
        lists.RefPicList1 = [NO_REFERENCE; 32];
        if let Some(reference) = reference {
            lists.RefPicList0[0] = reference.slot as u8;
        }
        // Frame numbers count up from each picture decoded on its own and
        // wrap at 512, as the sequence says.
        let frame_num = order % 512;
        let mut info: StdVideoEncodeH264PictureInfo = zeroed();
        info.flags.set_is_reference(1);
        if reference.is_none() {
            info.flags.set_IdrPicFlag(1);
        }
        info.idr_pic_id = (self.keys % 65536) as u16;
        info.primary_pic_type = picture_type;
        info.frame_num = frame_num;
        info.PicOrderCnt = (2 * order).cast_signed();
        info.pRefLists = &raw const lists;

        let mut header: StdVideoEncodeH264SliceHeader = zeroed();
        header.slice_type = if reference.is_some() {
            StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_P
        } else {
            StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_I
        };
        let slices = [vk::VideoEncodeH264NaluSliceInfoKHR::default()
            .constant_qp(self.qp)
            .std_slice_header(&header)];
        let mut picture = vk::VideoEncodeH264PictureInfoKHR::default()
            .nalu_slice_entries(&slices)
            .std_picture_info(&info);

        let mut own: StdVideoEncodeH264ReferenceInfo = zeroed();
        own.primary_pic_type = picture_type;
        own.FrameNum = frame_num;
        own.PicOrderCnt = (2 * order).cast_signed();
        let mut own = vk::VideoEncodeH264DpbSlotInfoKHR::default().std_reference_info(&own);
        let mut theirs: StdVideoEncodeH264ReferenceInfo = zeroed();
        let mut theirs_slot = vk::VideoEncodeH264DpbSlotInfoKHR::default();
        if let Some(reference) = reference {
            theirs.primary_pic_type = if reference.order == 0 {
                StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_IDR
            } else {
                StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_P
            };
            theirs.FrameNum = reference.order % 512;
            theirs.PicOrderCnt = (2 * reference.order).cast_signed();
            theirs_slot = theirs_slot.std_reference_info(&theirs);
        }
        self.record(reference, slot, &mut picture, &mut own, &mut theirs_slot)
    }

    fn record<P, S>(
        &mut self,
        reference: Option<Reference>,
        slot: usize,
        picture: &mut P,
        own: &mut S,
        theirs: &mut S,
    ) -> Result<(), GpuError>
    where
        P: vk::ExtendsVideoEncodeInfoKHR,
        S: vk::ExtendsVideoReferenceSlotInfoKHR,
    {
        let encoding = self.gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let device = &self.gpu.device;
        let flight = &self.flights[self.next];
        let query = u32::try_from(self.next).unwrap_or(0);
        let commands = flight.commands.begin()?;
        let own_picture = self.picture(slot);
        let source = vk::VideoPictureResourceInfoKHR::default()
            .coded_extent(vk::Extent2D {
                width: self.coded.0,
                height: self.coded.1,
            })
            .image_view_binding(flight.source.view);
        let theirs_picture = reference.map(|reference| self.picture(reference.slot));
        let setup = vk::VideoReferenceSlotInfoKHR::default()
            .slot_index(slot_index(slot))
            .picture_resource(&own_picture)
            .push_next(own);
        // The slots read, then the slot written, which is bound though not
        // yet active while coding.
        let mut bound: Vec<vk::VideoReferenceSlotInfoKHR<'_>> = Vec::new();
        if let (Some(reference), Some(picture)) = (reference, theirs_picture.as_ref()) {
            bound.push(
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(slot_index(reference.slot))
                    .picture_resource(picture)
                    .push_next(theirs),
            );
        }
        let read = bound.len();
        bound.push(
            vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(-1)
                .picture_resource(&own_picture),
        );
        let mut disabled = vk::VideoEncodeRateControlInfoKHR::default()
            .rate_control_mode(vk::VideoEncodeRateControlModeFlagsKHR::DISABLED);
        let mut disabling = vk::VideoEncodeRateControlInfoKHR::default()
            .rate_control_mode(vk::VideoEncodeRateControlModeFlagsKHR::DISABLED);
        let mut begin = vk::VideoBeginCodingInfoKHR::default()
            .video_session(self.session)
            .video_session_parameters(self.parameters)
            .reference_slots(&bound);
        if self.started {
            begin = begin.push_next(&mut disabled);
        }
        let encode_info = vk::VideoEncodeInfoKHR::default()
            .dst_buffer(flight.bitstream.buffer)
            .dst_buffer_range(flight.bitstream.size as u64)
            .src_picture_resource(source)
            .setup_reference_slot(&setup)
            .reference_slots(&bound[..read])
            .push_next(picture);
        let video = &encoding.video;
        // The picture before, which this one may predict from, is written
        // into its slot first: it may still be encoding, a run earlier on
        // the same queue.
        let into_slots = if self.started {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::VIDEO_ENCODE_KHR)
                .src_access_mask(vk::AccessFlags2::VIDEO_ENCODE_WRITE_KHR)
                .old_layout(vk::ImageLayout::VIDEO_ENCODE_DPB_KHR)
        } else {
            vk::ImageMemoryBarrier2::default().old_layout(vk::ImageLayout::UNDEFINED)
        }
        .dst_stage_mask(vk::PipelineStageFlags2::VIDEO_ENCODE_KHR)
        .dst_access_mask(
            vk::AccessFlags2::VIDEO_ENCODE_READ_KHR | vk::AccessFlags2::VIDEO_ENCODE_WRITE_KHR,
        )
        .new_layout(vk::ImageLayout::VIDEO_ENCODE_DPB_KHR)
        .image(self.references.image)
        .subresource_range(crate::gpu::color_range().layer_count(2));
        // SAFETY: the command buffer is recording on the encode family,
        // and everything referred to lives through the run, which is waited
        // for before the flight is used again or let go of.
        unsafe {
            device.cmd_reset_query_pool(commands, self.feedback, query, 1);
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(std::slice::from_ref(&into_slots)),
            );
            (video.fp().cmd_begin_video_coding_khr)(commands, &raw const begin);
            if !self.started {
                let mut control = vk::VideoCodingControlInfoKHR::default().flags(
                    vk::VideoCodingControlFlagsKHR::RESET
                        | vk::VideoCodingControlFlagsKHR::ENCODE_RATE_CONTROL,
                );
                control = control.push_next(&mut disabling);
                (video.fp().cmd_control_video_coding_khr)(commands, &raw const control);
            }
            device.cmd_begin_query(
                commands,
                self.feedback,
                query,
                vk::QueryControlFlags::empty(),
            );
            (encoding.encode.fp().cmd_encode_video_khr)(commands, &raw const encode_info);
            device.cmd_end_query(commands, self.feedback, query);
            (video.fp().cmd_end_video_coding_khr)(commands, &vk::VideoEndCodingInfoKHR::default());
        }
        self.started = true;
        Ok(())
    }
}

fn video_image(
    gpu: &Rc<Gpu>,
    codec: Codec,
    format: &vk::VideoFormatPropertiesKHR<'_>,
    (width, height): (u32, u32),
    source: bool,
) -> Result<Image, GpuError> {
    with_profile(codec, |profile| {
        let profiles = std::slice::from_ref(profile);
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
        let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let families = [gpu.family, encoding.family];
        let (usage, sharing) = if source {
            (
                vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR | vk::ImageUsageFlags::TRANSFER_DST,
                gpu.family != encoding.family,
            )
        } else {
            (vk::ImageUsageFlags::VIDEO_ENCODE_DPB_KHR, false)
        };
        let mut info = vk::ImageCreateInfo::default()
            .flags(format.image_create_flags)
            .image_type(format.image_type)
            .format(format.format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(if source { 1 } else { 2 })
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(format.image_tiling)
            .usage(usage)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut list);
        info = if sharing {
            info.sharing_mode(vk::SharingMode::CONCURRENT)
                .queue_family_indices(&families)
        } else {
            info.sharing_mode(vk::SharingMode::EXCLUSIVE)
        };
        Image::made(
            gpu,
            &info,
            format.format,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            if source {
                "the encoder's source"
            } else {
                "the encoder's references"
            },
        )
    })
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        let Some(encoding) = self.gpu.encoding.as_ref() else {
            return;
        };
        let device = &self.gpu.device;
        for flight in &self.flights {
            let _ = flight.commands.wait();
        }
        // SAFETY: every run was waited for.
        unsafe {
            device.destroy_image_view(self.slot_views[1], None);
            device.destroy_query_pool(self.feedback, None);
            if self.parameters != vk::VideoSessionParametersKHR::null() {
                (encoding.video.fp().destroy_video_session_parameters_khr)(
                    device.handle(),
                    self.parameters,
                    ptr::null(),
                );
            }
            (encoding.video.fp().destroy_video_session_khr)(
                device.handle(),
                self.session,
                ptr::null(),
            );
            for memory in self.memory.drain(..) {
                device.free_memory(memory, None);
            }
        }
    }
}
