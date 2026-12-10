//! H.265 and H.264 decoded on the GPU through Vulkan Video, each picture copied
//! into a buffer the compositor takes: a decoder's own images are rarely ones a
//! display or another process can use.

#![expect(
    unsafe_code,
    reason = "Vulkan Video is called through raw function pointers"
)]

mod h264_sets;
mod sets;
mod to_rgb;

use std::{
    collections::VecDeque,
    os::fd::{FromRawFd, OwnedFd},
    ptr,
    rc::Rc,
};

use ash::vk::{
    self,
    native::{
        self, StdVideoDecodeH264PictureInfo, StdVideoDecodeH264ReferenceInfo,
        StdVideoDecodeH265PictureInfo, StdVideoDecodeH265ReferenceInfo,
    },
};

use crate::{
    gpu::{
        Called, Commands, Decoding, Gpu, GpuError, Image, Planes, Readable, Timeline, color_range,
    },
    h264,
    h265::{self, PictureReferences, References, SliceHeader},
    nal::{self, Codec},
    place::Depth,
    video::{component_bits, h265_profile, picture_format, zeroed},
};

use sets::ParameterSets;
use to_rgb::ToRgb;

const LINEAR: u64 = 0;
const NV12: u32 = u32::from_le_bytes(*b"NV12");
const P010: u32 = u32::from_le_bytes(*b"P010");
const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const START_CODE: [u8; 3] = [0, 0, 1];
const NO_REFERENCE: u8 = 0xff;
const OUTPUTS: usize = 4;
/// Display engines want rows at least this far apart in a linear buffer.
const ROW_ALIGNMENT: u32 = 256;
const PLANE_ALIGNMENT: u32 = 4096;

/// What a picture is handed to the compositor as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Luma and chroma as decoded: NV12, or P010 for ten bits a sample.
    Yuv,
    /// For a compositor that does not take NV12.
    Rgb,
}

#[derive(Clone, Copy)]
enum Profile {
    H265(Depth),
    H264(native::StdVideoH264ProfileIdc),
}

impl Profile {
    fn depth(self) -> Depth {
        match self {
            Self::H265(depth) => depth,
            Self::H264(_) => Depth::Eight,
        }
    }
}

fn with_profile<R>(
    profile_kind: Profile,
    then: impl FnOnce(&vk::VideoProfileInfoKHR<'_>) -> R,
) -> R {
    let depth = profile_kind.depth();
    let mut h265 =
        vk::VideoDecodeH265ProfileInfoKHR::default().std_profile_idc(h265_profile(depth));
    let mut h264 = vk::VideoDecodeH264ProfileInfoKHR::default()
        .std_profile_idc(match profile_kind {
            Profile::H264(idc) => idc,
            Profile::H265(_) => native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH,
        })
        .picture_layout(vk::VideoDecodeH264PictureLayoutFlagsKHR::PROGRESSIVE);
    let mut usage = vk::VideoDecodeUsageInfoKHR::default()
        .video_usage_hints(vk::VideoDecodeUsageFlagsKHR::STREAMING);
    let profile = vk::VideoProfileInfoKHR::default()
        .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
        .luma_bit_depth(component_bits(depth))
        .chroma_bit_depth(component_bits(depth));
    let profile = match profile_kind {
        Profile::H265(_) => profile
            .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_H265)
            .push_next(&mut h265),
        Profile::H264(_) => profile
            .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_H264)
            .push_next(&mut h264),
    }
    .push_next(&mut usage);
    then(&profile)
}

struct Capabilities {
    smallest: vk::Extent2D,
    largest: vk::Extent2D,
    dpb_slots: u32,
    active_references: u32,
    header_version: vk::ExtensionProperties,
    alignment: u64,
    separate_references: bool,
    coincide: bool,
}

fn capabilities(
    gpu: &Gpu,
    decoding: &Decoding,
    profile_kind: Profile,
) -> Result<Capabilities, GpuError> {
    with_profile(profile_kind, |profile| {
        let mut h265 = vk::VideoDecodeH265CapabilitiesKHR::default();
        let mut h264 = vk::VideoDecodeH264CapabilitiesKHR::default();
        let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
        let mut video = vk::VideoCapabilitiesKHR::default().push_next(&mut decode);
        video = match profile_kind {
            Profile::H265(_) => video.push_next(&mut h265),
            Profile::H264(_) => video.push_next(&mut h264),
        };
        // SAFETY: the profile and the chain are valid for the call.
        let asked = unsafe {
            (decoding
                .video_instance
                .fp()
                .get_physical_device_video_capabilities_khr)(
                gpu.physical, profile, &raw mut video
            )
        };
        if asked != vk::Result::SUCCESS {
            return Err(GpuError::NoDecoder);
        }
        let smallest = video.min_coded_extent;
        let largest = video.max_coded_extent;
        let dpb_slots = video.max_dpb_slots;
        let active_references = video.max_active_reference_pictures;
        let header_version = video.std_header_version;
        let alignment = video.min_bitstream_buffer_size_alignment.max(1);
        let separate_references = video
            .flags
            .contains(vk::VideoCapabilityFlagsKHR::SEPARATE_REFERENCE_IMAGES);
        Ok(Capabilities {
            smallest,
            largest,
            dpb_slots,
            active_references,
            header_version,
            alignment,
            separate_references,
            coincide: decode
                .flags
                .contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE),
        })
    })
}

fn format(
    gpu: &Gpu,
    decoding: &Decoding,
    profile_kind: Profile,
    usage: vk::ImageUsageFlags,
) -> Result<vk::VideoFormatPropertiesKHR<'static>, GpuError> {
    with_profile(profile_kind, |profile| {
        let profiles = std::slice::from_ref(profile);
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
        let info = vk::PhysicalDeviceVideoFormatInfoKHR::default()
            .image_usage(usage)
            .push_next(&mut list);
        let query = decoding
            .video_instance
            .fp()
            .get_physical_device_video_format_properties_khr;
        let mut count = 0;
        // SAFETY: the info is valid; the first call asks the count, the second
        // fills room for it.
        unsafe {
            query(
                gpu.physical,
                &raw const info,
                &raw mut count,
                ptr::null_mut(),
            )
        }
        .result()
        .called("asking for the decoder's formats")?;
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
        .called("asking for the decoder's formats")?;
        let wanted = picture_format(profile_kind.depth());
        formats
            .into_iter()
            .find(|format| format.format == wanted)
            .map(|format| {
                vk::VideoFormatPropertiesKHR::default()
                    .format(format.format)
                    .image_create_flags(format.image_create_flags)
                    .image_type(format.image_type)
                    .image_tiling(format.image_tiling)
                    .image_usage_flags(format.image_usage_flags)
            })
            .ok_or(GpuError::NoDecoder)
    })
}

fn video_image(
    gpu: &Rc<Gpu>,
    (decoding, profile_kind): (&Decoding, Profile),
    format: &vk::VideoFormatPropertiesKHR<'_>,
    usage: vk::ImageUsageFlags,
    (width, height): (u32, u32),
    layers: u32,
) -> Result<Image, GpuError> {
    with_profile(profile_kind, |profile| {
        let profiles = std::slice::from_ref(profile);
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
        let families = [gpu.family, decoding.family];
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
        info = if gpu.family == decoding.family {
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
                format.format,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
                "the decoder's images",
            )
        }
    })
}

struct Bitstream {
    gpu: Rc<Gpu>,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *mut u8,
    size: usize,
}

