//! H.265 or H.264 encoded on the GPU through Vulkan Video: a picture
//! decoded on its own, then each picture from the one before, at a constant
//! quantizer, with no rate control.

#![expect(
    unsafe_code,
    reason = "Vulkan Video is called through raw function pointers"
)]

use std::{ptr, rc::Rc, time::Duration};

use ash::vk::{
    self,
    native::{
        self, StdVideoEncodeH264PictureInfo, StdVideoEncodeH264ReferenceInfo,
        StdVideoEncodeH264ReferenceListsInfo, StdVideoEncodeH264SliceHeader,
        StdVideoEncodeH265PictureInfo, StdVideoEncodeH265ReferenceInfo,
        StdVideoEncodeH265ReferenceListsInfo, StdVideoEncodeH265SliceSegmentHeader,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_2,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_1,
        StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_2,
        StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_IDR,
        StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_P,
        StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_I,
        StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_P,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_1,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_1,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_2,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_1,
        StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_2,
        StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_IDR,
        StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_P, StdVideoH265ShortTermRefPicSet,
        StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_I,
        StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_P,
    },
};

use crate::{
    Encoded, Quality,
    gpu::{Called, Commands, Gpu, GpuError, Image, Readable},
    nal::{self, Codec, ParameterSets},
    place::{Depth, Matrix, Range},
    quantization,
};

const NO_REFERENCE: u8 = 0xff;

/// The finest quantizer rate control may choose. A still picture coded again
/// gets no better below it, as the encoder then skips what is left to add,
/// and a change after a still spell starts from that floor instead of from the
/// finest of all, which only a picture with nothing in it can afford.
const FINEST_QP: i32 = 12;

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
    quality_levels: u32,
    delta_maps: Option<(vk::Extent2D, (i32, i32))>,
    max_bitrate: u64,
    dpb_slots: u32,
    qp: (i32, i32),
    ctb: u8,
    transform: (u8, u8),
    h264_syntax: vk::VideoEncodeH264StdFlagsKHR,
    h265_syntax: vk::VideoEncodeH265StdFlagsKHR,
    level: u32,
}

pub(crate) fn picture_format(depth: Depth) -> vk::Format {
    match depth {
        Depth::Eight => vk::Format::G8_B8R8_2PLANE_420_UNORM,
        Depth::Ten => vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
    }
}

pub(crate) fn component_bits(depth: Depth) -> vk::VideoComponentBitDepthFlagsKHR {
    match depth {
        Depth::Eight => vk::VideoComponentBitDepthFlagsKHR::TYPE_8,
        Depth::Ten => vk::VideoComponentBitDepthFlagsKHR::TYPE_10,
    }
}

pub(crate) fn h265_profile(depth: Depth) -> native::StdVideoH265ProfileIdc {
    match depth {
        Depth::Eight => native::StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN,
        Depth::Ten => native::StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN_10,
    }
}

fn with_profile<R>(
    codec: Codec,
    depth: Depth,
    then: impl FnOnce(&mut vk::VideoProfileInfoKHR<'_>) -> R,
) -> R {
    let mut h265 =
        vk::VideoEncodeH265ProfileInfoKHR::default().std_profile_idc(h265_profile(depth));
    let mut h264 = vk::VideoEncodeH264ProfileInfoKHR::default()
        .std_profile_idc(native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH);
    let mut usage = vk::VideoEncodeUsageInfoKHR::default()
        .video_usage_hints(vk::VideoEncodeUsageFlagsKHR::RECORDING)
        .video_content_hints(vk::VideoEncodeContentFlagsKHR::DESKTOP)
        .tuning_mode(vk::VideoEncodeTuningModeKHR::LOW_LATENCY);
    let profile = vk::VideoProfileInfoKHR::default()
        .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
        .luma_bit_depth(component_bits(depth))
        .chroma_bit_depth(component_bits(depth));
    let mut profile = match codec {
        Codec::H265 => profile
            .video_codec_operation(vk::VideoCodecOperationFlagsKHR::ENCODE_H265)
            .push_next(&mut h265),
        Codec::H264 => profile
            .video_codec_operation(vk::VideoCodecOperationFlagsKHR::ENCODE_H264)
            .push_next(&mut h264),
    }
    .push_next(&mut usage);
    then(&mut profile)
}

fn capabilities(gpu: &Gpu, codec: Codec, depth: Depth) -> Result<Capabilities, GpuError> {
    let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
    with_profile(codec, depth, |profile| {
        let mut h265 = vk::VideoEncodeH265CapabilitiesKHR::default();
        let mut h264 = vk::VideoEncodeH264CapabilitiesKHR::default();
        let mut encode = vk::VideoEncodeCapabilitiesKHR::default();
        let mut maps = quantization::Capabilities::default();
        let mut deltas = match codec {
            Codec::H265 => quantization::DeltaRange::h265(),
            Codec::H264 => quantization::DeltaRange::h264(),
        };
        let mut video = vk::VideoCapabilitiesKHR::default().push_next(&mut encode);
        video = match codec {
            Codec::H265 => video.push_next(&mut h265),
            Codec::H264 => video.push_next(&mut h264),
        };
        if encoding.delta_maps {
            video = video.push_next(&mut maps).push_next(&mut deltas);
        }
        // SAFETY: the profile and the chain are valid for the call.
        unsafe {
            (encoding
                .video_instance
                .fp()
                .get_physical_device_video_capabilities_khr)(
                gpu.physical,
                &raw const *profile,
                &raw mut video,
            )
        }
        .result()
        .called("asking what the GPU encodes")?;
        let alignment = video.min_bitstream_buffer_size_alignment;
        let smallest = video.min_coded_extent;
        let largest = vk::Extent2D {
            width: video.max_coded_extent.width,
            height: video
                .max_coded_extent
                .height
                .min(tallest_encoded(gpu).unwrap_or(u32::MAX)),
        };
        let header_version = video.std_header_version;
        let dpb_slots = video.max_dpb_slots;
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
            quality_levels: encode.max_quality_levels,
            delta_maps: (encoding.delta_maps
                && encode.flags.contains(quantization::DELTA_MAP_CAPABILITY))
            .then_some((maps.largest, (deltas.min, deltas.max))),
            max_bitrate: encode.max_bitrate,
            dpb_slots,
            qp,
            ctb,
            transform,
            h264_syntax: h264.std_syntax_flags,
            h265_syntax: h265.std_syntax_flags,
            level,
        })
    })
}

