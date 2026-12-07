//! Images: the GPU's own, and dmabufs other processes and the display share
//! with it.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    collections::VecDeque,
    ops::Range,
    os::fd::{AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicI32, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use ash::{ext, vk};

use crate::{
    Called, Device, Encoding, Format, VulkanError,
    commands::Timeline,
    format_of,
    heap::{Bound, Heap},
    pipeline::Conversion,
};

/// One plane of a dmabuf, as its exporter describes it.
#[derive(Debug, Clone, Copy)]
pub struct Plane<'a> {
    pub fd: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
}

/// A buffer shared as dmabufs: its size, DRM format and modifier, and the
/// planes the modifier lays it out in.
#[derive(Debug, Clone, Copy)]
pub struct Dmabuf<'a> {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: &'a [Plane<'a>],
    /// How its colors are held, if it is YUV.
    pub encoding: Encoding,
}

/// A way of reading a YUV image: what its colors are held in, and what its
/// modifier lets the GPU do with chroma, which has fewer samples than pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ycbcr {
    pub format: vk::Format,
    pub encoding: Encoding,
    /// Chroma is blended between its samples, not taken from the nearest.
    pub linear: bool,
    /// Chroma samples lie between luma's, not on them.
    pub midpoint: bool,
}

impl Ycbcr {
    pub(crate) fn of(
        format: vk::Format,
        encoding: Encoding,
        features: vk::FormatFeatureFlags2,
    ) -> Option<Self> {
        let midpoint = features.contains(vk::FormatFeatureFlags2::MIDPOINT_CHROMA_SAMPLES);
        let cosited = features.contains(vk::FormatFeatureFlags2::COSITED_CHROMA_SAMPLES);
        (midpoint || cosited).then_some(Self {
            format,
            encoding,
            linear: features
                .contains(vk::FormatFeatureFlags2::SAMPLED_IMAGE_YCBCR_CONVERSION_LINEAR_FILTER),
            midpoint,
        })
    }
}

pub fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1)
}

/// The views to sample the image through and to draw into it, each null
/// when `usage` has no such use. They differ for a format with padding,
/// sampled as opaque, which a view drawn into cannot swizzle.
fn views(
    device: &Device,
    image: vk::Image,
    format: Format,
    usage: vk::ImageUsageFlags,
    conversion: Option<vk::SamplerYcbcrConversion>,
    what: &'static str,
) -> Result<Views, VulkanError> {
    let raw = &device.device;
    let make = |components| {
        let mut converted = conversion
            .map(|conversion| vk::SamplerYcbcrConversionInfo::default().conversion(conversion));
        let mut info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format.vk)
            .components(components)
            .subresource_range(color_range());
        if let Some(converted) = &mut converted {
            info = info.push_next(converted);
        }
        // SAFETY: the info is valid for the call.
        unsafe { raw.create_image_view(&info, None) }.called_on(device, what)
    };
    let mut views = Views::default();
    if usage.contains(vk::ImageUsageFlags::SAMPLED) {
        views.sampled = make(format.components())?;
    }
    if usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT) {
        views.drawn = make(vk::ComponentMapping::default()).inspect_err(|_| {
            // SAFETY: the view was just made and is not used; a null one is
            // ignored.
            unsafe { raw.destroy_image_view(views.sampled, None) };
        })?;
    }
    Ok(views)
}

/// The views of an image, null for a use it was not made for.
#[derive(Debug, Default, Clone, Copy)]
pub struct Views {
    pub sampled: vk::ImageView,
    pub drawn: vk::ImageView,
}

impl Views {
    /// # Safety
    /// The GPU is done with the views.
    unsafe fn destroy(self, device: &ash::Device) {
        // SAFETY: as the caller promises; a null view is ignored.
        unsafe {
            device.destroy_image_view(self.sampled, None);
            device.destroy_image_view(self.drawn, None);
        }
    }
}

/// The layout an image is in, as recorded so far.
#[derive(Debug, Default)]
pub struct Layout(AtomicI32);

impl Layout {
    /// Notes that the image is in `layout` from now on: the one it was in.
    pub fn replace(&self, layout: vk::ImageLayout) -> vk::ImageLayout {
        vk::ImageLayout::from_raw(self.0.swap(layout.as_raw(), Ordering::Relaxed))
    }

    pub fn get(&self) -> vk::ImageLayout {
        vk::ImageLayout::from_raw(self.0.load(Ordering::Relaxed))
    }
}

/// An image in memory of the GPU's own, tiled as the GPU likes best.
pub struct Image {
    device: Arc<Device>,
    pub image: vk::Image,
    memory: Option<Bound>,
    pub views: Views,
    pub format: Format,
    pub size: (u32, u32),
    /// The layout the last command recorded on it left it in.
    pub layout: Layout,
}