impl Bitstream {
    fn new(gpu: &Rc<Gpu>, size: usize, profile_kind: Profile) -> Result<Self, GpuError> {
        let device = &gpu.device;
        let buffer = with_profile(profile_kind, |profile| {
            let profiles = std::slice::from_ref(profile);
            let mut list = vk::VideoProfileListInfoKHR::default().profiles(profiles);
            let info = vk::BufferCreateInfo::default()
                .size(size as u64)
                .usage(vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .push_next(&mut list);
            // SAFETY: the info is valid for the call.
            unsafe { device.create_buffer(&info, None) }.called("making the decoder's input")
        })?;
        // SAFETY: the buffer was just made.
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        let memory = gpu
            .allocate(
                requirements,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                "the decoder's input",
            )
            .inspect_err(|_| {
                // SAFETY: the buffer is not used.
                unsafe { device.destroy_buffer(buffer, None) };
            })?;
        let mut made = Self {
            gpu: Rc::clone(gpu),
            buffer,
            memory,
            mapped: ptr::null_mut(),
            size,
        };
        // SAFETY: the memory was allocated for this buffer, and stays mapped
        // for as long as it lives.
        unsafe {
            device
                .bind_buffer_memory(buffer, memory, 0)
                .called("making the decoder's input")?;
            made.mapped = device
                .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .called("mapping the decoder's input")?
                .cast();
        }
        Ok(made)
    }

    fn fill(&mut self, units: &[&[u8]]) -> Option<(Vec<u32>, usize)> {
        let needed: usize = units.iter().map(|unit| unit.len() + START_CODE.len()).sum();
        if needed > self.size {
            return None;
        }
        let mut offsets = Vec::with_capacity(units.len());
        let mut at = 0;
        for unit in units {
            offsets.push(u32::try_from(at).ok()?);
            for part in [&START_CODE[..], unit] {
                // SAFETY: the memory is mapped whole, what fits was checked and
                // the GPU reads nothing until the run after this.
                unsafe {
                    ptr::copy_nonoverlapping(part.as_ptr(), self.mapped.add(at), part.len());
                }
                at += part.len();
            }
        }
        // What is rounded up to the GPU's alignment has to be something.
        // SAFETY: as above.
        unsafe { ptr::write_bytes(self.mapped.add(at), 0, self.size - at) };
        Some((offsets, at))
    }
}

impl Drop for Bitstream {
    fn drop(&mut self) {
        let device = &self.gpu.device;
        // SAFETY: the decoder waits for every run before dropping this.
        unsafe {
            if !self.mapped.is_null() {
                device.unmap_memory(self.memory);
            }
            device.destroy_buffer(self.buffer, None);
            device.free_memory(self.memory, None);
        }
    }
}

struct Exported {
    gpu: Rc<Gpu>,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    size: u64,
}

impl Exported {
    fn new(
        gpu: &Rc<Gpu>,
        size: u64,
        usage: vk::BufferUsageFlags,
        export: bool,
    ) -> Result<(Self, Option<OwnedFd>), GpuError> {
        let device = &gpu.device;
        let handles = if export {
            vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT
        } else {
            vk::ExternalMemoryHandleTypeFlags::empty()
        };
        let mut external = vk::ExternalMemoryBufferCreateInfo::default().handle_types(handles);
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut external);
        // SAFETY: the info is valid for the call.
        let buffer = unsafe { device.create_buffer(&info, None) }
            .called("making a decoded picture's buffer")?;
        // SAFETY: the buffer was just made.
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        let destroy = |error| {
            // SAFETY: the buffer is not used.
            unsafe { device.destroy_buffer(buffer, None) };
            error
        };
        let index = gpu
            .memory_type(
                requirements.memory_type_bits,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )
            .or_else(|| {
                gpu.memory_type(
                    requirements.memory_type_bits,
                    vk::MemoryPropertyFlags::empty(),
                )
            })
            .ok_or_else(|| destroy(GpuError::NoMemory("a decoded picture")))?;
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().buffer(buffer);
        let mut exporting = vk::ExportMemoryAllocateInfo::default().handle_types(handles);
        let allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index)
            .push_next(&mut dedicated)
            .push_next(&mut exporting);
        // SAFETY: the chain is valid for the call.
        let memory = unsafe { device.allocate_memory(&allocate, None) }
            .called("making a decoded picture's buffer")
            .map_err(destroy)?;
        let made = Self {
            gpu: Rc::clone(gpu),
            buffer,
            memory,
            size,
        };
        // SAFETY: the memory was allocated for this buffer.
        unsafe { device.bind_buffer_memory(buffer, memory, 0) }
            .called("making a decoded picture's buffer")?;
        let fd = if export {
            let info = vk::MemoryGetFdInfoKHR::default()
                .memory(memory)
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            // SAFETY: the memory was made to be exported so, and the descriptor
            // is ours to own.
            let fd = unsafe { gpu.memory_fd.get_memory_fd(&info) }
                .called("handing over a decoded picture's buffer")?;
            // SAFETY: as above.
            Some(unsafe { OwnedFd::from_raw_fd(fd) })
        } else {
            None
        };
        Ok((made, fd))
    }
}

impl Drop for Exported {
    fn drop(&mut self) {
        let device = &self.gpu.device;
        // SAFETY: the decoder waits for every run before dropping this.
        unsafe {
            device.destroy_buffer(self.buffer, None);
            device.free_memory(self.memory, None);
        }
    }
}

#[derive(Clone, Copy)]
struct Layout {
    shown: (u32, u32),
    bytes: u32,
    offset: (u32, u32),
    stride: u32,
    chroma_at: u32,
    size: u64,
}

fn h265_crop_offset(sps: &h265::Sps) -> (u32, u32) {
    sps.crop
        .map_or((0, 0), |[left, _, top, _]| (2 * left, 2 * top))
}

impl Layout {
    fn of_parts(shown: (u32, u32), offset: (u32, u32), bytes: u32) -> Self {
        let stride = (shown.0 * bytes).next_multiple_of(ROW_ALIGNMENT);
        let chroma_at = (stride * shown.1).next_multiple_of(PLANE_ALIGNMENT);
        Self {
            shown,
            bytes,
            offset,
            stride,
            chroma_at,
            size: u64::from(chroma_at) + u64::from(stride * shown.1 / 2),
        }
    }

    fn of(sps: &h265::Sps) -> Self {
        Self::of_parts(sps.shown_size(), h265_crop_offset(sps), sps.depth().bytes())
    }

    fn of_h264(sps: &h264::Sps) -> Self {
        Self::of_parts(sps.shown_size(), sps.crop_offset(), 1)
    }
}

struct Slots {
    gpu: Rc<Gpu>,
    images: Vec<Image>,
    views: Vec<vk::ImageView>,
    apart: Option<Image>,
}

impl Slots {
    fn image_and_layer(&self, slot: usize) -> (vk::Image, u32) {
        match self.images.as_slice() {
            [one] => (one.image, slot as u32),
            images => (images[slot].image, 0),
        }
    }
}

impl Drop for Slots {
    fn drop(&mut self) {
        for view in self.views.drain(..) {
            // SAFETY: views were created on `self.gpu` and destroyed before `self.images`.
            unsafe { self.gpu.device.destroy_image_view(view, None) };
        }
    }
}

struct OwnedDecodeSession {
    gpu: Rc<Gpu>,
    handle: vk::VideoSessionKHR,
}

impl OwnedDecodeSession {
    fn into_raw(mut self) -> vk::VideoSessionKHR {
        std::mem::replace(&mut self.handle, vk::VideoSessionKHR::null())
    }
}

impl Drop for OwnedDecodeSession {
    fn drop(&mut self) {
        if self.handle != vk::VideoSessionKHR::null()
            && let Some(decoding) = self.gpu.decoding.as_ref()
        {
            // SAFETY: session was created on `self.gpu` before ownership moved to `VideoDecoder`.
            unsafe {
                (decoding.video.fp().destroy_video_session_khr)(
                    self.gpu.device.handle(),
                    self.handle,
                    ptr::null(),
                );
            }
        }
    }
}

/// What happened when a picture was fed to [`VideoDecoder::decode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeStatus {
    /// Decoded and ready to take with its picture number.
    Accepted,
    /// Skipped without producing output (e.g. awaiting an IRAP after loss).
    Skipped,
    /// Every output buffer is currently out; retry after [`VideoDecoder::give_back`].
    Full,
}

enum CodecState {
    H265 {
        told: ParameterSets,
        references: References,
        log2_max_poc_lsb: u32,
    },
    H264 {
        told: h264_sets::ParameterSets,
        references: h264::References,
    },
}

impl CodecState {
    fn apply_sps_changes(
        &mut self,
        coded: (u32, u32),
        depth: Depth,
        layout: Layout,
    ) -> Result<(), GpuError> {
        match self {
            Self::H265 {
                told,
                log2_max_poc_lsb,
                ..
            } => {
                let size_changed = told.sps.values().any(|sps| {
                    (sps.width, sps.height) != coded
                        || sps.depth() != depth
                        || sps.shown_size() != layout.shown
                        || h265_crop_offset(sps) != layout.offset
                });
                if size_changed {
                    return Err(GpuError::SizeChanged);
                }
                if let Some(sps) = told.sps.values().next() {
                    *log2_max_poc_lsb = u32::from(sps.log2_max_poc_lsb_minus4) + 4;
                }
            }
            Self::H264 { told, .. } => {
                let size_changed = told.sps.values().any(|sps| {
                    sps.coded_size() != coded
                        || sps.shown_size() != layout.shown
                        || sps.crop_offset() != layout.offset
                });
                if size_changed {
                    return Err(GpuError::SizeChanged);
                }
            }
        }
        Ok(())
    }
}