/// The most rows a GPU encodes where its driver says more than it takes.
/// AMD's VCN 1 and 2 encoders code no more than 2176 rows, 34 rows of 64-pixel
/// blocks, while their kernel driver says 4096; a taller picture hangs the
/// encoder until the device is lost.
fn tallest_encoded(gpu: &Gpu) -> Option<u32> {
    const AMD: u32 = 0x1002;
    // SAFETY: the device comes from this instance.
    let properties = unsafe { gpu.instance.get_physical_device_properties(gpu.physical) };
    let vcn_1_or_2 = matches!(
        properties.device_id,
        // Raven, Picasso and Raven2.
        0x15d8 | 0x15dd
        // Renoir, Cezanne, Lucienne and Barcelo.
        | 0x1636 | 0x1638 | 0x164c | 0x15e7
        // Navi 10, 14 and 12.
        | 0x7310..=0x731f | 0x7340..=0x734f | 0x7360..=0x736f
    );
    (properties.vendor_id == AMD && vcn_1_or_2).then_some(2176)
}

fn format(
    gpu: &Gpu,
    codec: Codec,
    depth: Depth,
    usage: vk::ImageUsageFlags,
) -> Result<vk::VideoFormatPropertiesKHR<'static>, GpuError> {
    let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
    with_profile(codec, depth, |profile| {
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
            .find(|format| format.format == picture_format(depth))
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

fn delta_map_format(
    gpu: &Gpu,
    codec: Codec,
    depth: Depth,
    ctb: u8,
) -> Option<(vk::VideoFormatPropertiesKHR<'static>, vk::Extent2D, u32)> {
    let encoding = gpu.encoding.as_ref()?;
    with_profile(codec, depth, |profile| {
        let profiles = std::slice::from_ref(profile);
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
        let info = vk::PhysicalDeviceVideoFormatInfoKHR::default()
            .image_usage(quantization::DELTA_MAP_USAGE)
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
        .ok()?;
        let mut ctbs: Vec<_> = (0..count)
            .map(|_| quantization::H265FormatProperties::default())
            .collect();
        let mut texels: Vec<_> = ctbs
            .iter_mut()
            .map(|ctbs| {
                let mut texel = quantization::FormatProperties::default();
                if codec == Codec::H265 {
                    texel.p_next = (&raw mut *ctbs).cast();
                }
                texel
            })
            .collect();
        let mut formats: Vec<_> = texels
            .iter_mut()
            .map(|texel| vk::VideoFormatPropertiesKHR {
                p_next: (&raw mut *texel).cast(),
                ..Default::default()
            })
            .collect();
        // SAFETY: as above, each with room for its texel size chained.
        unsafe {
            query(
                gpu.physical,
                &raw const info,
                &raw mut count,
                formats.as_mut_ptr(),
            )
        }
        .result()
        .ok()?;
        let ctb = match ctb {
            6 => vk::VideoEncodeH265CtbSizeFlagsKHR::TYPE_64,
            5 => vk::VideoEncodeH265CtbSizeFlagsKHR::TYPE_32,
            _ => vk::VideoEncodeH265CtbSizeFlagsKHR::TYPE_16,
        };
        formats
            .iter()
            .zip(&texels)
            .zip(&ctbs)
            .filter(|((_, texel), ctbs)| {
                texel.texel.width > 0 && (codec == Codec::H264 || ctbs.ctbs.contains(ctb))
            })
            .filter_map(|((format, texel), _)| {
                let bytes = match format.format {
                    vk::Format::R8_SINT => 1,
                    vk::Format::R32_SINT => 4,
                    _ => return None,
                };
                Some((format, texel.texel, bytes))
            })
            .min_by_key(|(format, ..)| format.image_tiling != vk::ImageTiling::OPTIMAL)
            .map(|(format, texel, bytes)| {
                (
                    vk::VideoFormatPropertiesKHR::default()
                        .format(format.format)
                        .image_create_flags(format.image_create_flags)
                        .image_type(format.image_type)
                        .image_tiling(format.image_tiling)
                        .image_usage_flags(format.image_usage_flags),
                    texel,
                    bytes,
                )
            })
    })
}

fn level(codec: Codec, (width, height): (u32, u32), rate: u32, largest: u32) -> u32 {
    let samples = u64::from(width) * u64::from(height);
    let per_second = samples * u64::from(rate);
    let level = match codec {
        Codec::H265 => [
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
        .find(|&(max_samples, max_per_second, _)| {
            samples <= max_samples && per_second <= max_per_second
        })
        .map_or(
            StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_2,
            |(_, _, level)| level,
        ),
        Codec::H264 => {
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
    let capabilities = capabilities(gpu, codec, Depth::Eight).ok()?;
    Some((capabilities.largest.width, capabilities.largest.height))
}

#[derive(Clone, Copy)]
struct Reference {
    slot: usize,
    /// Its order since the last picture decoded on its own.
    order: u32,
}

/// What the encoder is asked to spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rate {
    /// Whatever a constant quantizer comes to.
    Constant,
    /// About so many bits a second.
    Bits(u64),
}

/// How a stream is encoded.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    pub quality: Quality,
    /// Most pictures a second.
    pub pictures: u32,
    pub matrix: Matrix,
    pub range: Range,
    /// Ten bits a sample where the GPU encodes them, eight otherwise.
    pub depth: Depth,
    pub rate: Rate,
    /// Pictures that can be kept to predict from at once, past the one being
    /// encoded. More than one lets a picture lost on the way be gone around.
    pub kept: usize,
    /// The encoder's quality level, held to those the GPU has: higher ones
    /// generally code a picture better in the same bits and take longer.
    pub quality_level: u32,
}

struct Flight {
    source: Image,
    bitstream: Readable,
    commands: Commands,
    encoding: Option<(Duration, bool)>,
    deltas: Option<(Image, bool)>,
}

#[derive(Clone, Copy)]
struct Maps {
    format: vk::Format,
    tiling: vk::ImageTiling,
    flags: vk::ImageCreateFlags,
    texel: vk::Extent2D,
    extent: vk::Extent2D,
    bytes: u32,
    range: (i32, i32),
}

/// How the encoder takes a change of quantizer for each block of a picture,
/// on top of what rate control chose: signed integers, row by row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaMap {
    /// How many blocks across and down.
    pub blocks: (u32, u32),
    /// The pixels a block stands for, across and down.
    pub block: (u32, u32),
    /// 1 or 4.
    pub bytes: u32,
    /// The furthest a change may go down and up.
    pub range: (i32, i32),
}

/// Encodes on the GPU a picture behind: a picture's bits are read once the
/// one after it is handed over, so that the GPU encodes one while the next
/// is copied.
pub struct VideoEncoder {
    gpu: Rc<Gpu>,
    pub codec: Codec,
    pub depth: Depth,
    matrix: Matrix,
    range: Range,
    session: vk::VideoSessionKHR,
    memory: Vec<vk::DeviceMemory>,
    parameters: vk::VideoSessionParametersKHR,
    references: Image,
    slot_views: Vec<vk::ImageView>,
    flights: [Flight; 2],
    next: usize,
    feedback: vk::QueryPool,
    sets: ParameterSets,
    /// The size encoded, past the picture where the encoder needs it.
    pub coded: (u32, u32),
    qp: i32,
    /// The pictures in slots, newest first; the newest is what the next is
    /// predicted from unless told otherwise.
    kept: Vec<Reference>,
    order: u32,
    keys: u32,
    started: bool,
    pictures: u32,
    rate: Rate,
    told_rate: Rate,
    rate_mode: vk::VideoEncodeRateControlModeFlagsKHR,
    max_bitrate: u64,
    maps: Option<Maps>,
    quality_level: u32,
    quality_levels: u32,
    finest_qp: i32,
    adaptive_offsets: bool,
}

impl VideoEncoder {
    /// An encoder of pictures `picture` large, in the best codec the GPU
    /// encodes.
    ///
    /// # Errors
    /// When the GPU encodes neither codec at this size.
    pub fn new(gpu: &Rc<Gpu>, picture: (u32, u32), settings: Settings) -> Result<Self, GpuError> {
        let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let mut failed = GpuError::NoEncoder;
        let tried = [
            (
                Codec::H265,
                Depth::Ten,
                encoding.h265 && settings.depth == Depth::Ten,
            ),
            (Codec::H265, Depth::Eight, encoding.h265),
            (Codec::H264, Depth::Eight, encoding.h264),
        ];
        for (codec, depth, offered) in tried {
            if !offered {
                continue;
            }
            match Self::with_codec(gpu, codec, depth, picture, settings) {
                Ok(encoder) => return Ok(encoder),
                Err(error) => {
                    tracing::warn!("cannot encode {codec:?} at {depth:?} bits on the GPU: {error}");
                    failed = error;
                }
            }
        }
        Err(failed)
    }

    /// An encoder of pictures `picture` large in `codec`.
    ///
    /// # Errors
    /// When the GPU does not encode `codec` at this size.
    pub fn new_codec(
        gpu: &Rc<Gpu>,
        codec: Codec,
        picture: (u32, u32),
        settings: Settings,
    ) -> Result<Self, GpuError> {
        let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let offered = match codec {
            Codec::H265 => encoding.h265,
            Codec::H264 => encoding.h264,
        };
        if !offered {
            return Err(GpuError::NoEncoder);
        }
        Self::with_codec(gpu, codec, Depth::Eight, picture, settings)
    }

    fn with_codec(
        gpu: &Rc<Gpu>,
        codec: Codec,
        depth: Depth,
        picture: (u32, u32),
        settings: Settings,
    ) -> Result<Self, GpuError> {
        let Settings {
            quality,
            pictures,
            matrix,
            range,
            rate,
            kept,
            quality_level,
            ..
        } = settings;
        let capabilities = capabilities(gpu, codec, depth)?;
        // Past the first one, kept pictures are only ever referred to in
        // H.265, where a picture says which it keeps.
        let wanted = match codec {
            Codec::H265 => kept.max(1) + 1,
            Codec::H264 => 2,
        };
        let slots = wanted.min(capabilities.dpb_slots as usize).max(2);
        let rate_mode = select_rate_mode(&capabilities, rate)?;
        let extent = aligned_extent(picture, &capabilities)?;
        let qp = initial_qp(codec, quality, &capabilities);
        let maps = delta_maps(gpu, codec, depth, extent, &capabilities);
        let source_format = format(
            gpu,
            codec,
            depth,
            vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let reference_format =
            format(gpu, codec, depth, vk::ImageUsageFlags::VIDEO_ENCODE_DPB_KHR)?;
        let references = video_image(
            gpu,
            (codec, depth),
            &reference_format,
            extent,
            slots as u32,
            false,
        )?;
        let slot_views = make_slot_views(gpu, references.image, reference_format.format, slots)?;
        let profile = (codec, depth);
        let flights = [
            make_flight(gpu, profile, &source_format, extent, &capabilities, maps)?,
            make_flight(gpu, profile, &source_format, extent, &capabilities, maps)?,
        ];
        let session = create_encode_session(
            gpu,
            profile,
            (source_format.format, reference_format.format),
            extent,
            slots as u32,
            &capabilities,
            maps.is_some(),
        )?;
        let mut encoder = Self {
            matrix,
            range,
            gpu: Rc::clone(gpu),
            codec,
            depth,
            session,
            memory: Vec::new(),
            parameters: vk::VideoSessionParametersKHR::null(),
            references,
            slot_views: slot_views.into_vec(),
            flights,
            next: 0,
            feedback: vk::QueryPool::null(),
            sets: ParameterSets::default(),
            coded: extent,
            qp,
            kept: Vec::new(),
            order: 0,
            keys: 0,
            started: false,
            pictures,
            rate,
            told_rate: Rate::Constant,
            rate_mode,
            max_bitrate: capabilities.max_bitrate,
            maps,
            quality_level: quality_level.min(capabilities.quality_levels.saturating_sub(1)),
            quality_levels: capabilities.quality_levels.max(1),
            finest_qp: FINEST_QP.clamp(capabilities.qp.0, capabilities.qp.1),
            adaptive_offsets: codec == Codec::H265
                && capabilities.h265_syntax.contains(
                    vk::VideoEncodeH265StdFlagsKHR::SAMPLE_ADAPTIVE_OFFSET_ENABLED_FLAG_SET,
                ),
        };
        encoder.bind_memory()?;
        encoder.feedback = create_feedback_pool(gpu, codec, depth)?;
        let level = level(codec, picture, pictures, capabilities.level);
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
        let mut maps = self
            .maps
            .map(|maps| quantization::SessionParameters::new(maps.texel));
        // Parameters are only used at the level they were made for.
        let mut level =
            vk::VideoEncodeQualityLevelInfoKHR::default().quality_level(self.quality_level);
        let mut info = vk::VideoSessionParametersCreateInfoKHR::default()
            .video_session(self.session)
            .push_next(next)
            .push_next(&mut level);
        if let Some(maps) = &mut maps {
            info = info.flags(quantization::MAP_COMPATIBLE).push_next(maps);
        }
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
        tier_level.general_profile_idc = h265_profile(self.depth);
        tier_level.general_level_idc = level;
        let mut buffering: native::StdVideoH265DecPicBufMgr = zeroed();
        buffering.max_dec_pic_buffering_minus1[0] = (self.slot_views.len() - 1) as u8;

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
        vui.flags
            .set_video_full_range_flag(u32::from(self.range == Range::Full));

        let (width, height) = self.coded;
        let mut sps: native::StdVideoH265SequenceParameterSet = zeroed();
        sps.flags.set_sps_temporal_id_nesting_flag(1);
        sps.flags.set_sps_sub_layer_ordering_info_present_flag(1);
        sps.flags.set_amp_enabled_flag(1);
        sps.flags
            .set_sample_adaptive_offset_enabled_flag(u32::from(self.adaptive_offsets));
        sps.flags.set_vui_parameters_present_flag(1);
        if (width, height) != picture {
            sps.flags.set_conformance_window_flag(1);
            // In chroma samples, half the luma ones each way.
            sps.conf_win_right_offset = (width - picture.0) / 2;
            sps.conf_win_bottom_offset = (height - picture.1) / 2;
        }
        sps.chroma_format_idc =
            native::StdVideoH265ChromaFormatIdc_STD_VIDEO_H265_CHROMA_FORMAT_IDC_420;
        let extra_bits = match self.depth {
            Depth::Eight => 0,
            Depth::Ten => 2,
        };
        sps.bit_depth_luma_minus8 = extra_bits;
        sps.bit_depth_chroma_minus8 = extra_bits;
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
        // Each block's quantizer may differ from the slice's by a map.
        pps.flags
            .set_cu_qp_delta_enabled_flag(u32::from(self.maps.is_some()));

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
        vui.flags
            .set_video_full_range_flag(u32::from(self.range == Range::Full));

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

    /// How it takes a change of quantizer for each block; none when the GPU
    /// takes no such maps.
    pub fn delta_map(&self) -> Option<DeltaMap> {
        self.maps.map(|maps| DeltaMap {
            blocks: (maps.extent.width, maps.extent.height),
            block: (maps.texel.width, maps.texel.height),
            bytes: maps.bytes,
            range: maps.range,
        })
    }

    /// Records on `commands`, run on the queue the source image is copied
    /// on, copying `deltas`, laid out as `delta_map` says, into the next
    /// picture's map.
    ///
    /// # Safety
    /// `commands` must be a recording command buffer on `gpu`'s graphics/copy
    /// queue family, and `deltas` must be a valid `vk::Buffer` on `gpu.device`
    /// with `TRANSFER_SRC` usage large enough for `delta_map()` and alive until
    /// the submission completes.
    pub unsafe fn record_deltas(&mut self, commands: vk::CommandBuffer, deltas: vk::Buffer) {
        let Some((maps, (map, written))) = self.maps.zip(self.flights[self.next].deltas.as_mut())
        else {
            return;
        };
        let range = crate::gpu::color_range();
        let writable = vk::ImageMemoryBarrier2::default()
            .dst_stage_mask(vk::PipelineStageFlags2::COPY)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .image(map.image)
            .subresource_range(range);
        let readable = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(quantization::MAP_LAYOUT)
            .image(map.image)
            .subresource_range(range);
        let region = vk::BufferImageCopy::default()
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            )
            .image_extent(vk::Extent3D {
                width: maps.extent.width,
                height: maps.extent.height,
                depth: 1,
            });
        let device = &self.gpu.device;
        // SAFETY: the command buffer is recording on the copying queue, and
        // the map is this flight's, free once its last picture was read.
        unsafe {
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().image_memory_barriers(&[writable]),
            );
            device.cmd_copy_buffer_to_image(
                commands,
                deltas,
                map.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().image_memory_barriers(&[readable]),
            );
        }
        *written = true;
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
    /// Predicted otherwise from the picture before it.
    ///
    /// # Safety
    /// `ready.semaphore` must be a valid semaphore handle on `self.gpu.device`
    /// that will be signaled once the source image (and any delta map) for the
    /// next flight is ready, and any previous flight in this slot must have
    /// been collected with [`Self::make_room`].
    ///
    /// # Errors
    /// When the GPU fails.
    pub unsafe fn encode(
        &mut self,
        ready: vk::SemaphoreSubmitInfo<'_>,
        key: bool,
        at: Duration,
    ) -> Result<(), GpuError> {
        let from = self.kept.first().map(|picture| picture.order);
        let keep = from.as_slice().to_vec();
        // SAFETY: caller upholds `encode_from`'s semaphore and flight invariants.
        unsafe { self.encode_from(ready, if key { None } else { from }, &keep, at) }.map(|_| ())
    }

    /// As `encode`, on its own only when there is nothing before it: its order.
    ///
    /// # Safety
    /// Same requirements as [`Self::encode`].
    ///
    /// # Errors
    /// When the GPU fails.
    pub unsafe fn encode_from_last(
        &mut self,
        ready: vk::SemaphoreSubmitInfo<'_>,
        at: Duration,
    ) -> Result<u32, GpuError> {
        let from = self.kept.first().map(|picture| picture.order);
        let keep = from.as_slice().to_vec();
        // SAFETY: caller upholds `encode_from`'s semaphore and flight invariants.
        unsafe { self.encode_from(ready, from, &keep, at) }
    }

    /// As `encode`, predicted from the kept picture numbered `from`, on its
    /// own when none or when that is not kept any more, and keeping only those
    /// in `keep`: its order since the last picture on its own.
    ///
    /// # Safety
    /// Same requirements as [`Self::encode`].
    ///
    /// # Errors
    /// When the GPU fails.
    pub unsafe fn encode_from(
        &mut self,
        ready: vk::SemaphoreSubmitInfo<'_>,
        from: Option<u32>,
        keep: &[u32],
        at: Duration,
    ) -> Result<u32, GpuError> {
        let reference = from.and_then(|from| self.kept.iter().find(|kept| kept.order == from));
        let reference = reference.copied();
        let order = if reference.is_some() {
            self.order + 1
        } else {
            0
        };
        if reference.is_none() {
            self.kept.clear();
        }
        let wanted: Vec<_> = self
            .kept
            .iter()
            .filter(|kept| {
                keep.contains(&kept.order)
                    || reference.is_some_and(|reference| reference.order == kept.order)
            })
            .copied()
            .collect();
        // What fits beside the picture being encoded, the one predicted from
        // above all.
        let room = self.slot_views.len() - 1;
        let mut kept = Vec::with_capacity(room);
        kept.extend(reference);
        for picture in wanted {
            if kept.len() < room && !kept.iter().any(|at: &Reference| at.order == picture.order) {
                kept.push(picture);
            }
        }
        kept.sort_by_key(|picture| std::cmp::Reverse(picture.order));
        self.kept = kept;
        let slot = (0..self.slot_views.len())
            .find(|slot| !self.kept.iter().any(|kept| kept.slot == *slot))
            .unwrap_or(0);
        match self.codec {
            Codec::H265 => self.encode_h265(reference, slot, order)?,
            Codec::H264 => self.encode_h264(reference, slot, order)?,
        }
        let queue = self.queue();
        let flight = &mut self.flights[self.next];
        // SAFETY: `flight.commands` was recorded for this encode queue and
        // `ready` is guaranteed valid by `encode_from`'s caller.
        unsafe {
            flight
                .commands
                .run(queue, std::slice::from_ref(&ready), &[])?;
        }
        flight.encoding = Some((at, reference.is_none()));
        if reference.is_none() {
            self.keys += 1;
        }
        self.kept.insert(0, Reference { slot, order });
        self.order = order;
        self.next = 1 - self.next;
        Ok(order)
    }

    /// How many quality levels the GPU has for the codec, from 0 up.
    pub fn quality_levels(&self) -> u32 {
        self.quality_levels
    }

    /// The quality level it codes at.
    pub fn quality_level(&self) -> u32 {
        self.quality_level
    }

    /// The finest quantizer rate control may choose.
    pub fn finest_qp(&self) -> i32 {
        self.finest_qp
    }

    /// Asks for about `bits` a second from the next picture on.
    pub fn set_rate(&mut self, bits: u64) {
        self.rate = Rate::Bits(bits.min(self.max_bitrate.max(1)));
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
        // SAFETY: `flight.commands.wait()` completed above, so the GPU is done
        // writing to `flight.bitstream`.
        let bytes = unsafe { flight.bitstream.bytes() };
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

    fn spends_bits(&self) -> bool {
        matches!(self.rate, Rate::Bits(_))
            && self.rate_mode != vk::VideoEncodeRateControlModeFlagsKHR::DISABLED
    }

    fn queue(&self) -> vk::Queue {
        self.gpu
            .encoding
            .as_ref()
            .map_or(self.gpu.queue, |encoding| encoding.queue)
    }

    fn h265_floor(&self) -> vk::VideoEncodeH265RateControlLayerInfoKHR<'static> {
        let qp = self.finest_qp;
        vk::VideoEncodeH265RateControlLayerInfoKHR::default()
            .use_min_qp(true)
            .min_qp(vk::VideoEncodeH265QpKHR {
                qp_i: qp,
                qp_p: qp,
                qp_b: qp,
            })
    }

    fn h264_floor(&self) -> vk::VideoEncodeH264RateControlLayerInfoKHR<'static> {
        let qp = self.finest_qp;
        vk::VideoEncodeH264RateControlLayerInfoKHR::default()
            .use_min_qp(true)
            .min_qp(vk::VideoEncodeH264QpKHR {
                qp_i: qp,
                qp_p: qp,
                qp_b: qp,
            })
    }

    fn layers<'a>(
        &self,
        rate: Rate,
        h265: &'a mut vk::VideoEncodeH265RateControlLayerInfoKHR<'static>,
        h264: &'a mut vk::VideoEncodeH264RateControlLayerInfoKHR<'static>,
    ) -> Vec<vk::VideoEncodeRateControlLayerInfoKHR<'a>> {
        let Rate::Bits(bits) = rate else {
            return Vec::new();
        };
        if self.rate_mode == vk::VideoEncodeRateControlModeFlagsKHR::DISABLED {
            return Vec::new();
        }
        let max_bitrate = if self.rate_mode == vk::VideoEncodeRateControlModeFlagsKHR::VBR {
            bits.saturating_add(bits / 2)
        } else {
            bits
        };
        let layer = vk::VideoEncodeRateControlLayerInfoKHR::default()
            .average_bitrate(bits)
            .max_bitrate(max_bitrate)
            .frame_rate_numerator(self.pictures.max(1))
            .frame_rate_denominator(1);
        vec![match self.codec {
            Codec::H265 => layer.push_next(h265),
            Codec::H264 => layer.push_next(h264),
        }]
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
        }
        // Every picture kept is said, or the decoder lets it go; only the one
        // predicted from is said to be used.
        let mut before = order;
        for (at, kept) in self.kept.iter().enumerate() {
            rps.delta_poc_s0_minus1[at] = (before.cast_unsigned() - kept.order - 1) as u16;
            before = kept.order.cast_signed();
            if reference.is_some_and(|reference| reference.order == kept.order) {
                rps.used_by_curr_pic_s0_flag |= 1 << at;
            }
        }
        rps.num_negative_pics = self.kept.len() as u8;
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
        header
            .flags
            .set_slice_sao_luma_flag(u32::from(self.adaptive_offsets));
        header
            .flags
            .set_slice_sao_chroma_flag(u32::from(self.adaptive_offsets));
        let slices = [vk::VideoEncodeH265NaluSliceSegmentInfoKHR::default()
            .constant_qp(if self.spends_bits() { 0 } else { self.qp })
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
            .constant_qp(if self.spends_bits() { 0 } else { self.qp })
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
        // SAFETY: previous run on this flight was awaited in `make_room`.
        let commands = unsafe { flight.commands.begin()? };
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
        let mut read: Vec<vk::VideoReferenceSlotInfoKHR<'_>> = Vec::new();
        if let (Some(reference), Some(picture)) = (reference, theirs_picture.as_ref()) {
            read.push(
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(slot_index(reference.slot))
                    .picture_resource(picture)
                    .push_next(theirs),
            );
        }
        let kept_pictures: Vec<_> = self
            .kept
            .iter()
            .map(|kept| self.picture(kept.slot))
            .collect();
        let bound = self.bound_slots(&kept_pictures, &own_picture);
        let (mut h265_told, mut h265_asked) = (self.h265_floor(), self.h265_floor());
        let (mut h264_told, mut h264_asked) = (self.h264_floor(), self.h264_floor());
        let told_layers = self.layers(self.told_rate, &mut h265_told, &mut h264_told);
        let asked_layers = self.layers(self.rate, &mut h265_asked, &mut h264_asked);
        // Enough headroom for keyframes and sudden motion without building a
        // multi-frame queue on the link.
        let buffer_ms = (4000 / self.pictures.max(1)).clamp(33, 60);
        let mut told_control = rate_control(self.rate_mode, &told_layers, buffer_ms);
        let mut asked_control = rate_control(self.rate_mode, &asked_layers, buffer_ms);
        let mut begin = vk::VideoBeginCodingInfoKHR::default()
            .video_session(self.session)
            .video_session_parameters(self.parameters)
            .reference_slots(&bound);
        if self.started {
            begin = begin.push_next(&mut told_control);
        }
        let mut map = self.delta_map_info(flight);
        let mut encode_info = vk::VideoEncodeInfoKHR::default()
            .dst_buffer(flight.bitstream.buffer)
            .dst_buffer_range(flight.bitstream.size as u64)
            .src_picture_resource(source)
            .setup_reference_slot(&setup)
            .reference_slots(&read)
            .push_next(picture);
        if let Some(map) = &mut map {
            encode_info = encode_info
                .flags(quantization::WITH_DELTA_MAP)
                .push_next(map);
        }
        let video = &encoding.video;
        let into_slots = self.dpb_barrier();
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
            if !self.started || self.rate != self.told_rate {
                self.record_coding_control(video, commands, &mut asked_control);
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
        self.told_rate = self.rate;
        if let Some((_, written)) = &mut self.flights[self.next].deltas {
            *written = false;
        }
        Ok(())
    }

    fn bound_slots<'a>(
        &self,
        kept_pictures: &'a [vk::VideoPictureResourceInfoKHR<'a>],
        own_picture: &'a vk::VideoPictureResourceInfoKHR<'a>,
    ) -> Vec<vk::VideoReferenceSlotInfoKHR<'a>> {
        // Every picture kept stays bound, then the slot written, which is not
        // yet active while coding.
        let mut bound: Vec<_> = self
            .kept
            .iter()
            .zip(kept_pictures)
            .map(|(kept, picture)| {
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(slot_index(kept.slot))
                    .picture_resource(picture)
            })
            .collect();
        bound.push(
            vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(-1)
                .picture_resource(own_picture),
        );
        bound
    }

    fn delta_map_info(&self, flight: &Flight) -> Option<quantization::MapInfo> {
        flight
            .deltas
            .as_ref()
            .filter(|(_, written)| *written)
            .zip(self.maps)
            .map(|((map, _), maps)| quantization::MapInfo::new(map.view, maps.extent))
    }

    fn dpb_barrier(&self) -> vk::ImageMemoryBarrier2<'static> {
        // The picture before, which this one may predict from, is written
        // into its slot first: it may still be encoding, a run earlier on
        // the same queue.
        if self.started {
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
        .subresource_range(crate::gpu::color_range().layer_count(self.slot_views.len() as u32))
    }

    /// Records video coding rate-control and initial reset commands inside an
    /// active video coding scope.
    ///
    /// # Safety
    /// `commands` must be a recording command buffer on the encode queue inside
    /// an active `vkCmdBeginVideoCodingKHR` scope for `self.session`, `video`
    /// must belong to `self.gpu.device`, and `asked_control` (with its `p_next`
    /// chain) must remain valid for the duration of the command call.
    unsafe fn record_coding_control(
        &self,
        video: &ash::khr::video_queue::Device,
        commands: vk::CommandBuffer,
        asked_control: &mut vk::VideoEncodeRateControlInfoKHR<'_>,
    ) {
        let flags = if self.started {
            vk::VideoCodingControlFlagsKHR::ENCODE_RATE_CONTROL
        } else {
            vk::VideoCodingControlFlagsKHR::RESET
                | vk::VideoCodingControlFlagsKHR::ENCODE_RATE_CONTROL
                | vk::VideoCodingControlFlagsKHR::ENCODE_QUALITY_LEVEL
        };
        let mut level =
            vk::VideoEncodeQualityLevelInfoKHR::default().quality_level(self.quality_level);
        let control = vk::VideoCodingControlInfoKHR::default()
            .flags(flags)
            .push_next(asked_control)
            .push_next(&mut level);
        // SAFETY: caller holds an active video coding scope on `commands` and
        // `asked_control` remains valid for the command call.
        unsafe {
            (video.fp().cmd_control_video_coding_khr)(commands, &raw const control);
        }
    }
}