impl Image {
    /// One bound into `heap`.
    ///
    /// # Errors
    /// When Meridian does not draw `fourcc`, or the GPU cannot make it.
    pub(crate) fn new(
        device: &Arc<Device>,
        fourcc: u32,
        (width, height): (u32, u32),
        usage: vk::ImageUsageFlags,
        heap: &Arc<Heap>,
    ) -> Result<Self, VulkanError> {
        device.ensure_alive("making an image")?;
        let format = format_of(fourcc).ok_or(VulkanError::Format(fourcc))?;
        // An image larger than the format allows, or empty, is no error
        // Vulkan reports: making one is undefined.
        // SAFETY: the physical device comes from this instance.
        let allowed = unsafe {
            device.instance.get_physical_device_image_format_properties(
                device.physical,
                format.vk,
                vk::ImageType::TYPE_2D,
                vk::ImageTiling::OPTIMAL,
                usage,
                vk::ImageCreateFlags::empty(),
            )
        }
        .called("asking what images the GPU makes")?
        .max_extent;
        if width == 0 || height == 0 || width > allowed.width || height > allowed.height {
            return Err(VulkanError::Size(width, height));
        }
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format.vk)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let raw = &device.device;
        // SAFETY: the info is valid for the call.
        let image =
            unsafe { raw.create_image(&info, None) }.called_on(device, "making an image")?;
        let mut dedicated = vk::MemoryDedicatedRequirements::default();
        let mut requirements = vk::MemoryRequirements2::default().push_next(&mut dedicated);
        let info = vk::ImageMemoryRequirementsInfo2::default().image(image);
        // SAFETY: the image was just made, and the chain is valid for the
        // call.
        unsafe { raw.get_image_memory_requirements2(&info, &mut requirements) };
        let requirements = requirements.memory_requirements;
        let own = (dedicated.requires_dedicated_allocation == vk::TRUE).then_some(image);
        let memory = match heap.bind(requirements, own) {
            Ok(memory) => memory,
            Err(error) => {
                // SAFETY: the image is not used.
                unsafe { raw.destroy_image(image, None) };
                return Err(error);
            }
        };
        let (bound, offset) = (memory.memory, memory.offset);
        let mut made = Self {
            device: Arc::clone(device),
            image,
            memory: Some(memory),
            views: Views::default(),
            format,
            size: (width, height),
            layout: Layout::default(),
        };
        // SAFETY: the range is of a type, size and alignment the image takes,
        // and no other image is bound to it.
        unsafe { raw.bind_image_memory(image, bound, offset) }
            .called_on(device, "making an image")?;
        made.views = views(device, image, format, usage, None, "making an image")?;
        Ok(made)
    }
}

impl Image {
    pub(crate) fn device(&self) -> &Arc<Device> {
        &self.device
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.memory.as_ref().map_or(0, |memory| memory.size)
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let device = &self.device.device;
        // SAFETY: whoever drops it waited for the GPU to be done with it.
        unsafe {
            self.views.destroy(device);
            device.destroy_image(self.image, None);
        }
        // Given back only once the image bound into it is gone.
        drop(self.memory.take());
    }
}

/// How long a buffer let go of, or memory no image is in any more, is kept
/// for the next one asked for, unless memory runs short first.
pub(crate) const SPARE_FOR: Duration = Duration::from_secs(30);
/// The most bytes kept in each set of spares, the oldest let go of first.
const MAX_SPARE_BYTES: usize = 64 << 20;

pub(crate) trait Spare {
    fn bytes(&self) -> usize;
}

impl Spare for Mapped {
    fn bytes(&self) -> usize {
        self.size
    }
}

/// Buffers let go of, kept a while so that one made and dropped frame after
/// frame, as the staging for a surface's every commit is, is not made anew
/// each time. Each comes back once the last run using it ended.
pub(crate) struct Spares<T>(Mutex<VecDeque<(T, Instant)>>);

impl<T> Default for Spares<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Spare> Spares<T> {
    fn keep(&self, spare: T) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.push_back((spare, Instant::now()));
        let mut total: usize = kept.iter().map(|(spare, _)| spare.bytes()).sum();
        while total > MAX_SPARE_BYTES {
            let Some((dropped, _)) = kept.pop_front() else {
                break;
            };
            total -= dropped.bytes();
        }
    }

    pub(crate) fn take(&self, fits: impl Fn(&T) -> bool) -> Option<T> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (at, _) = kept
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, (spare, _))| fits(spare))
            .min_by_key(|(_, (spare, _))| spare.bytes())?;
        kept.remove(at).map(|(spare, _)| spare)
    }

    pub(crate) fn until(&self) -> Option<Instant> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|&(_, since)| since + SPARE_FOR)
            .min()
    }

    pub(crate) fn let_go(&self, now: Instant) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|&(_, since)| now.saturating_duration_since(since) < SPARE_FOR);
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(spare, _)| spare.bytes() as u64)
            .sum()
    }

    pub(crate) fn let_go_of_all(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// A dmabuf taken in as an image. Its memory is shared with the process
/// that made it, so every use takes it over from that process
/// (`QUEUE_FAMILY_FOREIGN_EXT`) and gives it back after.
pub struct Imported {
    device: Arc<Device>,
    pub image: vk::Image,
    memory: Vec<vk::DeviceMemory>,
    pub views: Views,
    pub format: Format,
    pub size: (u32, u32),
    pub modifier: u64,
    /// What it was taken in for.
    pub usage: vk::ImageUsageFlags,
    pub(crate) files: Vec<OwnedFd>,
    pub(crate) released: Option<Arc<Released>>,
    pub(crate) ycbcr: Option<Ycbcr>,
    pub(crate) conversion: Option<Arc<Conversion>>,
    fresh: AtomicBool,
    pub(crate) shared: Option<Arc<SharedMemory>>,
}

pub(crate) struct SharedMemory {
    device: Arc<Device>,
    memory: vk::DeviceMemory,
    size: vk::DeviceSize,
    index: u32,
    file: OwnedFd,
    dedicated: bool,
}

impl SharedMemory {
    /// Whether an image with these needs can be bound into it at its start.
    /// Memory more than twice what the image needs is passed over, so a
    /// window made much smaller lets its larger memory go.
    fn fits(&self, needs: &vk::MemoryRequirements) -> bool {
        !self.dedicated
            && needs.size <= self.size
            && needs.size * 2 > self.size
            && needs.memory_type_bits & (1 << self.index) != 0
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        // SAFETY: the images bound into it were destroyed before their
        // last hold on it went, after the GPU was done with them.
        unsafe { self.device.device.free_memory(self.memory, None) };
    }
}

/// How an image made to be shared lies as a dmabuf: its file, its
/// modifier, and the offset and stride of each of its planes in the file.
#[derive(Debug)]
pub struct Exported {
    pub file: OwnedFd,
    pub modifier: u64,
    pub planes: Vec<(u32, u32)>,
}

/// The modifiers of `format` the GPU tiles images in, with how many memory
/// planes each takes and what it can do with them; none on a device that
/// takes no dmabufs.
pub fn modifiers(device: &Device, format: vk::Format) -> Vec<vk::DrmFormatModifierProperties2EXT> {
    if !device.dmabufs {
        return Vec::new();
    }
    let mut list = vk::DrmFormatModifierPropertiesList2EXT::default();
    let mut properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: the chain is valid for the call; this one asks the count.
    unsafe {
        device.instance.get_physical_device_format_properties2(
            device.physical,
            format,
            &mut properties,
        );
    }
    let mut modifiers = vec![
        vk::DrmFormatModifierProperties2EXT::default();
        list.drm_format_modifier_count as usize
    ];
    let mut list = vk::DrmFormatModifierPropertiesList2EXT::default()
        .drm_format_modifier_properties(&mut modifiers);
    let mut properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: as above, with room for every modifier.
    unsafe {
        device.instance.get_physical_device_format_properties2(
            device.physical,
            format,
            &mut properties,
        );
    }
    let count = list.drm_format_modifier_count as usize;
    modifiers.truncate(count);
    modifiers
}

pub(crate) fn makes(device: &Device, format: vk::Format, usage: vk::ImageUsageFlags) -> bool {
    let mut features = vk::FormatProperties3::default();
    let mut properties = vk::FormatProperties2::default().push_next(&mut features);
    // SAFETY: the chain is valid for the call.
    unsafe {
        device.instance.get_physical_device_format_properties2(
            device.physical,
            format,
            &mut properties,
        );
    }
    features
        .optimal_tiling_features
        .contains(features_for(usage))
}

pub(crate) fn features_for(usage: vk::ImageUsageFlags) -> vk::FormatFeatureFlags2 {
    let mut features = vk::FormatFeatureFlags2::empty();
    if usage.contains(vk::ImageUsageFlags::SAMPLED) {
        features |= vk::FormatFeatureFlags2::SAMPLED_IMAGE;
    }
    if usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT) {
        features |= vk::FormatFeatureFlags2::COLOR_ATTACHMENT;
    }
    if usage.contains(vk::ImageUsageFlags::TRANSFER_SRC) {
        features |= vk::FormatFeatureFlags2::TRANSFER_SRC;
    }
    if usage.contains(vk::ImageUsageFlags::TRANSFER_DST) {
        features |= vk::FormatFeatureFlags2::TRANSFER_DST;
    }
    features
}