fn with_free_slot<T>(
    state: &mut T,
    free: impl Fn(&mut T) -> &mut Vec<usize>,
    run: impl FnOnce(&mut T, usize) -> Result<DecodeStatus, GpuError>,
) -> Result<DecodeStatus, GpuError> {
    let Some(output) = free(state).pop() else {
        return Ok(DecodeStatus::Full);
    };
    let result = run(state, output);
    if result.is_err() {
        free(state).push(output);
    }
    result
}

struct StreamSetup {
    codec: CodecState,
    profile: Profile,
    capabilities: Capabilities,
    coded: (u32, u32),
    depth: Depth,
    layout: Layout,
    slot_count: usize,
    reorder_depth: usize,
    signal: h265::Signal,
}

fn prepare_h265(
    gpu: &Gpu,
    decoding: &Decoding,
    first: &[u8],
    output: Output,
) -> Result<StreamSetup, GpuError> {
    if !decoding.h265 {
        return Err(GpuError::NoDecoder);
    }
    let mut told = ParameterSets::default();
    for unit in nal::units(first) {
        told.hear(unit)?;
    }
    let sps = told
        .sps
        .values()
        .next()
        .cloned()
        .ok_or(h265::H265Error::Short("stream's start"))?;
    let depth = sps.depth();
    if depth == Depth::Ten && output == Output::Rgb {
        return Err(h265::H265Error::Unsupported("ten bits a sample turned into RGB").into());
    }
    let profile = Profile::H265(depth);
    let capabilities = capabilities(gpu, decoding, profile)?;
    let coded = (sps.width, sps.height);
    let slot_count = sps.references().min(capabilities.dpb_slots as usize);
    let layout = Layout::of(&sps);
    let reorder_depth =
        usize::from(sps.buffering.max_reorder[usize::from(sps.sub_layers_minus1)]).min(16);
    let signal = sps.signal;
    let log2_max_poc_lsb = u32::from(sps.log2_max_poc_lsb_minus4) + 4;
    Ok(StreamSetup {
        codec: CodecState::H265 {
            told,
            references: References::default(),
            log2_max_poc_lsb,
        },
        profile,
        capabilities,
        coded,
        depth,
        layout,
        slot_count,
        reorder_depth,
        signal,
    })
}

fn h264_profile_candidates(
    requested: native::StdVideoH264ProfileIdc,
) -> &'static [native::StdVideoH264ProfileIdc] {
    // Only widen upward (Baseline -> Main -> High) when a driver omits
    // a narrower profile; never downgrade High to Main.
    match requested {
        native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_BASELINE => &[
            native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_BASELINE,
            native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN,
            native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH,
        ],
        native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN => &[
            native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN,
            native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH,
        ],
        _ => &[native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH],
    }
}

fn prepare_h264(gpu: &Gpu, decoding: &Decoding, first: &[u8]) -> Result<StreamSetup, GpuError> {
    if !decoding.h264 {
        return Err(GpuError::NoDecoder);
    }
    let mut told = h264_sets::ParameterSets::default();
    for unit in nal::units(first) {
        told.hear(unit)?;
    }
    let sps = told
        .sps
        .values()
        .next()
        .cloned()
        .ok_or(h264::H264Error::Short("stream's start"))?;
    let candidates = h264_profile_candidates(h264_sets::profile_idc(sps.profile_idc));
    let (profile, capabilities) = candidates
        .iter()
        .copied()
        .find_map(|idc| {
            let kind = Profile::H264(idc);
            capabilities(gpu, decoding, kind)
                .ok()
                .map(|cap| (kind, cap))
        })
        .ok_or(GpuError::NoDecoder)?;
    let coded = sps.coded_size();
    let slot_count = sps.dpb_slots().min(capabilities.dpb_slots as usize);
    Ok(StreamSetup {
        codec: CodecState::H264 {
            told,
            references: h264::References::default(),
        },
        profile,
        capabilities,
        coded,
        depth: Depth::Eight,
        layout: Layout::of_h264(&sps),
        slot_count,
        reorder_depth: sps.reorder_depth(),
        signal: sps.signal,
    })
}

fn coded_in_bounds(coded: (u32, u32), capabilities: &Capabilities) -> bool {
    coded.0 <= capabilities.largest.width
        && coded.1 <= capabilities.largest.height
        && coded.0 >= capabilities.smallest.width
        && coded.1 >= capabilities.smallest.height
}

fn create_video_session(
    gpu: &Gpu,
    decoding: &Decoding,
    profile_kind: Profile,
    depth: Depth,
    coded: (u32, u32),
    slot_count: usize,
    capabilities: &Capabilities,
) -> Result<vk::VideoSessionKHR, GpuError> {
    with_profile(profile_kind, |profile| {
        let info = vk::VideoSessionCreateInfoKHR::default()
            .queue_family_index(decoding.family)
            .video_profile(profile)
            .picture_format(picture_format(depth))
            .max_coded_extent(vk::Extent2D {
                width: coded.0,
                height: coded.1,
            })
            .reference_picture_format(picture_format(depth))
            .max_dpb_slots(slot_count as u32)
            .max_active_reference_pictures((slot_count as u32).min(capabilities.active_references))
            .std_header_version(&capabilities.header_version);
        let mut session = vk::VideoSessionKHR::null();
        // SAFETY: the info is valid for the call.
        unsafe {
            (decoding.video.fp().create_video_session_khr)(
                gpu.device.handle(),
                &raw const info,
                ptr::null(),
                &raw mut session,
            )
        }
        .result()
        .called("starting the decoder")
        .map(|()| session)
    })
}

fn create_session_parameters(
    decoding: &Decoding,
    device: vk::Device,
    info: &vk::VideoSessionParametersCreateInfoKHR<'_>,
) -> Result<vk::VideoSessionParametersKHR, GpuError> {
    let mut parameters = vk::VideoSessionParametersKHR::null();
    // SAFETY: the info and its chain are valid for the call.
    unsafe {
        (decoding.video.fp().create_video_session_parameters_khr)(
            device,
            info,
            ptr::null(),
            &raw mut parameters,
        )
    }
    .result()
    .called("telling the decoder a stream's parameters")
    .map(|()| parameters)
}

/// Decodes a stream's pictures one at a time, each waited for.
pub struct VideoDecoder {
    gpu: Rc<Gpu>,
    session: vk::VideoSessionKHR,
    memory: Vec<vk::DeviceMemory>,
    parameters: vk::VideoSessionParametersKHR,
    codec: CodecState,
    coded: (u32, u32),
    depth: Depth,
    layout: Layout,
    slots: Slots,
    bitstream: Bitstream,
    alignment: u64,
    decoding: Commands,
    copying: Commands,
    timeline: Timeline,
    value: u64,
    outputs: Vec<Exported>,
    planes: Vec<Planes>,
    free: Vec<usize>,
    done: VecDeque<(usize, u64)>,
    reorder: ReorderQueue,
    converting: Option<(Exported, ToRgb)>,
    started: bool,
    lost: bool,
}

fn split_nal_units<E>(
    picture: &[u8],
    is_slice: impl Fn(&[u8]) -> bool,
    mut hear: impl FnMut(&[u8]) -> Result<bool, E>,
) -> Result<(Vec<&[u8]>, bool), E> {
    let mut changed = false;
    let mut slices = Vec::new();
    for unit in nal::units(picture) {
        if is_slice(unit) {
            slices.push(unit);
        } else {
            changed |= hear(unit)?;
        }
    }
    Ok((slices, changed))
}

impl VideoDecoder {
    /// An H.265 decoder for the stream starting with `first`, whose pictures come to
    /// `largest` bytes at most, into buffers of `output`.
    ///
    /// # Errors
    /// When the GPU does not decode it, or `first` has no sequence.
    pub fn new(
        gpu: &Rc<Gpu>,
        first: &[u8],
        largest: usize,
        output: Output,
    ) -> Result<Self, GpuError> {
        Self::new_for(Codec::H265, gpu, first, largest, output)
    }