fn select_rate_mode(
    capabilities: &Capabilities,
    rate: Rate,
) -> Result<vk::VideoEncodeRateControlModeFlagsKHR, GpuError> {
    // A constant rate can pad each picture out to its share, which is time
    // on the network for nothing and hides that a picture had little to
    // say. The most it may spend stays what is asked, so a variable rate
    // is held to it all the same.
    let rate_mode = [
        vk::VideoEncodeRateControlModeFlagsKHR::VBR,
        vk::VideoEncodeRateControlModeFlagsKHR::CBR,
    ]
    .into_iter()
    .find(|mode| capabilities.rate_control.contains(*mode))
    .unwrap_or(vk::VideoEncodeRateControlModeFlagsKHR::DISABLED);
    let needs_disabled = matches!(rate, Rate::Constant)
        || rate_mode == vk::VideoEncodeRateControlModeFlagsKHR::DISABLED;
    if needs_disabled
        && !capabilities
            .rate_control
            .contains(vk::VideoEncodeRateControlModeFlagsKHR::DISABLED)
    {
        return Err(GpuError::NoEncoder);
    }
    Ok(rate_mode)
}

fn aligned_extent(
    picture: (u32, u32),
    capabilities: &Capabilities,
) -> Result<(u32, u32), GpuError> {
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
    Ok(extent)
}