/// Whether a dmabuf of `format` with `modifier` can be made an image of
/// `usage` as large as `size`.
pub fn importable(
    device: &Device,
    format: vk::Format,
    modifier: u64,
    usage: vk::ImageUsageFlags,
    disjoint: bool,
    size: (u32, u32),
) -> bool {
    shared_features(device, format, modifier, usage, disjoint, size)
        .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
}

fn copied(file: &OwnedFd) -> Result<OwnedFd, VulkanError> {
    file.try_clone()
        .map_err(|_| VulkanError::Call("making a shared image", vk::Result::ERROR_TOO_MANY_OBJECTS))
}

fn shared_features(
    device: &Device,
    format: vk::Format,
    modifier: u64,
    usage: vk::ImageUsageFlags,
    disjoint: bool,
    (width, height): (u32, u32),
) -> vk::ExternalMemoryFeatureFlags {
    if !device.dmabufs {
        return vk::ExternalMemoryFeatureFlags::empty();
    }
    let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let flags = if disjoint {
        vk::ImageCreateFlags::DISJOINT
    } else {
        vk::ImageCreateFlags::empty()
    };
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(usage)
        .flags(flags)
        .push_next(&mut drm)
        .push_next(&mut external);
    let mut external_properties = vk::ExternalImageFormatProperties::default();
    let mut properties = vk::ImageFormatProperties2::default().push_next(&mut external_properties);
    // SAFETY: the chains are valid for the call.
    let supported = unsafe {
        device
            .instance
            .get_physical_device_image_format_properties2(device.physical, &info, &mut properties)
    };
    let extent = properties.image_format_properties.max_extent;
    if supported.is_ok() && width <= extent.width && height <= extent.height {
        external_properties
            .external_memory_properties
            .external_memory_features
    } else {
        vk::ExternalMemoryFeatureFlags::empty()
    }
}