    /// A Vulkan Video decoder for `codec` (H.265 or H.264) starting with `first`,
    /// whose pictures come to `largest` bytes at most, into buffers of `output`.
    ///
    /// # Errors
    /// When the GPU does not decode `codec`, or `first` has no sequence.
    pub fn new_for(
        stream_codec: Codec,
        gpu: &Rc<Gpu>,
        first: &[u8],
        largest: usize,
        output: Output,
    ) -> Result<Self, GpuError> {
        let decoding = gpu.decoding.as_ref().ok_or(GpuError::NoDecoder)?;
        let setup = match stream_codec {
            Codec::H265 => prepare_h265(gpu, decoding, first, output)?,
            Codec::H264 => prepare_h264(gpu, decoding, first)?,
        };
        if !coded_in_bounds(setup.coded, &setup.capabilities) {
            return Err(GpuError::TooLarge(setup.coded));
        }
        let mut decoder = Self::build_from_setup(gpu, decoding, setup, largest, output)?;
        decoder.bind_memory()?;
        decoder.make_parameters()?;
        Ok(decoder)
    }

    fn build_from_setup(
        gpu: &Rc<Gpu>,
        decoding: &Decoding,
        setup: StreamSetup,
        largest: usize,
        output: Output,
    ) -> Result<Self, GpuError> {
        let slots = make_slots(
            gpu,
            (decoding, setup.profile),
            &setup.capabilities,
            setup.coded,
            setup.slot_count,
        )?;
        let session = OwnedDecodeSession {
            gpu: Rc::clone(gpu),
            handle: create_video_session(
                gpu,
                decoding,
                setup.profile,
                setup.depth,
                setup.coded,
                setup.slot_count,
                &setup.capabilities,
            )?,
        };
        let (outputs, planes, converting) = make_outputs(
            gpu,
            setup.layout,
            output,
            setup.signal,
            OUTPUTS + setup.reorder_depth,
        )?;
        let bitstream_size = largest.next_multiple_of(4096) + 4096;
        let bitstream = Bitstream::new(gpu, bitstream_size, setup.profile)?;
        let decoding_commands = Commands::new(gpu, decoding.family)?;
        let copying_commands = Commands::new(gpu, gpu.family)?;
        let timeline = Timeline::new(gpu)?;
        Ok(Self {
            gpu: Rc::clone(gpu),
            session: session.into_raw(),
            memory: Vec::new(),
            parameters: vk::VideoSessionParametersKHR::null(),
            codec: setup.codec,
            coded: setup.coded,
            depth: setup.depth,
            layout: setup.layout,
            slots,
            bitstream,
            alignment: setup.capabilities.alignment,
            decoding: decoding_commands,
            copying: copying_commands,
            timeline,
            value: 0,
            free: (0..outputs.len()).collect(),
            outputs,
            planes,
            done: VecDeque::new(),
            reorder: ReorderQueue::new(setup.reorder_depth),
            converting,
            started: false,
            lost: false,
        })
    }