fn initial_qp(codec: Codec, quality: Quality, capabilities: &Capabilities) -> i32 {
    match (codec, quality) {
        (Codec::H265, Quality::High) => 22,
        (Codec::H265, Quality::Standard) => 28,
        (Codec::H264, Quality::High) => 20,
        (Codec::H264, Quality::Standard) => 26,
    }
    .clamp(capabilities.qp.0, capabilities.qp.1)
}

fn delta_maps(
    gpu: &Gpu,
    codec: Codec,
    depth: Depth,
    extent: (u32, u32),
    capabilities: &Capabilities,
) -> Option<Maps> {
    capabilities.delta_maps.and_then(|(largest, range)| {
        let (format, texel, bytes) = delta_map_format(gpu, codec, depth, capabilities.ctb)?;
        let blocks = vk::Extent2D {
            width: extent.0.div_ceil(texel.width),
            height: extent.1.div_ceil(texel.height),
        };
        (blocks.width <= largest.width && blocks.height <= largest.height).then_some(Maps {
            format: format.format,
            tiling: format.image_tiling,
            flags: format.image_create_flags,
            texel,
            extent: blocks,
            bytes,
            range,
        })
    })
}

fn make_slot_views(
    gpu: &Rc<Gpu>,
    image: vk::Image,
    format: vk::Format,
    slots: usize,
) -> Result<OwnedImageViews, GpuError> {
    let mut slot_views = OwnedImageViews::new(gpu, slots);
    for layer in 0..slots as u32 {
        let view = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(crate::gpu::color_range().base_array_layer(layer));
        // SAFETY: the info is valid for the call.
        let view = unsafe { gpu.device.create_image_view(&view, None) }
            .called("making the encoder's references")?;
        slot_views.push(view);
    }
    Ok(slot_views)
}