fn one_file(planes: &[Plane<'_>]) -> bool {
    let ids: Vec<Option<(u64, u64)>> = planes
        .iter()
        .map(|plane| {
            rustix::fs::fstat(plane.fd)
                .ok()
                .map(|stat| (stat.st_dev, stat.st_ino))
        })
        .collect();
    ids.first()
        .is_some_and(|first| first.is_some() && ids.iter().all(|id| id == first))
}

fn check(
    device: &Device,
    dmabuf: &Dmabuf<'_>,
    usage: vk::ImageUsageFlags,
) -> Result<(Format, bool, Option<Ycbcr>), VulkanError> {
    if dmabuf.width == 0 || dmabuf.height == 0 {
        return Err(VulkanError::Size(dmabuf.width, dmabuf.height));
    }
    let format = format_of(dmabuf.fourcc).ok_or(VulkanError::Format(dmabuf.fourcc))?;
    let unimportable = || VulkanError::Unimportable(dmabuf.fourcc, dmabuf.modifier);
    let planes = dmabuf.planes;
    if planes.is_empty() || planes.len() > 4 {
        return Err(VulkanError::Planes(planes.len()));
    }
    let modifier = modifiers(device, format.vk)
        .into_iter()
        .find(|modifier| modifier.drm_format_modifier == dmabuf.modifier)
        .ok_or_else(unimportable)?;
    if modifier.drm_format_modifier_plane_count as usize != planes.len() {
        return Err(VulkanError::Planes(planes.len()));
    }
    let disjoint = planes.len() > 1 && !one_file(planes);
    let needed = features_for(usage)
        | if disjoint {
            vk::FormatFeatureFlags2::DISJOINT
        } else {
            vk::FormatFeatureFlags2::empty()
        };
    if !modifier
        .drm_format_modifier_tiling_features
        .contains(needed)
        || !importable(
            device,
            format.vk,
            dmabuf.modifier,
            usage,
            disjoint,
            (dmabuf.width, dmabuf.height),
        )
    {
        return Err(unimportable());
    }
    let ycbcr = if format.yuv {
        if !device.ycbcr {
            return Err(unimportable());
        }
        let features = modifier.drm_format_modifier_tiling_features;
        Some(Ycbcr::of(format.vk, dmabuf.encoding, features).ok_or_else(unimportable)?)
    } else {
        None
    };
    Ok((format, disjoint, ycbcr))
}

impl Imported {
    /// Takes `dmabuf` in, for `usage`.
    ///
    /// # Errors
    /// When Meridian does not draw its format, or the GPU does not take it
    /// with its modifier and planes.
    pub fn new(
        device: &Arc<Device>,
        dmabuf: &Dmabuf<'_>,
        usage: vk::ImageUsageFlags,
    ) -> Result<Self, VulkanError> {
        Self::converted(device, dmabuf, usage, &|_| {
            Err(VulkanError::Format(dmabuf.fourcc))
        })
    }

    pub(crate) fn device(&self) -> &Arc<Device> {
        &self.device
    }

    pub(crate) fn converted(
        device: &Arc<Device>,
        dmabuf: &Dmabuf<'_>,
        usage: vk::ImageUsageFlags,
        conversions: &dyn Fn(Ycbcr) -> Result<Arc<Conversion>, VulkanError>,
    ) -> Result<Self, VulkanError> {
        device.ensure_alive("taking in a dmabuf")?;
        let (format, disjoint, ycbcr) = check(device, dmabuf, usage)?;
        let conversion = ycbcr.map(conversions).transpose()?;
        let planes = dmabuf.planes;
        let layouts: Vec<vk::SubresourceLayout> = planes
            .iter()
            .map(|plane| vk::SubresourceLayout {
                offset: u64::from(plane.offset),
                row_pitch: u64::from(plane.stride),
                ..Default::default()
            })
            .collect();
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(dmabuf.modifier)
            .plane_layouts(&layouts);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::ImageCreateInfo::default()
            .flags(if disjoint {
                vk::ImageCreateFlags::DISJOINT
            } else {
                vk::ImageCreateFlags::empty()
            })
            .image_type(vk::ImageType::TYPE_2D)
            .format(format.vk)
            .extent(vk::Extent3D {
                width: dmabuf.width,
                height: dmabuf.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut explicit)
            .push_next(&mut external);
        let raw = &device.device;
        // SAFETY: the info and its chain are valid for the call.
        let image =
            unsafe { raw.create_image(&info, None) }.called_on(device, "taking in a dmabuf")?;
        let mut imported = Self {
            device: Arc::clone(device),
            image,
            memory: Vec::new(),
            views: Views::default(),
            format,
            size: (dmabuf.width, dmabuf.height),
            modifier: dmabuf.modifier,
            usage,
            files: Vec::new(),
            released: None,
            ycbcr,
            conversion,
            fresh: AtomicBool::new(false),
            shared: None,
        };
        // From here a failure drops `imported`, which lets go of what was
        // made so far.
        let memories = if disjoint { planes.len() } else { 1 };
        let aspects = [
            vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
        ];
        let mut binds = Vec::with_capacity(memories);
        for (plane, aspect) in planes.iter().zip(aspects).take(memories) {
            let memory = imported.import_plane(plane.fd, disjoint.then_some(aspect))?;
            imported.memory.push(memory);
            binds.push((memory, aspect));
        }
        let mut plane_infos: Vec<vk::BindImagePlaneMemoryInfo> = binds
            .iter()
            .map(|&(_, aspect)| vk::BindImagePlaneMemoryInfo::default().plane_aspect(aspect))
            .collect();
        let infos: Vec<vk::BindImageMemoryInfo> = binds
            .iter()
            .zip(plane_infos.iter_mut())
            .map(|(&(memory, _), plane)| {
                let info = vk::BindImageMemoryInfo::default()
                    .image(image)
                    .memory(memory);
                if disjoint {
                    info.push_next(plane)
                } else {
                    info
                }
            })
            .collect();
        // SAFETY: each memory was imported for this image, or its plane.
        unsafe { raw.bind_image_memory2(&infos) }.called_on(device, "taking in a dmabuf")?;
        imported.views = views(
            device,
            image,
            format,
            usage,
            imported.conversion.as_deref().map(Conversion::handle),
            "taking in a dmabuf",
        )?;
        Ok(imported)
    }

    /// A new image of `fourcc`, `size` large, for `usage`, in whichever of
    /// `modifiers` the driver lays it out best, with its memory shared as a
    /// dmabuf: the image, and how the dmabuf lies.
    ///
    /// # Errors
    /// When the GPU shares no such image in any of `modifiers`, or has no
    /// memory for it.
    pub(crate) fn exported(
        device: &Arc<Device>,
        fourcc: u32,
        size: (u32, u32),
        modifiers: &[u64],
        usage: vk::ImageUsageFlags,
        reusing: Option<&Arc<SharedMemory>>,
    ) -> Result<(Self, Exported), VulkanError> {
        let format = format_of(fourcc)
            .filter(|format| !format.yuv)
            .ok_or(VulkanError::Format(fourcc))?;
        let known = self::modifiers(device, format.vk);
        let chosen: Vec<u64> = modifiers
            .iter()
            .copied()
            .filter(|&modifier| {
                known.iter().any(|known| {
                    known.drm_format_modifier == modifier
                        && known
                            .drm_format_modifier_tiling_features
                            .contains(features_for(usage))
                })
            })
            .filter(|&modifier| {
                shared_features(device, format.vk, modifier, usage, false, size)
                    .contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE)
            })
            .collect();
        if chosen.is_empty() {
            return Err(VulkanError::Unshareable(fourcc));
        }
        let mut list =
            vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(&chosen);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format.vk)
            .extent(vk::Extent3D {
                width: size.0,
                height: size.1,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut list)
            .push_next(&mut external);
        let raw = &device.device;
        // SAFETY: the info and its chain are valid for the call.
        let image =
            unsafe { raw.create_image(&info, None) }.called_on(device, "making a shared image")?;
        let mut made = Self {
            device: Arc::clone(device),
            image,
            memory: Vec::new(),
            views: Views::default(),
            format,
            size,
            modifier: 0,
            usage,
            files: Vec::new(),
            released: None,
            ycbcr: None,
            conversion: None,
            fresh: AtomicBool::new(true),
            shared: None,
        };
        // From here a failure drops `made`, which lets go of what was made
        // so far.
        let mut properties = vk::ImageDrmFormatModifierPropertiesEXT::default();
        let loader = ext::image_drm_format_modifier::Device::new(&device.instance, raw);
        // SAFETY: the image was made with a modifier.
        unsafe { loader.get_image_drm_format_modifier_properties(image, &mut properties) }
            .called_on(device, "making a shared image")?;
        made.modifier = properties.drm_format_modifier;
        let file = made.share_memory(reusing)?;
        let count = known
            .iter()
            .find(|known| known.drm_format_modifier == made.modifier)
            .map_or(1, |known| known.drm_format_modifier_plane_count as usize);
        let planes = made
            .memory_planes(count)
            .ok_or(VulkanError::Unshareable(fourcc))?;
        made.views = views(device, image, format, usage, None, "making a shared image")?;
        made.files.push(copied(&file)?);
        let exported = Exported {
            file,
            modifier: made.modifier,
            planes,
        };
        Ok((made, exported))
    }

    fn share_memory(
        &mut self,
        reusing: Option<&Arc<SharedMemory>>,
    ) -> Result<OwnedFd, VulkanError> {
        let device = &self.device;
        let raw = &device.device;
        let image = self.image;
        let mut dedication = vk::MemoryDedicatedRequirements::default();
        let mut asked = vk::MemoryRequirements2::default().push_next(&mut dedication);
        let info = vk::ImageMemoryRequirementsInfo2::default().image(image);
        // SAFETY: the image was just made.
        unsafe { raw.get_image_memory_requirements2(&info, &mut asked) };
        let needs = asked.memory_requirements;
        let dedicated = dedication.requires_dedicated_allocation == vk::TRUE
            || shared_features(
                device,
                self.format.vk,
                self.modifier,
                self.usage,
                false,
                self.size,
            )
            .contains(vk::ExternalMemoryFeatureFlags::DEDICATED_ONLY);
        if let Some(memory) = reusing.filter(|memory| !dedicated && memory.fits(&needs)) {
            // SAFETY: the memory is large enough and of a type the image
            // takes; what was bound into it before is no longer drawn.
            unsafe { raw.bind_image_memory(image, memory.memory, 0) }
                .called("making a shared image")?;
            self.shared = Some(Arc::clone(memory));
            return copied(&memory.file);
        }
        let index = device
            .memory_type(
                needs.memory_type_bits,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )
            .ok_or(VulkanError::NoMemory("a shared image"))?;
        // Room to grow into, so a window widened by its edge allocates
        // again only every quarter more.
        let size = if dedicated {
            needs.size
        } else {
            needs.size + needs.size / 4
        };
        tracing::debug!(size, dedicated, "memory allocated to share");
        let mut alone = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut export = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(size)
            .memory_type_index(index)
            .push_next(&mut export);
        if dedicated {
            allocate = allocate.push_next(&mut alone);
        }
        // SAFETY: the chain is valid for the call.
        let memory =
            unsafe { raw.allocate_memory(&allocate, None) }.called("making a shared image")?;
        let get = vk::MemoryGetFdInfoKHR::default()
            .memory(memory)
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        // SAFETY: the memory was allocated to be exported as a dmabuf.
        let fd = match unsafe { device.memory_fd.get_memory_fd(&get) } {
            Ok(fd) => fd,
            Err(error) => {
                // SAFETY: nothing was bound into it.
                unsafe { raw.free_memory(memory, None) };
                return Err(VulkanError::Call("making a shared image", error));
            }
        };
        let shared = Arc::new(SharedMemory {
            device: Arc::clone(device),
            memory,
            size,
            index,
            // SAFETY: the call hands over a new descriptor, owned from here.
            file: unsafe { OwnedFd::from_raw_fd(fd) },
            dedicated,
        });
        // SAFETY: the memory was allocated for this image, of a type it
        // takes.
        unsafe { raw.bind_image_memory(image, memory, 0) }.called("making a shared image")?;
        let file = copied(&shared.file);
        self.shared = Some(shared);
        file
    }

    fn memory_planes(&self, count: usize) -> Option<Vec<(u32, u32)>> {
        let aspects = [
            vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
        ];
        aspects
            .into_iter()
            .take(count)
            .map(|aspect| {
                let subresource = vk::ImageSubresource::default().aspect_mask(aspect);
                // SAFETY: the image has a modifier with this many memory
                // planes.
                let layout = unsafe {
                    self.device
                        .device
                        .get_image_subresource_layout(self.image, subresource)
                };
                Some((
                    u32::try_from(layout.offset).ok()?,
                    u32::try_from(layout.row_pitch).ok()?,
                ))
            })
            .collect()
    }

    /// Records taking the image over from the process that shares it, into
    /// `layout` for `access` at `stage`. What that process left is kept:
    /// shared memory is in the general layout outside of Vulkan. It comes
    /// after every semaphore the run waits for, which the barrier chains
    /// on by starting from all commands.
    pub fn acquire(
        &self,
        buffer: vk::CommandBuffer,
        layout: vk::ImageLayout,
        stage: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
    ) {
        let barrier = self.acquiring(layout, stage, access);
        self.barrier(buffer, barrier);
    }

    /// The barrier `acquire` records, to record with others.
    pub fn acquiring(
        &self,
        layout: vk::ImageLayout,
        stage: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
    ) -> vk::ImageMemoryBarrier2<'static> {
        let barrier = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_stage_mask(stage)
            .dst_access_mask(access)
            .new_layout(layout)
            .image(self.image)
            .subresource_range(color_range());
        if self.fresh.swap(false, Ordering::Relaxed) {
            return barrier
                .old_layout(vk::ImageLayout::UNDEFINED)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
        }
        barrier
            .old_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .dst_queue_family_index(self.device.graphics.family)
    }

    /// Records giving the image back after the commands before, which left
    /// it in `layout` after `access` at `stage`.
    pub fn release(
        &self,
        buffer: vk::CommandBuffer,
        layout: vk::ImageLayout,
        stage: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
    ) {
        let barrier = self.releasing(layout, stage, access);
        self.barrier(buffer, barrier);
    }

    /// The barrier `release` records, to record with others.
    pub fn releasing(
        &self,
        layout: vk::ImageLayout,
        stage: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
    ) -> vk::ImageMemoryBarrier2<'static> {
        vk::ImageMemoryBarrier2::default()
            .src_stage_mask(stage)
            .src_access_mask(access)
            .dst_stage_mask(vk::PipelineStageFlags2::NONE)
            .old_layout(layout)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(self.device.graphics.family)
            .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .image(self.image)
            .subresource_range(color_range())
    }

    fn barrier(&self, buffer: vk::CommandBuffer, barrier: vk::ImageMemoryBarrier2<'_>) {
        let barriers = [barrier];
        let dependency = vk::DependencyInfo::default().image_memory_barriers(&barriers);
        // SAFETY: the buffer is recording, on the graphics queue's family.
        unsafe {
            self.device
                .device
                .cmd_pipeline_barrier2(buffer, &dependency);
        };
    }

    fn import_plane(
        &self,
        fd: BorrowedFd<'_>,
        aspect: Option<vk::ImageAspectFlags>,
    ) -> Result<vk::DeviceMemory, VulkanError> {
        let device = &self.device;
        let raw = &device.device;
        let owned: OwnedFd = fd.try_clone_to_owned().map_err(|_| {
            VulkanError::Call("taking in a dmabuf", vk::Result::ERROR_TOO_MANY_OBJECTS)
        })?;
        let mut fd_properties = vk::MemoryFdPropertiesKHR::default();
        // SAFETY: the descriptor is a dmabuf, open through the call.
        unsafe {
            device.memory_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                owned.as_raw_fd(),
                &mut fd_properties,
            )
        }
        .called_on(device, "taking in a dmabuf")?;
        let requirements = match aspect {
            Some(aspect) => {
                let mut plane =
                    vk::ImagePlaneMemoryRequirementsInfo::default().plane_aspect(aspect);
                let info = vk::ImageMemoryRequirementsInfo2::default()
                    .image(self.image)
                    .push_next(&mut plane);
                let mut requirements = vk::MemoryRequirements2::default();
                // SAFETY: the image is disjoint, so each plane has its own.
                unsafe { raw.get_image_memory_requirements2(&info, &mut requirements) };
                requirements.memory_requirements
            }
            // SAFETY: the image was just made.
            None => unsafe { raw.get_image_memory_requirements(self.image) },
        };
        // Reject undersized backing buffers before binding so shaders cannot
        // read past the end of an imported GEM object and fault the GPU SMMU.
        let backing_size = rustix::fs::seek(&owned, rustix::fs::SeekFrom::End(0)).ok();
        let _ = rustix::fs::seek(&owned, rustix::fs::SeekFrom::Start(0));
        if let Some(backing_size) = backing_size
            && backing_size < requirements.size
        {
            return Err(VulkanError::Misuse(
                "a dmabuf smaller than its image requires",
            ));
        }
        let index = device
            .memory_type(
                requirements.memory_type_bits & fd_properties.memory_type_bits,
                vk::MemoryPropertyFlags::empty(),
            )
            .ok_or(VulkanError::NoMemory("a dmabuf"))?;
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(self.image);
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(owned.as_raw_fd());
        let mut allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index)
            .push_next(&mut import);
        // A dedicated allocation names the whole image, which a disjoint
        // plane is not.
        if aspect.is_none() {
            allocate = allocate.push_next(&mut dedicated);
        }
        // SAFETY: the chain is valid for the call. Vulkan owns the
        // descriptor once the import succeeds, and only then.
        let memory = unsafe { raw.allocate_memory(&allocate, None) }
            .called_on(device, "taking in a dmabuf")?;
        let _ = owned.into_raw_fd();
        Ok(memory)
    }
}