    fn bind_memory(&mut self) -> Result<(), GpuError> {
        let decoding = self.gpu.decoding.as_ref().ok_or(GpuError::NoDecoder)?;
        let device = self.gpu.device.handle();
        let requirements = decoding
            .video
            .fp()
            .get_video_session_memory_requirements_khr;
        let mut count = 0;
        // SAFETY: the first call asks the count, the second fills room for it.
        unsafe { requirements(device, self.session, &raw mut count, ptr::null_mut()) }
            .result()
            .called("asking the decoder's memory")?;
        let mut needed = vec![vk::VideoSessionMemoryRequirementsKHR::default(); count as usize];
        // SAFETY: as above.
        unsafe { requirements(device, self.session, &raw mut count, needed.as_mut_ptr()) }
            .result()
            .called("asking the decoder's memory")?;
        let mut binds = Vec::new();
        for need in &needed {
            let memory = self
                .gpu
                .allocate(
                    need.memory_requirements,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    "the decoder",
                )
                .or_else(|_| {
                    self.gpu.allocate(
                        need.memory_requirements,
                        vk::MemoryPropertyFlags::empty(),
                        "the decoder",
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
            (decoding.video.fp().bind_video_session_memory_khr)(
                device,
                self.session,
                binds.len() as u32,
                binds.as_ptr(),
            )
        }
        .result()
        .called("giving the decoder its memory")
    }

    fn make_parameters(&mut self) -> Result<(), GpuError> {
        let decoding = self.gpu.decoding.as_ref().ok_or(GpuError::NoDecoder)?;
        let device = self.gpu.device.handle();
        let session = self.session;
        let made = match &self.codec {
            CodecState::H265 { told, .. } => {
                let counts = (
                    told.vps.len() as u32,
                    told.sps.len() as u32,
                    told.pps.len() as u32,
                );
                sets::with_add_info(told, |add| {
                    let mut h265 = vk::VideoDecodeH265SessionParametersCreateInfoKHR::default()
                        .max_std_vps_count(counts.0)
                        .max_std_sps_count(counts.1)
                        .max_std_pps_count(counts.2)
                        .parameters_add_info(add);
                    let info = vk::VideoSessionParametersCreateInfoKHR::default()
                        .video_session(session)
                        .push_next(&mut h265);
                    create_session_parameters(decoding, device, &info)
                })?
            }
            CodecState::H264 { told, .. } => {
                let sps_count = told.sps.len().max(1) as u32;
                let pps_count = told.pps.len().max(1) as u32;
                h264_sets::with_add_info(told, |add| {
                    let mut h264 = vk::VideoDecodeH264SessionParametersCreateInfoKHR::default()
                        .max_std_sps_count(sps_count)
                        .max_std_pps_count(pps_count)
                        .parameters_add_info(add);
                    let info = vk::VideoSessionParametersCreateInfoKHR::default()
                        .video_session(session)
                        .push_next(&mut h264);
                    create_session_parameters(decoding, device, &info)
                })?
            }
        };
        if self.parameters != vk::VideoSessionParametersKHR::null() {
            // SAFETY: no run uses them: each is waited for.
            unsafe {
                (decoding.video.fp().destroy_video_session_parameters_khr)(
                    device,
                    self.parameters,
                    ptr::null(),
                );
            }
        }
        self.parameters = made;
        Ok(())
    }

    /// The buffers pictures come in.
    pub fn buffers(&self) -> &[Planes] {
        &self.planes
    }

    /// Copies the decoded output buffer at `slot` from device memory into a
    /// host-readable `Vec<u8>` via a GPU staging copy. Works even when exported
    /// DMABUFs reside in non-mappable `DEVICE_LOCAL` VRAM.
    ///
    /// # Errors
    /// When `slot` is out of range or the GPU copy fails.
    pub fn read_back_slot(&self, slot: usize) -> Result<Vec<u8>, GpuError> {
        let exported = self.outputs.get(slot).ok_or(GpuError::NoDecoder)?;
        let size = exported.size;
        let readable = Readable::new(&self.gpu, size as usize, vk::BufferUsageFlags::TRANSFER_DST)?;
        let commands = Commands::new(&self.gpu, self.gpu.family)?;
        // SAFETY: `commands` is freshly created and idle.
        let cmd = unsafe { commands.begin()? };
        let region = vk::BufferCopy::default().size(size);
        let acquire = vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::TOP_OF_PIPE)
            .dst_stage_mask(vk::PipelineStageFlags2::COPY)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .dst_queue_family_index(self.gpu.family)
            .buffer(exported.buffer)
            .size(vk::WHOLE_SIZE);
        let release = vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
            .dst_stage_mask(vk::PipelineStageFlags2::BOTTOM_OF_PIPE)
            .src_queue_family_index(self.gpu.family)
            .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .buffer(exported.buffer)
            .size(vk::WHOLE_SIZE);
        let to_host = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ);
        // SAFETY: `exported.buffer` was created with `TRANSFER_SRC` and previous
        // decode/copy submissions have already completed before `take()`.
        unsafe {
            self.gpu.device.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .buffer_memory_barriers(std::slice::from_ref(&acquire)),
            );
            self.gpu
                .device
                .cmd_copy_buffer(cmd, exported.buffer, readable.buffer, &[region]);
            self.gpu.device.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .memory_barriers(std::slice::from_ref(&to_host))
                    .buffer_memory_barriers(std::slice::from_ref(&release)),
            );
        }
        // SAFETY: `cmd` was recorded for `self.gpu.queue` and resources outlive `wait()`.
        unsafe { commands.run(self.gpu.queue, &[], &[])? };
        commands.wait()?;
        // SAFETY: `commands.wait()` completed above, so the copy finished.
        Ok(unsafe { readable.bytes() }.to_vec())
    }

    /// The next buffer holding a decoded picture and its picture number.
    pub fn take(&mut self) -> Option<(usize, u64)> {
        self.done.pop_front()
    }

    /// Lets a buffer taken be decoded into again.
    pub fn give_back(&mut self, buffer: usize) {
        if buffer < self.outputs.len() && !self.free.contains(&buffer) {
            self.free.push(buffer);
        }
    }

    /// Drains any buffered B-frames into the output queue in POC order.
    pub fn flush(&mut self) {
        self.reorder.drain_into(&mut self.done);
    }

    /// Decodes picture `number` with the parameter sets before it, if any, and
    /// waits for it.
    ///
    /// # Errors
    /// When the stream cannot be read or the GPU fails.
    pub fn decode(&mut self, number: u64, picture: &[u8]) -> Result<DecodeStatus, GpuError> {
        match &self.codec {
            CodecState::H265 { .. } => self.decode_h265(number, picture),
            CodecState::H264 { .. } => self.decode_h264(number, picture),
        }
    }

    fn collect_slices<'a>(&mut self, picture: &'a [u8]) -> Result<(Vec<&'a [u8]>, bool), GpuError> {
        match &mut self.codec {
            CodecState::H265 { told, .. } => split_nal_units(
                picture,
                |unit| h265::nal_type(unit).is_some_and(h265::is_slice),
                |unit| told.hear(unit).map_err(GpuError::from),
            ),
            CodecState::H264 { told, .. } => split_nal_units(
                picture,
                |unit| h264::nal_type(unit).is_some_and(h264::is_slice),
                |unit| told.hear(unit).map_err(GpuError::from),
            ),
        }
    }

    fn apply_parameter_changes(&mut self) -> Result<(), GpuError> {
        self.codec
            .apply_sps_changes(self.coded, self.depth, self.layout)?;
        self.make_parameters()
    }

    fn decode_h265(&mut self, number: u64, picture: &[u8]) -> Result<DecodeStatus, GpuError> {
        if self.free.is_empty() {
            return Ok(DecodeStatus::Full);
        }
        let (slices, changed) = self.collect_slices(picture)?;
        let Some(first) = slices.first().copied() else {
            return Ok(DecodeStatus::Skipped);
        };
        if changed {
            self.apply_parameter_changes()?;
        }
        let slot_count = self.slots.views.len();
        let (header, references) = {
            let CodecState::H265 {
                told,
                references,
                log2_max_poc_lsb,
            } = &mut self.codec
            else {
                unreachable!();
            };
            let header = h265::parse_slice(first, |id| told.of_picture(id))?;
            let active_log2_max_poc_lsb = told
                .of_picture(u32::from(header.pps_id))
                .map_or(*log2_max_poc_lsb, |(_, sps)| {
                    u32::from(sps.log2_max_poc_lsb_minus4) + 4
                });
            let refs = references
                .picture(&header, active_log2_max_poc_lsb, slot_count)
                .ok_or(h265::H265Error::Unsupported("more references than it said"))?;
            (header, refs)
        };
        if references.missing {
            tracing::warn!(poc = references.poc, "a picture's reference was lost");
            self.lost = true;
        }
        if self.lost && !header.is_irap() {
            return Ok(DecodeStatus::Skipped);
        }
        self.lost = false;
        let (offsets, bytes) = self
            .bitstream
            .fill(&slices)
            .ok_or(h265::H265Error::Unsupported(
                "a picture larger than it said",
            ))?;
        with_free_slot(
            self,
            |decoder| &mut decoder.free,
            |decoder, output| {
                decoder.record_decoding_h265(&header, &references, &offsets, bytes)?;
                decoder.finish_picture(
                    usize::from(references.slot),
                    output,
                    number,
                    header.is_irap(),
                    references.poc,
                )
            },
        )
    }

    fn decode_h264(&mut self, number: u64, picture: &[u8]) -> Result<DecodeStatus, GpuError> {
        if self.free.is_empty() {
            return Ok(DecodeStatus::Full);
        }
        let (slices, changed) = self.collect_slices(picture)?;
        let Some(first) = slices.first().copied() else {
            return Ok(DecodeStatus::Skipped);
        };
        if changed {
            self.apply_parameter_changes()?;
        }
        let slot_count = self.slots.views.len();
        let (header, sps_id, references) = {
            let CodecState::H264 { told, references } = &mut self.codec else {
                unreachable!();
            };
            let header = h264::parse_slice(first, |id| told.of_picture(id))?;
            let (_, sps) = told
                .of_picture(u32::from(header.pps_id))
                .ok_or(h264::H264Error::NoParameterSet(u32::from(header.pps_id)))?;
            let refs = references
                .picture(&header, &sps, slot_count)
                .ok_or(h264::H264Error::Unsupported("more references than it said"))?;
            (header, sps.id, refs)
        };
        let (offsets, bytes) = self
            .bitstream
            .fill(&slices)
            .ok_or(h264::H264Error::Unsupported(
                "a picture larger than it said",
            ))?;
        let reorder_poc = if header.has_mmco5() {
            0
        } else {
            references.poc
        };
        with_free_slot(
            self,
            |decoder| &mut decoder.free,
            |decoder, output| {
                decoder.record_decoding_h264(&header, sps_id, &references, &offsets, bytes)?;
                decoder.finish_picture(
                    usize::from(references.slot),
                    output,
                    number,
                    header.is_idr || header.has_mmco5(),
                    reorder_poc,
                )
            },
        )
    }

    fn finish_picture(
        &mut self,
        slot: usize,
        output: usize,
        number: u64,
        flush_reorder: bool,
        reorder_poc: i32,
    ) -> Result<DecodeStatus, GpuError> {
        self.record_copying(slot, output)?;
        self.copying.wait()?;
        self.decoding.wait()?;
        if flush_reorder {
            self.reorder.drain_into(&mut self.done);
        }
        self.reorder
            .push(output, number, reorder_poc, &mut self.done);
        Ok(DecodeStatus::Accepted)
    }

    fn slot_picture(&self, slot: usize) -> vk::VideoPictureResourceInfoKHR<'static> {
        vk::VideoPictureResourceInfoKHR::default()
            .coded_extent(vk::Extent2D {
                width: self.coded.0,
                height: self.coded.1,
            })
            .image_view_binding(self.slots.views[slot])
    }

    fn record_decoding_h265(
        &mut self,
        header: &SliceHeader,
        references: &PictureReferences,
        offsets: &[u32],
        bytes: usize,
    ) -> Result<(), GpuError> {
        let slot = usize::from(references.slot);
        let CodecState::H265 { told, .. } = &self.codec else {
            unreachable!();
        };
        let (pps, sps) = told
            .of_picture(u32::from(header.pps_id))
            .ok_or(h265::H265Error::NoParameterSet(u32::from(header.pps_id)))?;

        let mut info: StdVideoDecodeH265PictureInfo = zeroed();
        info.flags.set_IrapPicFlag(u32::from(header.is_irap()));
        info.flags.set_IdrPicFlag(u32::from(header.is_idr()));
        info.flags.set_IsReference(u32::from(header.is_reference()));
        info.flags
            .set_short_term_ref_pic_set_sps_flag(u32::from(header.set_index.is_some()));
        info.sps_video_parameter_set_id = sps.vps_id;
        info.pps_seq_parameter_set_id = sps.id;
        info.pps_pic_parameter_set_id = pps.id;
        if header.set_index.is_none() {
            info.NumDeltaPocsOfRefRpsIdx = header.set.reference_count;
        }
        info.PicOrderCntVal = references.poc;
        info.NumBitsForSTRefPicSetInSlice = header.set_bits as u16;
        let listed = |slots: &[Option<u8>]| {
            let mut list = [NO_REFERENCE; 8];
            for (into, slot) in list.iter_mut().zip(slots) {
                *into = slot.unwrap_or(NO_REFERENCE);
            }
            list
        };
        info.RefPicSetStCurrBefore = listed(&references.before);
        info.RefPicSetStCurrAfter = listed(&references.after);
        info.RefPicSetLtCurr = listed(&references.long_term);
        let mut picture = vk::VideoDecodeH265PictureInfoKHR::default()
            .std_picture_info(&info)
            .slice_segment_offsets(offsets);

        let resources: Vec<_> = (0..self.slots.views.len())
            .map(|s| self.slot_picture(s))
            .collect();
        // List every kept reference, including those retained for later frames:
        // omitting a reference lets the driver discard it and output gray.
        let read_infos: Vec<StdVideoDecodeH265ReferenceInfo> = references
            .kept
            .iter()
            .map(|kept| {
                let mut ref_info: StdVideoDecodeH265ReferenceInfo = zeroed();
                ref_info
                    .flags
                    .set_used_for_long_term_reference(u32::from(kept.long_term));
                ref_info.PicOrderCntVal = kept.poc;
                ref_info
            })
            .collect();
        let mut read_dpb: Vec<_> = read_infos
            .iter()
            .map(|ref_info| {
                vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(ref_info)
            })
            .collect();
        let read_slots: Vec<_> = references
            .kept
            .iter()
            .zip(&mut read_dpb)
            .map(|(kept, dpb)| {
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(i32::from(kept.slot))
                    .picture_resource(&resources[usize::from(kept.slot)])
                    .push_next(dpb)
            })
            .collect();
        let mut own_info: StdVideoDecodeH265ReferenceInfo = zeroed();
        own_info.PicOrderCntVal = references.poc;
        let mut own_dpb =
            vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(&own_info);
        let setup = vk::VideoReferenceSlotInfoKHR::default()
            .slot_index(i32::from(references.slot))
            .picture_resource(&resources[slot])
            .push_next(&mut own_dpb);
        let kept_slots: Vec<u8> = references.kept.iter().map(|kept| kept.slot).collect();
        self.submit_decode(
            slot,
            &kept_slots,
            &resources,
            &read_slots,
            &setup,
            bytes,
            &mut picture,
        )
    }

    fn record_decoding_h264(
        &mut self,
        header: &h264::SliceHeader,
        sps_id: u8,
        references: &h264::PictureReferences,
        offsets: &[u32],
        bytes: usize,
    ) -> Result<(), GpuError> {
        let slot = usize::from(references.slot);

        let mut info: StdVideoDecodeH264PictureInfo = zeroed();
        info.flags.set_is_intra(u32::from(references.is_intra));
        info.flags.set_IdrPicFlag(u32::from(references.is_idr));
        info.flags
            .set_is_reference(u32::from(references.is_reference));
        info.seq_parameter_set_id = sps_id;
        info.pic_parameter_set_id = header.pps_id;
        info.frame_num = references.frame_num;
        info.idr_pic_id = header.idr_pic_id;
        info.PicOrderCnt = [references.poc, references.poc];

        let mut picture = vk::VideoDecodeH264PictureInfoKHR::default()
            .std_picture_info(&info)
            .slice_offsets(offsets);

        let resources: Vec<_> = (0..self.slots.views.len())
            .map(|s| self.slot_picture(s))
            .collect();

        // Progressive frames leave top_field_flag and bottom_field_flag zeroed.
        let read_infos: Vec<StdVideoDecodeH264ReferenceInfo> = references
            .kept
            .iter()
            .map(|kept| {
                let mut ref_info: StdVideoDecodeH264ReferenceInfo = zeroed();
                ref_info
                    .flags
                    .set_used_for_long_term_reference(u32::from(kept.long_term));
                ref_info.FrameNum = if kept.long_term {
                    kept.long_term_frame_idx
                } else {
                    kept.frame_num
                };
                ref_info.PicOrderCnt = [kept.poc, kept.poc];
                ref_info
            })
            .collect();
        let mut read_dpb: Vec<_> = read_infos
            .iter()
            .map(|ref_info| {
                vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(ref_info)
            })
            .collect();
        let read_slots: Vec<_> = references
            .kept
            .iter()
            .zip(&mut read_dpb)
            .map(|(kept, dpb)| {
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(i32::from(kept.slot))
                    .picture_resource(&resources[usize::from(kept.slot)])
                    .push_next(dpb)
            })
            .collect();

        let mut own_info: StdVideoDecodeH264ReferenceInfo = zeroed();
        own_info
            .flags
            .set_used_for_long_term_reference(u32::from(references.long_term));
        own_info.FrameNum = if references.long_term {
            references.long_term_frame_idx
        } else {
            references.frame_num
        };
        own_info.PicOrderCnt = [references.poc, references.poc];
        let mut own_dpb =
            vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(&own_info);
        let setup = vk::VideoReferenceSlotInfoKHR::default()
            .slot_index(i32::from(references.slot))
            .picture_resource(&resources[slot])
            .push_next(&mut own_dpb);
        let kept_slots: Vec<u8> = references.kept.iter().map(|kept| kept.slot).collect();
        self.submit_decode(
            slot,
            &kept_slots,
            &resources,
            &read_slots,
            &setup,
            bytes,
            &mut picture,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared Vulkan Video command submission borrowing codec-specific decode structs"
    )]
    fn submit_decode<P: vk::ExtendsVideoDecodeInfoKHR>(
        &mut self,
        slot: usize,
        kept_slots: &[u8],
        resources: &[vk::VideoPictureResourceInfoKHR<'static>],
        read_slots: &[vk::VideoReferenceSlotInfoKHR<'_>],
        setup: &vk::VideoReferenceSlotInfoKHR<'_>,
        bytes: usize,
        picture: &mut P,
    ) -> Result<(), GpuError> {
        let decoding = self.gpu.decoding.as_ref().ok_or(GpuError::NoDecoder)?;
        let device = &self.gpu.device;

        // Every picture kept stays bound, those not read now too, then the slot
        // written, which is not active yet.
        let mut bound: Vec<_> = kept_slots
            .iter()
            .map(|&kept_slot| {
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(i32::from(kept_slot))
                    .picture_resource(&resources[usize::from(kept_slot)])
            })
            .collect();
        bound.push(
            vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(-1)
                .picture_resource(&resources[slot]),
        );
        let begin = vk::VideoBeginCodingInfoKHR::default()
            .video_session(self.session)
            .video_session_parameters(self.parameters)
            .reference_slots(&bound);
        let extent = vk::Extent2D {
            width: self.coded.0,
            height: self.coded.1,
        };
        let destination = match &self.slots.apart {
            Some(apart) => vk::VideoPictureResourceInfoKHR::default()
                .coded_extent(extent)
                .image_view_binding(apart.view),
            None => resources[slot],
        };
        let decode = vk::VideoDecodeInfoKHR::default()
            .src_buffer(self.bitstream.buffer)
            .src_buffer_range((bytes as u64).next_multiple_of(self.alignment))
            .dst_picture_resource(destination)
            .setup_reference_slot(setup)
            .reference_slots(read_slots)
            .push_next(picture);

        let stage = vk::PipelineStageFlags2::VIDEO_DECODE_KHR;
        let barriers = self.decode_barriers(stage);
        // SAFETY: previous decode run was awaited before recording again.
        let commands = unsafe { self.decoding.begin()? };
        // SAFETY: the commands are recording on the decode family, and all they
        // refer to lives through the run, waited for before anything changes.
        unsafe {
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().image_memory_barriers(&barriers),
            );
            (decoding.video.fp().cmd_begin_video_coding_khr)(commands, &raw const begin);
            if !self.started {
                let control = vk::VideoCodingControlInfoKHR::default()
                    .flags(vk::VideoCodingControlFlagsKHR::RESET);
                (decoding.video.fp().cmd_control_video_coding_khr)(commands, &raw const control);
            }
            (decoding.decode.fp().cmd_decode_video_khr)(commands, &raw const decode);
            (decoding.video.fp().cmd_end_video_coding_khr)(
                commands,
                &vk::VideoEndCodingInfoKHR::default(),
            );
        }
        self.started = true;
        // What the last copy left in the slots is waited for, as a queue of
        // another family it is no earlier run on this one.
        let wait: Vec<_> = (self.value > 0)
            .then(|| self.timeline.at(self.value, stage))
            .into_iter()
            .collect();
        self.value += 1;
        // SAFETY: `commands` was recorded for `decoding.queue` with valid timeline semaphores.
        unsafe {
            self.decoding.run(
                decoding.queue,
                &wait,
                &[self.timeline.at(self.value, stage)],
            )
        }
    }

    fn decode_barriers(
        &self,
        stage: vk::PipelineStageFlags2,
    ) -> Vec<vk::ImageMemoryBarrier2<'static>> {
        let mut barriers = Vec::new();
        if !self.started {
            let layers = if self.slots.images.len() == 1 {
                self.slots.views.len() as u32
            } else {
                1
            };
            for image in &self.slots.images {
                barriers.push(
                    vk::ImageMemoryBarrier2::default()
                        .dst_stage_mask(stage)
                        .dst_access_mask(
                            vk::AccessFlags2::VIDEO_DECODE_READ_KHR
                                | vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR,
                        )
                        .old_layout(vk::ImageLayout::UNDEFINED)
                        .new_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR)
                        .image(image.image)
                        .subresource_range(color_range().layer_count(layers)),
                );
            }
        }
        if let Some(apart) = &self.slots.apart {
            barriers.push(
                vk::ImageMemoryBarrier2::default()
                    .dst_stage_mask(stage)
                    .dst_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::VIDEO_DECODE_DST_KHR)
                    .image(apart.image)
                    .subresource_range(color_range()),
            );
        }
        barriers
    }

    fn copy_source(&self, slot: usize) -> (vk::Image, u32, vk::ImageLayout) {
        if let Some(apart) = &self.slots.apart {
            (apart.image, 0, vk::ImageLayout::VIDEO_DECODE_DST_KHR)
        } else {
            let (image, layer) = self.slots.image_and_layer(slot);
            (image, layer, vk::ImageLayout::VIDEO_DECODE_DPB_KHR)
        }
    }

    fn handover_barrier(&self, target: vk::Buffer) -> vk::BufferMemoryBarrier2<'static> {
        let (from_stage, from_access) = if self.converting.is_some() {
            (
                vk::PipelineStageFlags2::COMPUTE_SHADER,
                vk::AccessFlags2::SHADER_WRITE,
            )
        } else {
            (
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
            )
        };
        vk::BufferMemoryBarrier2::default()
            .src_stage_mask(from_stage)
            .src_access_mask(from_access)
            .src_queue_family_index(self.gpu.family)
            .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .buffer(target)
            .size(vk::WHOLE_SIZE)
    }

    fn record_copying(&mut self, slot: usize, output: usize) -> Result<(), GpuError> {
        let device = &self.gpu.device;
        let (image, layer, resting) = self.copy_source(slot);
        let picture_range = color_range().base_array_layer(layer);
        let readable = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_stage_mask(vk::PipelineStageFlags2::COPY)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
            .old_layout(resting)
            .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .image(image)
            .subresource_range(picture_range);
        let regions = plane_copy_regions(self.layout, layer);
        let target = self.outputs[output].buffer;
        let copied_to = self
            .converting
            .as_ref()
            .map_or(target, |(nv12, _)| nv12.buffer);
        // The compositor reads the buffer next, and the slot may be referred
        // to or decoded over.
        let handed_over = self.handover_barrier(target);
        let back = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(resting)
            .image(image)
            .subresource_range(picture_range);
        // SAFETY: previous copy run was awaited before recording again.
        let commands = unsafe { self.copying.begin()? };
        // SAFETY: the commands are recording on the family that copies and
        // computes, and all they refer to lives through the run.
        unsafe {
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(std::slice::from_ref(&readable)),
            );
            device.cmd_copy_image_to_buffer(
                commands,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                copied_to,
                &regions,
            );
            if let Some((_, to_rgb)) = &self.converting {
                let read = vk::MemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COPY)
                    .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .dst_access_mask(vk::AccessFlags2::SHADER_READ);
                device.cmd_pipeline_barrier2(
                    commands,
                    &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&read)),
                );
                to_rgb.record(commands, output);
            }
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default()
                    .buffer_memory_barriers(std::slice::from_ref(&handed_over))
                    .image_memory_barriers(std::slice::from_ref(&back)),
            );
        }
        let stage = vk::PipelineStageFlags2::ALL_COMMANDS;
        let wait = [self.timeline.at(self.value, stage)];
        self.value += 1;
        // SAFETY: `commands` was recorded for `self.gpu.queue` with valid timeline semaphores.
        unsafe {
            self.copying.run(
                self.gpu.queue,
                &wait,
                &[self.timeline.at(self.value, stage)],
            )
        }
    }
}