fn make_flight(
    gpu: &Rc<Gpu>,
    (codec, depth): (Codec, Depth),
    source_format: &vk::VideoFormatPropertiesKHR<'static>,
    extent: (u32, u32),
    capabilities: &Capabilities,
    maps: Option<Maps>,
) -> Result<Flight, GpuError> {
    let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
    let bitstream = with_profile(codec, depth, |profile| {
        let profiles = std::slice::from_ref(profile);
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
        let size = u64::from(extent.0 * extent.1 * 3 / 2 * depth.bytes())
            .next_multiple_of(capabilities.alignment.max(1));
        // SAFETY: `info` and `list` remain valid for `vkCreateBuffer`.
        unsafe {
            Readable::made(
                gpu,
                &vk::BufferCreateInfo::default()
                    .size(size)
                    .usage(vk::BufferUsageFlags::VIDEO_ENCODE_DST_KHR)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .push_next(&mut list),
            )
        }
    })?;
    Ok(Flight {
        source: video_image(gpu, (codec, depth), source_format, extent, 1, true)?,
        bitstream,
        commands: Commands::new(gpu, encoding.family)?,
        encoding: None,
        deltas: maps
            .map(|maps| map_image(gpu, (codec, depth), &maps).map(|map| (map, false)))
            .transpose()?,
    })
}