const MAX_RELEASED: usize = 8;

/// Dmabufs let go of, freed once a frame's runs are all submitted, the
/// oldest one a frame. Whoever lets go of a buffer last frees its pages,
/// which on msm takes up to tens of milliseconds: done by the GPU job
/// unmapping the memory, every run after would wait for it. So a freed
/// dmabuf's files stay open until the first run submitted after it ends,
/// the GPU past the unmap then, and are closed on a thread of their own.
#[derive(Default)]
pub(crate) struct Released {
    waiting: Mutex<Vec<Imported>>,
    open: Mutex<Vec<(u64, Vec<OwnedFd>)>>,
    closing: OnceLock<Option<mpsc::Sender<Vec<OwnedFd>>>>,
}

impl Released {
    fn keep(&self, imported: Imported) {
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(imported);
    }

    pub(crate) fn free(&self, timeline: &Timeline) {
        let passed: Vec<Vec<OwnedFd>> = self
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extract_if(.., |(after, _)| timeline.known_reached(*after))
            .map(|(_, files)| files)
            .collect();
        for files in passed {
            self.close(files);
        }
        let freed: Vec<Imported> = {
            let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let count = freed_now(waiting.len());
            waiting.drain(..count).collect()
        };
        let after = timeline.upcoming();
        for mut imported in freed {
            let files = std::mem::take(&mut imported.files);
            drop(imported);
            if !files.is_empty() {
                self.open
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((after, files));
            }
        }
    }