fn plane_copy_regions(layout: Layout, layer: u32) -> [vk::BufferImageCopy; 2] {
    let plane = |aspect, at: u32, row: u32, divisor: u32| {
        vk::BufferImageCopy::default()
            .buffer_offset(u64::from(at))
            .buffer_row_length(row)
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(aspect)
                    .base_array_layer(layer)
                    .layer_count(1),
            )
            .image_offset(vk::Offset3D {
                x: (layout.offset.0 / divisor).cast_signed(),
                y: (layout.offset.1 / divisor).cast_signed(),
                z: 0,
            })
            .image_extent(vk::Extent3D {
                width: layout.shown.0 / divisor,
                height: layout.shown.1 / divisor,
                depth: 1,
            })
    };
    // Rows are told in texels: a sample of luma, a pair of chroma's.
    [
        plane(
            vk::ImageAspectFlags::PLANE_0,
            0,
            layout.stride / layout.bytes,
            1,
        ),
        plane(
            vk::ImageAspectFlags::PLANE_1,
            layout.chroma_at,
            layout.stride / (2 * layout.bytes),
            2,
        ),
    ]
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        let Some(decoding) = self.gpu.decoding.as_ref() else {
            return;
        };
        let device = &self.gpu.device;
        let _ = self.copying.wait();
        let _ = self.decoding.wait();
        // SAFETY: every run was waited for.
        unsafe {
            for view in self.slots.views.drain(..) {
                device.destroy_image_view(view, None);
            }
            if self.parameters != vk::VideoSessionParametersKHR::null() {
                (decoding.video.fp().destroy_video_session_parameters_khr)(
                    device.handle(),
                    self.parameters,
                    ptr::null(),
                );
            }
            (decoding.video.fp().destroy_video_session_khr)(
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

fn make_slots(
    gpu: &Rc<Gpu>,
    (decoding, profile_kind): (&Decoding, Profile),
    capabilities: &Capabilities,
    coded: (u32, u32),
    count: usize,
) -> Result<Slots, GpuError> {
    let dpb = vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR;
    let written = vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR | vk::ImageUsageFlags::TRANSFER_SRC;
    let slot_usage = if capabilities.coincide {
        dpb | written
    } else {
        dpb
    };
    let slot_format = format(gpu, decoding, profile_kind, slot_usage)?;
    let images = if capabilities.separate_references {
        (0..count)
            .map(|_| {
                video_image(
                    gpu,
                    (decoding, profile_kind),
                    &slot_format,
                    slot_usage,
                    coded,
                    1,
                )
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![video_image(
            gpu,
            (decoding, profile_kind),
            &slot_format,
            slot_usage,
            coded,
            count as u32,
        )?]
    };
    let apart = if capabilities.coincide {
        None
    } else {
        let format = format(gpu, decoding, profile_kind, written)?;
        Some(video_image(
            gpu,
            (decoding, profile_kind),
            &format,
            written,
            coded,
            1,
        )?)
    };
    let mut slots = Slots {
        gpu: Rc::clone(gpu),
        images,
        views: Vec::with_capacity(count),
        apart,
    };
    for slot in 0..count {
        let (image, layer) = slots.image_and_layer(slot);
        let info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(slot_format.format)
            .subresource_range(color_range().base_array_layer(layer));
        // SAFETY: the info is valid for the call.
        let view = unsafe { gpu.device.create_image_view(&info, None) }
            .called("making the decoder's slots")?;
        slots.views.push(view);
    }
    Ok(slots)
}

type Outputs = (Vec<Exported>, Vec<Planes>, Option<(Exported, ToRgb)>);

fn make_outputs(
    gpu: &Rc<Gpu>,
    layout: Layout,
    output: Output,
    signal: h265::Signal,
    count: usize,
) -> Result<Outputs, GpuError> {
    let (width, height) = layout.shown;
    let rgb_stride = (width * 4).next_multiple_of(ROW_ALIGNMENT);
    let (size, usage) = match output {
        Output::Yuv => (
            layout.size,
            vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::TRANSFER_SRC,
        ),
        Output::Rgb => (
            u64::from(rgb_stride) * u64::from(height),
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        ),
    };
    let mut outputs = Vec::with_capacity(count);
    let mut buffers = Vec::with_capacity(count);
    for _ in 0..count {
        let (exported, fd) = Exported::new(gpu, size, usage, true)?;
        let fd = fd.ok_or(GpuError::NoMemory("a decoded picture"))?;
        let cloned = |fd: &OwnedFd| {
            fd.try_clone().map_err(|_| {
                GpuError::Call(
                    "handing over a decoded picture's buffer",
                    vk::Result::ERROR_TOO_MANY_OBJECTS,
                )
            })
        };
        let planes = match output {
            Output::Yuv => vec![
                (cloned(&fd)?, 0, layout.stride),
                (fd, layout.chroma_at, layout.stride),
            ],
            Output::Rgb => vec![(fd, 0, rgb_stride)],
        };
        buffers.push(Planes {
            fourcc: match (output, layout.bytes) {
                (Output::Yuv, 1) => NV12,
                (Output::Yuv, _) => P010,
                (Output::Rgb, _) => XRGB8888,
            },
            modifier: LINEAR,
            width,
            height,
            planes,
        });
        outputs.push(exported);
    }
    let converting = match output {
        Output::Yuv => None,
        Output::Rgb => {
            let (nv12, _) = Exported::new(
                gpu,
                layout.size,
                vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::STORAGE_BUFFER,
                false,
            )?;
            let targets: Vec<_> = outputs.iter().map(|output| output.buffer).collect();
            let to_rgb = ToRgb::new(
                gpu,
                nv12.buffer,
                &targets,
                layout.shown,
                (layout.stride, layout.chroma_at, rgb_stride / 4),
                signal,
            )?;
            Some((nv12, to_rgb))
        }
    };
    Ok((outputs, buffers, converting))
}

struct ReorderQueue {
    depth: usize,
    pending: Vec<(usize, u64, i32)>,
}

impl ReorderQueue {
    fn new(depth: usize) -> Self {
        Self {
            depth,
            pending: Vec::with_capacity(depth + 1),
        }
    }

    fn push(&mut self, slot: usize, number: u64, poc: i32, out: &mut VecDeque<(usize, u64)>) {
        if self.depth == 0 {
            out.push_back((slot, number));
            return;
        }
        self.pending.push((slot, number, poc));
        while self.pending.len() > self.depth {
            if let Some((min_idx, _)) = self
                .pending
                .iter()
                .enumerate()
                .min_by_key(|&(_, &(_, _, p))| p)
            {
                let (slot, number, _) = self.pending.swap_remove(min_idx);
                out.push_back((slot, number));
            }
        }
    }

    fn drain_into(&mut self, out: &mut VecDeque<(usize, u64)>) {
        self.pending.sort_by_key(|&(_, _, poc)| poc);
        for (slot, number, _) in self.pending.drain(..) {
            out.push_back((slot, number));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_queue_emits_b_frames_in_poc_order_and_drains_on_flush() {
        let mut queue = ReorderQueue::new(2);
        let mut out = VecDeque::new();
        // Decode order: I(0), P(3), B(1), B(2)
        queue.push(0, 0, 0, &mut out);
        queue.push(1, 90, 3, &mut out);
        assert!(out.is_empty());
        queue.push(2, 30, 1, &mut out);
        assert_eq!(out.pop_front(), Some((0, 0)));
        queue.push(3, 60, 2, &mut out);
        assert_eq!(out.pop_front(), Some((2, 30)));
        queue.drain_into(&mut out);
        assert_eq!(out.pop_front(), Some((3, 60)));
        assert_eq!(out.pop_front(), Some((1, 90)));
        assert!(out.is_empty());
    }

    #[test]
    fn reorder_queue_preserves_order_across_mmco5_poc_reset() {
        let mut queue = ReorderQueue::new(2);
        let mut out = VecDeque::new();
        // Pre-reset frames POC 0 and POC 4.
        queue.push(0, 10, 0, &mut out);
        queue.push(1, 20, 4, &mut out);
        // MMCO5 frame: drain prior frames, then push with post-reset POC 0.
        queue.drain_into(&mut out);
        queue.push(2, 30, 0, &mut out);
        // Next frame after MMCO5 has POC 2.
        queue.push(3, 40, 2, &mut out);
        queue.drain_into(&mut out);
        let numbers: Vec<u64> = out.into_iter().map(|(_, n)| n).collect();
        assert_eq!(numbers, vec![10, 20, 30, 40]);
    }

    fn test_h265_sps(crop: Option<[u32; 4]>, log2_max_poc_lsb_minus4: u8) -> h265::Sps {
        h265::Sps {
            vps_id: 0,
            id: 0,
            sub_layers_minus1: 0,
            temporal_nesting: true,
            profile: h265::ProfileTierLevel::default(),
            chroma_format: 1,
            width: 1920,
            height: 1088,
            crop,
            bit_depth_luma_minus8: 0,
            bit_depth_chroma_minus8: 0,
            log2_max_poc_lsb_minus4,
            ordering_info_present: false,
            buffering: h265::Buffering::default(),
            log2_min_cb_minus3: 0,
            log2_diff_cb: 3,
            log2_min_tb_minus2: 0,
            log2_diff_tb: 3,
            max_depth_inter: 0,
            max_depth_intra: 0,
            amp: false,
            sao: false,
            pcm: None,
            short_term_sets: Vec::new(),
            long_term_present: false,
            long_term_poc_lsb: Vec::new(),
            long_term_used: Vec::new(),
            temporal_mvp: false,
            strong_intra: false,
            signal: h265::Signal::default(),
        }
    }

    #[test]
    fn h265_parameter_changes_detect_crop_and_update_poc_lsb() {
        let initial = test_h265_sps(Some([0, 4, 0, 4]), 4);
        let layout = Layout::of(&initial);
        let coded = (initial.width, initial.height);
        let depth = initial.depth();

        let mut told = ParameterSets::default();
        told.sps.insert(0, test_h265_sps(Some([0, 4, 0, 8]), 4));
        let mut state = CodecState::H265 {
            told,
            references: References::default(),
            log2_max_poc_lsb: 8,
        };
        assert!(
            matches!(
                state.apply_sps_changes(coded, depth, layout),
                Err(GpuError::SizeChanged)
            ),
            "changed H.265 conformance crop size must report SizeChanged"
        );

        let mut offset_told = ParameterSets::default();
        offset_told
            .sps
            .insert(0, test_h265_sps(Some([4, 0, 0, 4]), 4));
        let mut offset_codec = CodecState::H265 {
            told: offset_told,
            references: References::default(),
            log2_max_poc_lsb: 8,
        };
        assert!(
            matches!(
                offset_codec.apply_sps_changes(coded, depth, layout),
                Err(GpuError::SizeChanged)
            ),
            "changed H.265 crop offset at same shown size must report SizeChanged"
        );

        let mut poc_told = ParameterSets::default();
        poc_told.sps.insert(0, test_h265_sps(Some([0, 4, 0, 4]), 6));
        let mut poc_codec = CodecState::H265 {
            told: poc_told,
            references: References::default(),
            log2_max_poc_lsb: 8,
        };
        poc_codec
            .apply_sps_changes(coded, depth, layout)
            .expect("unchanged geometry succeeds");
        let CodecState::H265 {
            log2_max_poc_lsb, ..
        } = poc_codec
        else {
            unreachable!();
        };
        assert_eq!(log2_max_poc_lsb, 10);
    }

    #[test]
    fn failed_decode_restores_output_slot() {
        let mut free = vec![0usize, 1, 2];
        let err = with_free_slot(
            &mut free,
            |slots| slots,
            |_slots, _output| Err(GpuError::Call("decode", vk::Result::ERROR_DEVICE_LOST)),
        );
        assert!(err.is_err());
        assert_eq!(
            free,
            vec![0, 1, 2],
            "failed decode must restore the popped output slot"
        );
    }
}