fn create_encode_session(
    gpu: &Gpu,
    (codec, depth): (Codec, Depth),
    (source_format, reference_format): (vk::Format, vk::Format),
    extent: (u32, u32),
    slots: u32,
    capabilities: &Capabilities,
    has_maps: bool,
) -> Result<vk::VideoSessionKHR, GpuError> {
    let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
    with_profile(codec, depth, |profile| {
        let info = vk::VideoSessionCreateInfoKHR::default()
            .flags(if has_maps {
                quantization::ALLOW_DELTA_MAP
            } else {
                vk::VideoSessionCreateFlagsKHR::empty()
            })
            .queue_family_index(encoding.family)
            .video_profile(profile)
            .picture_format(source_format)
            .max_coded_extent(vk::Extent2D {
                width: extent.0,
                height: extent.1,
            })
            .reference_picture_format(reference_format)
            .max_dpb_slots(slots)
            .max_active_reference_pictures(1)
            .std_header_version(&capabilities.header_version);
        let mut session = vk::VideoSessionKHR::null();
        // SAFETY: the info is valid for the call.
        unsafe {
            (encoding.video.fp().create_video_session_khr)(
                gpu.device.handle(),
                &raw const info,
                ptr::null(),
                &raw mut session,
            )
        }
        .result()
        .called("starting the encoder")
        .map(|()| session)
    })
}