    fn close(&self, files: Vec<OwnedFd>) {
        let closing = self.closing.get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<Vec<OwnedFd>>();
            let spawned = std::thread::Builder::new()
                .name("dmabuf-closer".into())
                .spawn(move || receiver.into_iter().for_each(drop));
            match spawned {
                Ok(_) => Some(sender),
                Err(error) => {
                    tracing::warn!("dmabufs are closed on the thread drawing: {error}");
                    None
                }
            }
        });
        match closing {
            Some(closing) => {
                let _ = closing.send(files);
            }
            None => drop(files),
        }
    }
}

fn freed_now(waiting: usize) -> usize {
    waiting.saturating_sub(MAX_RELEASED).max(1).min(waiting)
}

impl Drop for Imported {
    fn drop(&mut self) {
        if let Some(released) = self.released.take() {
            released.keep(Self {
                device: Arc::clone(&self.device),
                image: std::mem::take(&mut self.image),
                memory: std::mem::take(&mut self.memory),
                views: std::mem::take(&mut self.views),
                format: self.format,
                size: self.size,
                modifier: self.modifier,
                usage: self.usage,
                files: std::mem::take(&mut self.files),
                released: None,
                ycbcr: self.ycbcr,
                conversion: self.conversion.take(),
                fresh: AtomicBool::new(false),
                shared: self.shared.take(),
            });
            return;
        }
        let device = &self.device.device;
        // SAFETY: whoever drops it waited for the GPU to be done with it; a
        // null image is ignored.
        unsafe {
            self.views.destroy(device);
            device.destroy_image(self.image, None);
            for memory in self.memory.drain(..) {
                device.free_memory(memory, None);
            }
        }
    }
}

