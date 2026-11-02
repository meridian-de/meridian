//! `VK_KHR_video_encode_quantization_map`, which the Vulkan bindings here
//! predate: its structures and values as the Vulkan headers declare them.
//! A quantization delta map raises or lowers the quantizer block by block,
//! on top of what rate control chose.

#![expect(
    unsafe_code,
    reason = "the structures are chained by implementing the bindings' unsafe marker traits"
)]

use std::ffi::{CStr, c_void};

use ash::vk;

pub const NAME: &CStr = c"VK_KHR_video_encode_quantization_map";
pub const DELTA_MAP_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(0x0200_0000);
pub const MAP_LAYOUT: vk::ImageLayout = vk::ImageLayout::from_raw(1_000_553_000);
pub const ALLOW_DELTA_MAP: vk::VideoSessionCreateFlagsKHR =
    vk::VideoSessionCreateFlagsKHR::from_raw(0x8);
pub const MAP_COMPATIBLE: vk::VideoSessionParametersCreateFlagsKHR =
    vk::VideoSessionParametersCreateFlagsKHR::from_raw(0x1);
pub const WITH_DELTA_MAP: vk::VideoEncodeFlagsKHR = vk::VideoEncodeFlagsKHR::from_raw(0x1);
pub const DELTA_MAP_CAPABILITY: vk::VideoEncodeCapabilityFlagsKHR =
    vk::VideoEncodeCapabilityFlagsKHR::from_raw(0x4);

/// `VkPhysicalDeviceVideoEncodeQuantizationMapFeaturesKHR`.
#[repr(C)]
pub struct Features {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    pub maps: vk::Bool32,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_553_009),
            p_next: std::ptr::null_mut(),
            maps: vk::FALSE,
        }
    }
}

// SAFETY: laid out as the headers declare it, starting as every chained
// structure does.
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
// SAFETY: as above.
unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

/// `VkVideoEncodeQuantizationMapCapabilitiesKHR`: the most texels a map
/// may have each way.
#[repr(C)]
pub struct Capabilities {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    pub largest: vk::Extent2D,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_553_000),
            p_next: std::ptr::null_mut(),
            largest: vk::Extent2D::default(),
        }
    }
}

// SAFETY: as for `Features`.
unsafe impl vk::ExtendsVideoCapabilitiesKHR for Capabilities {}

/// `VkVideoEncodeH264QuantizationMapCapabilitiesKHR` or its H.265 twin,
/// laid out alike: how far a delta map may move a block's quantizer.
#[repr(C)]
pub struct DeltaRange {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    pub min: i32,
    pub max: i32,
}

impl DeltaRange {
    pub fn h264() -> Self {
        Self::of(1_000_553_003)
    }

    pub fn h265() -> Self {
        Self::of(1_000_553_004)
    }

    fn of(s_type: i32) -> Self {
        Self {
            s_type: vk::StructureType::from_raw(s_type),
            p_next: std::ptr::null_mut(),
            min: 0,
            max: 0,
        }
    }
}

// SAFETY: as for `Features`.
unsafe impl vk::ExtendsVideoCapabilitiesKHR for DeltaRange {}

/// `VkVideoFormatQuantizationMapPropertiesKHR`: how many pixels a texel of
/// a map stands for.
#[repr(C)]
pub struct FormatProperties {
    s_type: vk::StructureType,
    pub p_next: *mut c_void,
    pub texel: vk::Extent2D,
}

impl Default for FormatProperties {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_553_001),
            p_next: std::ptr::null_mut(),
            texel: vk::Extent2D::default(),
        }
    }
}

/// `VkVideoFormatH265QuantizationMapPropertiesKHR`: the coding tree block
/// sizes a map of this format and texel size can be used with.
#[repr(C)]
pub struct H265FormatProperties {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    pub ctbs: vk::VideoEncodeH265CtbSizeFlagsKHR,
}

impl Default for H265FormatProperties {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_553_006),
            p_next: std::ptr::null_mut(),
            ctbs: vk::VideoEncodeH265CtbSizeFlagsKHR::empty(),
        }
    }
}

/// `VkVideoEncodeQuantizationMapSessionParametersCreateInfoKHR`.
#[repr(C)]
pub struct SessionParameters {
    s_type: vk::StructureType,
    p_next: *const c_void,
    pub texel: vk::Extent2D,
}

impl SessionParameters {
    pub fn new(texel: vk::Extent2D) -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_553_005),
            p_next: std::ptr::null(),
            texel,
        }
    }
}

// SAFETY: as for `Features`.
unsafe impl vk::ExtendsVideoSessionParametersCreateInfoKHR for SessionParameters {}

/// `VkVideoEncodeQuantizationMapInfoKHR`: the map a picture is encoded with.
#[repr(C)]
pub struct MapInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    pub map: vk::ImageView,
    pub extent: vk::Extent2D,
}

impl MapInfo {
    pub fn new(map: vk::ImageView, extent: vk::Extent2D) -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_553_002),
            p_next: std::ptr::null(),
            map,
            extent,
        }
    }
}

// SAFETY: as for `Features`.
unsafe impl vk::ExtendsVideoEncodeInfoKHR for MapInfo {}