fn create_feedback_pool(gpu: &Gpu, codec: Codec, depth: Depth) -> Result<vk::QueryPool, GpuError> {
    with_profile(codec, depth, |profile| {
        let mut feedback = vk::QueryPoolVideoEncodeFeedbackCreateInfoKHR::default()
            .encode_feedback_flags(
                vk::VideoEncodeFeedbackFlagsKHR::BITSTREAM_BUFFER_OFFSET
                    | vk::VideoEncodeFeedbackFlagsKHR::BITSTREAM_BYTES_WRITTEN,
            );
        // Push `profile` first while `info.p_next` is null so `profile`'s tail
        // stays null and never points into `feedback`; then prepend `feedback`.
        let info = vk::QueryPoolCreateInfo::default()
            .query_type(vk::QueryType::VIDEO_ENCODE_FEEDBACK_KHR)
            .query_count(2)
            .push_next(profile)
            .push_next(&mut feedback);
        // SAFETY: the chain is valid for the call and `profile`'s tail stays null.
        unsafe { gpu.device.create_query_pool(&info, None) }.called("making the encoder's feedback")
    })
}

fn rate_control<'a>(
    mode: vk::VideoEncodeRateControlModeFlagsKHR,
    layers: &'a [vk::VideoEncodeRateControlLayerInfoKHR<'a>],
    buffer_ms: u32,
) -> vk::VideoEncodeRateControlInfoKHR<'a> {
    let info = vk::VideoEncodeRateControlInfoKHR::default();
    if layers.is_empty() {
        return info.rate_control_mode(vk::VideoEncodeRateControlModeFlagsKHR::DISABLED);
    }
    info.rate_control_mode(mode)
        .layers(layers)
        .virtual_buffer_size_in_ms(buffer_ms)
        .initial_virtual_buffer_size_in_ms(buffer_ms * 3 / 4)
}