/// A buffer mapped for the CPU: what the GPU wrote, read back, or what it
/// is to read, written ahead.
pub struct Mapped {
    device: Arc<Device>,
    pub buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *mut u8,
    pub size: usize,
    usage: vk::BufferUsageFlags,
    host: Host,
    coherent: bool,
    pub(crate) spares: Option<Arc<Spares<Self>>>,
}

/// What a flush of memory that is not coherent is widened to: every
/// device's `nonCoherentAtomSize` is a power of two of 256 at most, so
/// divides it.
const ATOM: usize = 256;

/// Which way data goes through a mapped buffer, which decides the memory
/// that suits it best.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// The CPU reads what the GPU wrote: cached memory.
    Reads,
    /// The CPU writes what the GPU reads: memory the GPU reads fastest,
    /// written through.
    Writes,
}

// SAFETY: the pointer is to memory the buffer owns and keeps mapped; it is
// only reached through `&self` to read and `&mut self` to write, as any
// owned bytes would be.
unsafe impl Send for Mapped {}
// SAFETY: as above, shared references only ever read.
unsafe impl Sync for Mapped {}

impl Mapped {
    /// # Errors
    /// When the GPU has no memory the CPU can see.
    pub fn new(
        device: &Arc<Device>,
        size: usize,
        usage: vk::BufferUsageFlags,
        host: Host,
    ) -> Result<Self, VulkanError> {
        device.ensure_alive("making a buffer")?;
        let raw = &device.device;
        let info = vk::BufferCreateInfo::default()
            .size(size as u64)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: the info is valid for the call.
        let buffer =
            unsafe { raw.create_buffer(&info, None) }.called_on(device, "making a buffer")?;
        // SAFETY: the buffer was just made.
        let requirements = unsafe { raw.get_buffer_memory_requirements(buffer) };
        let visible = vk::MemoryPropertyFlags::HOST_VISIBLE;
        let preferred = match host {
            Host::Reads => visible | vk::MemoryPropertyFlags::HOST_CACHED,
            Host::Writes => visible | vk::MemoryPropertyFlags::DEVICE_LOCAL,
        };
        let (memory, flags) = match device.allocate(requirements, preferred, "a buffer") {
            Ok(memory) => (memory, preferred),
            Err(error) if error.is_device_lost() => {
                // SAFETY: the buffer is not used.
                unsafe { raw.destroy_buffer(buffer, None) };
                return Err(error);
            }
            Err(_) => device
                .allocate(requirements, visible, "a buffer")
                .map(|memory| (memory, visible))
                .inspect_err(|_| {
                    // SAFETY: the buffer is not used.
                    unsafe { raw.destroy_buffer(buffer, None) };
                })?,
        };
        let coherent = device
            .memory_type(requirements.memory_type_bits, flags)
            .is_some_and(|index| {
                device
                    .memory_flags(index)
                    .contains(vk::MemoryPropertyFlags::HOST_COHERENT)
            });
        let mut readable = Self {
            device: Arc::clone(device),
            buffer,
            memory,
            mapped: std::ptr::null_mut(),
            size,
            usage,
            host,
            coherent,
            spares: None,
        };
        // SAFETY: the memory was allocated for this buffer, and is mapped
        // whole for as long as it lives.
        unsafe {
            raw.bind_buffer_memory(buffer, memory, 0)
                .called_on(device, "making a buffer")?;
            readable.mapped = raw
                .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .called_on(device, "mapping a buffer")?
                .cast();
        }
        Ok(readable)
    }