fn map_image(
    gpu: &Rc<Gpu>,
    (codec, depth): (Codec, Depth),
    maps: &Maps,
) -> Result<Image, GpuError> {
    with_profile(codec, depth, |profile| {
        let profiles = std::slice::from_ref(profile);
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
        let encoding = gpu.encoding.as_ref().ok_or(GpuError::NoEncoder)?;
        let families = [gpu.family, encoding.family];
        let mut info = vk::ImageCreateInfo::default()
            .flags(maps.flags)
            .image_type(vk::ImageType::TYPE_2D)
            .format(maps.format)
            .extent(vk::Extent3D {
                width: maps.extent.width,
                height: maps.extent.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(maps.tiling)
            .usage(quantization::DELTA_MAP_USAGE | vk::ImageUsageFlags::TRANSFER_DST)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut list);
        info = if gpu.family == encoding.family {
            info.sharing_mode(vk::SharingMode::EXCLUSIVE)
        } else {
            info.sharing_mode(vk::SharingMode::CONCURRENT)
                .queue_family_indices(&families)
        };
        // SAFETY: `info` and `list` remain valid for `vkCreateImage`.
        unsafe {
            Image::made(
                gpu,
                &info,
                maps.format,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
                "the encoder's quantizer map",
            )
        }
    })
}

fn video_image(
    gpu: &Rc<Gpu>,
    (codec, depth): (Codec, Depth),
    format: &vk::VideoFormatPropertiesKHR<'_>,
    (width, height): (u32, u32),
    layers: u32,
    source: bool,
) -> Result<Image, GpuError> {
    with_profile(codec, depth, |profile| {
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
            .array_layers(layers)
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
        // SAFETY: `info` and `list` remain valid for `vkCreateImage`.
        unsafe {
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
        }
    })
}

struct OwnedImageViews {
    gpu: Rc<Gpu>,
    views: Vec<vk::ImageView>,
}

impl OwnedImageViews {
    fn new(gpu: &Rc<Gpu>, capacity: usize) -> Self {
        Self {
            gpu: Rc::clone(gpu),
            views: Vec::with_capacity(capacity),
        }
    }

    fn push(&mut self, view: vk::ImageView) {
        self.views.push(view);
    }

    fn into_vec(mut self) -> Vec<vk::ImageView> {
        std::mem::take(&mut self.views)
    }
}

impl Drop for OwnedImageViews {
    fn drop(&mut self) {
        for view in self.views.drain(..) {
            // SAFETY: views were created on `self.gpu` before ownership moved to `VideoEncoder`.
            unsafe { self.gpu.device.destroy_image_view(view, None) };
        }
    }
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
            for view in self.slot_views.drain(..) {
                device.destroy_image_view(view, None);
            }
            if self.feedback != vk::QueryPool::null() {
                device.destroy_query_pool(self.feedback, None);
            }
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