    /// What the GPU wrote, once it is done writing.
    pub fn bytes(&self) -> &[u8] {
        if !self.coherent {
            let range = vk::MappedMemoryRange::default()
                .memory(self.memory)
                .size(vk::WHOLE_SIZE);
            // SAFETY: the memory is mapped whole and the GPU is done with
            // it; invalidating makes its writes visible.
            let _ = unsafe {
                self.device
                    .device
                    .invalidate_mapped_memory_ranges(std::slice::from_ref(&range))
            };
        }
        // SAFETY: the memory is mapped whole for as long as it lives.
        unsafe { std::slice::from_raw_parts(self.mapped, self.size) }
    }

    /// Room to write what the GPU is to read, while it is not reading.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: the memory is mapped whole, and borrowed mutably here.
        unsafe { std::slice::from_raw_parts_mut(self.mapped, self.size) }
    }

    /// Makes the bytes `written` visible to the GPU, where the memory is
    /// not coherent. Drivers clean the CPU's caches over all they are
    /// handed, coherent memory too, line by line.
    pub fn flush(&self, written: Range<usize>) {
        if self.coherent || written.is_empty() {
            return;
        }
        let (offset, size) = atoms(written, self.size);
        let range = vk::MappedMemoryRange::default()
            .memory(self.memory)
            .offset(offset)
            .size(size);
        // SAFETY: the memory is mapped whole, and the range lies in it.
        let _ = unsafe {
            self.device
                .device
                .flush_mapped_memory_ranges(std::slice::from_ref(&range))
        };
    }
}

fn atoms(bytes: Range<usize>, size: usize) -> (u64, u64) {
    let start = bytes.start / ATOM * ATOM;
    let end = bytes.end.next_multiple_of(ATOM);
    let length = if end >= size {
        vk::WHOLE_SIZE
    } else {
        (end - start) as u64
    };
    (start as u64, length)
}

impl Mapped {
    pub(crate) fn fits(&self, size: usize, usage: vk::BufferUsageFlags, host: Host) -> bool {
        (self.usage, self.host) == (usage, host) && (size..=size * 2).contains(&self.size)
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        if let Some(spares) = self.spares.take() {
            spares.keep(Self {
                device: Arc::clone(&self.device),
                buffer: std::mem::take(&mut self.buffer),
                memory: std::mem::take(&mut self.memory),
                mapped: std::mem::replace(&mut self.mapped, std::ptr::null_mut()),
                size: self.size,
                usage: self.usage,
                host: self.host,
                coherent: self.coherent,
                spares: None,
            });
            return;
        }
        let device = &self.device.device;
        // SAFETY: the GPU is done with it; unmapped only if it was mapped.
        unsafe {
            if !self.mapped.is_null() {
                device.unmap_memory(self.memory);
            }
            device.destroy_buffer(self.buffer, None);
            device.free_memory(self.memory, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Kept(usize);

    impl Spare for Kept {
        fn bytes(&self) -> usize {
            self.0
        }
    }

    #[test]
    fn a_flush_covers_the_atoms_written_and_runs_to_the_end_past_the_buffer() {
        assert_eq!(atoms(300..700, 4096), (256, 512));
        assert_eq!(atoms(0..1, 4096), (0, 256));
        assert_eq!(atoms(512..768, 4096), (512, 256));
        assert_eq!(atoms(3900..4000, 4000), (3840, vk::WHOLE_SIZE));
        assert_eq!(atoms(3900..4000, 4096), (3840, vk::WHOLE_SIZE));
    }

    #[test]
    fn spares_are_let_go_of_a_while_after_they_were_kept() {
        let spares = Spares::default();
        assert_eq!(spares.until(), None);
        let before = Instant::now();
        spares.keep(Kept(10));
        let until = spares.until().expect("one kept");
        assert!(until >= before + SPARE_FOR);
        spares.let_go(until.checked_sub(Duration::from_millis(1)).unwrap());
        assert!(spares.take(|_| true).is_some());
        spares.keep(Kept(10));
        spares.let_go(until + SPARE_FOR);
        assert_eq!(spares.until(), None);
    }

    #[test]
    fn the_smallest_spare_that_fits_is_taken_and_all_go_when_memory_runs_short() {
        let spares = Spares::default();
        for bytes in [30, 10, 20, 10] {
            spares.keep(Kept(bytes));
        }
        let taken = spares.take(|kept| kept.0 >= 15).expect("one fits");
        assert_eq!(taken.0, 20);
        assert!(spares.take(|kept| kept.0 > 30).is_none());
        spares.let_go_of_all();
        assert_eq!(spares.until(), None);
    }

    #[test]
    fn spares_evict_oldest_entries_first_past_the_byte_cap() {
        let spares = Spares::default();
        spares.keep(Kept(30 << 20));
        spares.keep(Kept(20 << 20));
        spares.keep(Kept(10 << 20));
        spares.keep(Kept(20 << 20));
        assert_eq!(spares.bytes(), 50 << 20);
        assert!(spares.take(|kept| kept.0 == (30 << 20)).is_none());
        assert_eq!(
            spares
                .take(|kept| kept.0 == (10 << 20))
                .expect("10 MiB kept")
                .0,
            10 << 20
        );
        assert_eq!(spares.bytes(), 40 << 20);
    }

    #[test]
    fn a_frame_frees_one_dmabuf_let_go_of_and_the_rest_past_the_most_waiting() {
        assert_eq!(freed_now(0), 0);
        assert_eq!(freed_now(1), 1);
        assert_eq!(freed_now(MAX_RELEASED), 1);
        assert_eq!(freed_now(MAX_RELEASED + 3), 3);
    }
}
