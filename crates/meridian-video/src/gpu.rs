//! The compositor's GPU through Vulkan: the buffers it copies frames into
//! taken in as images, and the queues that convert and encode them.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    cell::Cell,
    os::fd::{AsRawFd, IntoRawFd, OwnedFd},
    rc::Rc,
    sync::Arc,
};

use ash::{khr, vk};
use meridian_vulkan::{Device, Priority, VulkanError};

#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    #[error("there is no Vulkan: {0}")]
    NoVulkan(String),
    #[error("Vulkan has no device for GPU {0:#x}")]
    NoDevice(u64),
    #[error("{0} failed: {1}")]
    Call(&'static str, vk::Result),
    #[error("the GPU has no memory for {0}")]
    NoMemory(&'static str),
    #[error("the GPU lacks shaderStorageImageExtendedFormats")]
    NoExtendedStorageFormats,
    #[error("the GPU encodes nothing Vulkan Video offers")]
    NoEncoder,
    #[error("the GPU encodes nothing as large as {0:?}")]
    TooLarge((u32, u32)),
    #[error("encoding failed with status {0}")]
    Encode(i32),
    #[error("the GPU decodes nothing Vulkan Video offers")]
    NoDecoder,
    #[error("the stream changed size, which the decoder cannot follow yet")]
    SizeChanged,
    #[error(transparent)]
    Stream(#[from] crate::h265::H265Error),
    #[error(transparent)]
    H264Stream(#[from] crate::h264::H264Error),
}

pub(crate) trait Called<T> {
    fn called(self, what: &'static str) -> Result<T, GpuError>;
}

impl<T> Called<T> for Result<T, vk::Result> {
    fn called(self, what: &'static str) -> Result<T, GpuError> {
        self.map_err(|error| GpuError::Call(what, error))
    }
}

/// The codecs the GPU encodes, with the queue family that does.
pub struct Encoding {
    pub family: u32,
    pub queue: vk::Queue,
    pub h265: bool,
    pub h264: bool,
    pub video_instance: khr::video_queue::Instance,
    pub video: khr::video_queue::Device,
    pub encode: khr::video_encode_queue::Device,
    /// Whether it takes maps of how finely each block is quantized.
    pub delta_maps: bool,
}

/// The codecs the GPU decodes, with the queue family that does.
pub struct Decoding {
    pub family: u32,
    pub queue: vk::Queue,
    pub h265: bool,
    pub h264: bool,
    pub video_instance: khr::video_queue::Instance,
    pub video: khr::video_queue::Device,
    pub decode: khr::video_decode_queue::Device,
}

pub struct Gpu {
    pub shared: Arc<Device>,
    pub instance: ash::Instance,
    pub physical: vk::PhysicalDevice,
    pub device: ash::Device,
    /// Converts frames, and copies them.
    pub family: u32,
    pub queue: vk::Queue,
    pub encoding: Option<Encoding>,
    pub decoding: Option<Decoding>,
    pub(crate) memory_fd: khr::external_memory_fd::Device,
    semaphore_fd: khr::external_semaphore_fd::Device,
}

const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");

impl Gpu {
    /// The GPU numbered `device` as the kernel numbers its nodes.
    ///
    /// # Errors
    /// When there is no Vulkan, or it does not take dmabufs on that GPU.
    pub fn open(device: u64) -> Result<Rc<Self>, GpuError> {
        Self::open_at(device, Priority::Normal)
    }

    /// As [`Self::open`], requesting high global GPU queue priority where the
    /// kernel grants it so capture conversion does not stall behind games.
    ///
    /// # Errors
    /// When there is no Vulkan, or it does not take dmabufs on that GPU.
    pub fn open_high(device: u64) -> Result<Rc<Self>, GpuError> {
        Self::open_at(device, Priority::High)
    }

    fn open_at(device: u64, priority: Priority) -> Result<Rc<Self>, GpuError> {
        let shared = Device::open(Some(device), priority, false).map_err(|error| match error {
            VulkanError::NoVulkan(message) => GpuError::NoVulkan(message),
            VulkanError::NoDevice(node) => GpuError::NoDevice(node),
            VulkanError::Call(what, result) => GpuError::Call(what, result),
            VulkanError::NoMemory(what) => GpuError::NoMemory(what),
            _ => GpuError::NoDevice(device),
        })?;
        if !shared.dmabufs {
            return Err(GpuError::NoDevice(device));
        }
        Self::from_device(shared)
    }

    /// Video queues and memory helpers backed by an existing `meridian_vulkan::Device`.
    ///
    /// # Errors
    /// When `shared` lacks dmabuf support or `shaderStorageImageExtendedFormats`.
    fn from_device(shared: Arc<Device>) -> Result<Rc<Self>, GpuError> {
        if !shared.dmabufs {
            return Err(GpuError::NoDevice(0));
        }
        if !shared.shader_storage_image_extended_formats {
            return Err(GpuError::NoExtendedStorageFormats);
        }
        let encoding = shared.video_encode.map(|enc| Encoding {
            family: enc.queue.family,
            queue: enc.queue.queue,
            h265: enc.h265,
            h264: enc.h264,
            video_instance: khr::video_queue::Instance::new(&shared.entry, &shared.instance),
            video: khr::video_queue::Device::new(&shared.instance, &shared.device),
            encode: khr::video_encode_queue::Device::new(&shared.instance, &shared.device),
            delta_maps: enc.delta_maps,
        });
        let decoding = shared.video_decode.map(|dec| Decoding {
            family: dec.queue.family,
            queue: dec.queue.queue,
            h265: dec.h265,
            h264: dec.h264,
            video_instance: khr::video_queue::Instance::new(&shared.entry, &shared.instance),
            video: khr::video_queue::Device::new(&shared.instance, &shared.device),
            decode: khr::video_decode_queue::Device::new(&shared.instance, &shared.device),
        });
        let instance = shared.instance.clone();
        let physical = shared.physical;
        let device = shared.device.clone();
        let family = shared.graphics.family;
        let queue = shared.graphics.queue;
        let memory_fd = shared.memory_fd.clone();
        let semaphore_fd = shared.semaphore_fd.clone();
        Ok(Rc::new(Self {
            shared,
            instance,
            physical,
            device,
            family,
            queue,
            encoding,
            decoding,
            memory_fd,
            semaphore_fd,
        }))
    }

    /// The modifiers of `fourcc` this can sample from a dmabuf of.
    pub fn sampled_modifiers(&self, fourcc: u32) -> Vec<u64> {
        if ![XRGB8888, ARGB8888].contains(&fourcc) {
            return Vec::new();
        }
        let format = vk::Format::B8G8R8A8_UNORM;
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
        let mut properties = vk::FormatProperties2::default().push_next(&mut list);
        // SAFETY: the chain is valid for the call; the first asks the count.
        unsafe {
            self.instance.get_physical_device_format_properties2(
                self.physical,
                format,
                &mut properties,
            );
        }
        let mut modifiers = vec![
            vk::DrmFormatModifierPropertiesEXT::default();
            list.drm_format_modifier_count as usize
        ];
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
            .drm_format_modifier_properties(&mut modifiers);
        let mut properties = vk::FormatProperties2::default().push_next(&mut list);
        // SAFETY: as above, with room for every modifier.
        unsafe {
            self.instance.get_physical_device_format_properties2(
                self.physical,
                format,
                &mut properties,
            );
        }
        modifiers
            .iter()
            .filter(|modifier| {
                modifier
                    .drm_format_modifier_tiling_features
                    .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE)
                    && self.imports(format, modifier.drm_format_modifier)
            })
            .map(|modifier| modifier.drm_format_modifier)
            .collect()
    }

    fn imports(&self, format: vk::Format, modifier: u64) -> bool {
        let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
            .drm_format_modifier(modifier)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(format)
            .ty(vk::ImageType::TYPE_2D)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .push_next(&mut drm)
            .push_next(&mut external);
        let mut external_properties = vk::ExternalImageFormatProperties::default();
        let mut properties =
            vk::ImageFormatProperties2::default().push_next(&mut external_properties);
        // SAFETY: the chains are valid for the call.
        let supported = unsafe {
            self.instance.get_physical_device_image_format_properties2(
                self.physical,
                &info,
                &mut properties,
            )
        };
        supported.is_ok()
            && external_properties
                .external_memory_properties
                .external_memory_features
                .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
    }

    pub fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
        self.shared.memory_type(bits, flags)
    }

    /// Memory for `requirements`, with these properties.
    ///
    /// # Errors
    /// When there is no such memory, or not enough of it.
    pub fn allocate(
        &self,
        requirements: vk::MemoryRequirements,
        flags: vk::MemoryPropertyFlags,
        what: &'static str,
    ) -> Result<vk::DeviceMemory, GpuError> {
        self.shared
            .allocate(requirements, flags, what)
            .map_err(|error| match error {
                VulkanError::Call(name, result) => GpuError::Call(name, result),
                VulkanError::NoMemory(name) => GpuError::NoMemory(name),
                _ => GpuError::NoMemory(what),
            })
    }
}

/// An image of the GPU's own, with its memory and a view of it all.
pub struct Image {
    gpu: Rc<Gpu>,
    pub image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
}

impl Image {
    /// A plain 2D image.
    ///
    /// # Errors
    /// When the GPU cannot make it.
    pub fn new(
        gpu: &Rc<Gpu>,
        format: vk::Format,
        (width, height): (u32, u32),
        usage: vk::ImageUsageFlags,
        what: &'static str,
    ) -> Result<Self, GpuError> {
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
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
        // SAFETY: `info` describes a valid 2D image with `format` matching `view_format`.
        unsafe {
            Self::made(
                gpu,
                &info,
                format,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
                what,
            )
        }
    }

    /// An image as `info` describes it, in memory of its own.
    ///
    /// # Safety
    /// `info` and every struct reachable through its `p_next` chain must be
    /// valid for `vkCreateImage` on `gpu.device`, and `view_format` must be
    /// compatible with `info.format` for a 2D color image view.
    ///
    /// # Errors
    /// When the GPU cannot make it.
    pub unsafe fn made(
        gpu: &Rc<Gpu>,
        info: &vk::ImageCreateInfo<'_>,
        view_format: vk::Format,
        flags: vk::MemoryPropertyFlags,
        what: &'static str,
    ) -> Result<Self, GpuError> {
        let device = &gpu.device;
        // SAFETY: the info is valid for the call.
        let image = unsafe { device.create_image(info, None) }.called(what)?;
        // SAFETY: the image was just made.
        let requirements = unsafe { device.get_image_memory_requirements(image) };
        let memory = match gpu.allocate(requirements, flags, what) {
            Ok(memory) => memory,
            Err(error) => {
                // SAFETY: the image is not used.
                unsafe { device.destroy_image(image, None) };
                return Err(error);
            }
        };
        let mut made = Self {
            gpu: Rc::clone(gpu),
            image,
            memory,
            view: vk::ImageView::null(),
        };
        // SAFETY: the memory was allocated for this image.
        unsafe { device.bind_image_memory(image, memory, 0) }.called(what)?;
        made.view = view(device, image, view_format, what)?;
        Ok(made)
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let device = &self.gpu.device;
        // SAFETY: the GPU is done with it before anything holding it drops.
        unsafe {
            device.destroy_image_view(self.view, None);
            device.destroy_image(self.image, None);
            device.free_memory(self.memory, None);
        }
    }
}

fn view(
    device: &ash::Device,
    image: vk::Image,
    format: vk::Format,
    what: &'static str,
) -> Result<vk::ImageView, GpuError> {
    let info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(color_range());
    // SAFETY: the info is valid for the call.
    unsafe { device.create_image_view(&info, None) }.called(what)
}

pub fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1)
}

/// A buffer on the GPU, as the compositor takes it.
pub struct Planes {
    pub fourcc: u32,
    pub modifier: u64,
    pub width: u32,
    pub height: u32,
    /// Each plane's memory, with its offset and stride.
    pub planes: Vec<(OwnedFd, u32, u32)>,
}

/// A dmabuf the compositor copies frames into, as an image to sample.
pub struct Imported(Image);

impl Imported {
    /// # Errors
    /// When Vulkan does not take the buffer.
    pub fn new(gpu: &Rc<Gpu>, planes: &Planes) -> Result<Self, GpuError> {
        let device = &gpu.device;
        let format = vk::Format::B8G8R8A8_UNORM;
        let layouts: Vec<_> = planes
            .planes
            .iter()
            .map(|(_, offset, stride)| vk::SubresourceLayout {
                offset: u64::from(*offset),
                row_pitch: u64::from(*stride),
                ..Default::default()
            })
            .collect();
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(planes.modifier)
            .plane_layouts(&layouts);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: planes.width,
                height: planes.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut explicit)
            .push_next(&mut external);
        // SAFETY: the info and its chain are valid for the call.
        let image =
            unsafe { device.create_image(&info, None) }.called("taking in a frame buffer")?;
        let destroy = |error| {
            // SAFETY: the image is not used.
            unsafe { device.destroy_image(image, None) };
            error
        };
        let (fd, _, _) = planes.planes.first().ok_or_else(|| {
            destroy(GpuError::Call(
                "taking in a frame buffer",
                vk::Result::ERROR_INVALID_EXTERNAL_HANDLE,
            ))
        })?;
        let fd = fd.try_clone().map_err(|_| {
            destroy(GpuError::Call(
                "taking in a frame buffer",
                vk::Result::ERROR_TOO_MANY_OBJECTS,
            ))
        })?;
        let mut fd_properties = vk::MemoryFdPropertiesKHR::default();
        // SAFETY: the descriptor is a dmabuf, open through the call.
        unsafe {
            gpu.memory_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                fd.as_raw_fd(),
                &mut fd_properties,
            )
        }
        .called("taking in a frame buffer")
        .map_err(destroy)?;
        // SAFETY: the image was just made.
        let requirements = unsafe { device.get_image_memory_requirements(image) };
        let index = gpu
            .memory_type(
                requirements.memory_type_bits & fd_properties.memory_type_bits,
                vk::MemoryPropertyFlags::empty(),
            )
            .ok_or_else(|| destroy(GpuError::NoMemory("a frame buffer")))?;
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(fd.as_raw_fd());
        let allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index)
            .push_next(&mut import)
            .push_next(&mut dedicated);
        // SAFETY: the chain is valid for the call. Vulkan owns the
        // descriptor once the import succeeds, and only then.
        let memory = unsafe { device.allocate_memory(&allocate, None) }
            .called("taking in a frame buffer")
            .map_err(destroy)?;
        let _ = fd.into_raw_fd();
        let mut imported = Image {
            gpu: Rc::clone(gpu),
            image,
            memory,
            view: vk::ImageView::null(),
        };
        // SAFETY: the memory was imported for this image.
        unsafe { device.bind_image_memory(image, memory, 0) }.called("taking in a frame buffer")?;
        imported.view = view(device, image, format, "taking in a frame buffer")?;
        Ok(Self(imported))
    }

    pub fn image(&self) -> vk::Image {
        self.0.image
    }

    pub fn view(&self) -> vk::ImageView {
        self.0.view
    }
}

/// A buffer the CPU reads what the GPU wrote into.
pub struct Readable {
    gpu: Rc<Gpu>,
    pub buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *const u8,
    pub size: usize,
}

impl Readable {
    /// # Errors
    /// When the GPU has no such memory.
    pub fn new(gpu: &Rc<Gpu>, size: usize, usage: vk::BufferUsageFlags) -> Result<Self, GpuError> {
        let info = vk::BufferCreateInfo::default()
            .size(size as u64)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: `info` describes a valid exclusive buffer of `size` bytes.
        unsafe { Self::made(gpu, &info) }
    }

    /// A buffer as `info` describes it.
    ///
    /// # Safety
    /// `info` and every struct reachable through its `p_next` chain must be
    /// valid for `vkCreateBuffer` on `gpu.device`.
    ///
    /// # Errors
    /// When the GPU has no such memory.
    pub unsafe fn made(gpu: &Rc<Gpu>, info: &vk::BufferCreateInfo<'_>) -> Result<Self, GpuError> {
        let device = &gpu.device;
        let size = usize::try_from(info.size).unwrap_or(usize::MAX);
        // SAFETY: the info is valid for the call.
        let buffer = unsafe { device.create_buffer(info, None) }.called("making a buffer")?;
        // SAFETY: the buffer was just made.
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        let memory = gpu
            .allocate(
                requirements,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_CACHED,
                "a buffer read back",
            )
            .or_else(|_| {
                gpu.allocate(
                    requirements,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                    "a buffer read back",
                )
            })
            .inspect_err(|_| {
                // SAFETY: the buffer is not used.
                unsafe { device.destroy_buffer(buffer, None) };
            })?;
        let mut readable = Self {
            gpu: Rc::clone(gpu),
            buffer,
            memory,
            mapped: std::ptr::null(),
            size,
        };
        // SAFETY: the memory was allocated for this buffer, and is mapped
        // whole for as long as it lives.
        unsafe {
            device
                .bind_buffer_memory(buffer, memory, 0)
                .called("making a buffer")?;
            readable.mapped = device
                .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .called("mapping a buffer")?
                .cast();
        }
        Ok(readable)
    }

    /// What the GPU wrote, once it is done writing.
    ///
    /// # Safety
    /// All GPU work writing to this buffer must have completed and been
    /// synchronized with host reads before calling, and no GPU work may write
    /// to this buffer while the returned slice is alive.
    pub unsafe fn bytes(&self) -> &[u8] {
        let range = vk::MappedMemoryRange::default()
            .memory(self.memory)
            .size(vk::WHOLE_SIZE);
        // SAFETY: the memory is mapped whole and the GPU is done with it;
        // invalidating makes uncached writes visible.
        unsafe {
            let _ = self
                .gpu
                .device
                .invalidate_mapped_memory_ranges(std::slice::from_ref(&range));
            std::slice::from_raw_parts(self.mapped, self.size)
        }
    }
}

impl Drop for Readable {
    fn drop(&mut self) {
        let device = &self.gpu.device;
        // SAFETY: the GPU is done with it, and the memory is unmapped only
        // if `made` got as far as mapping it.
        unsafe {
            if !self.mapped.is_null() {
                device.unmap_memory(self.memory);
            }
            device.destroy_buffer(self.buffer, None);
            device.free_memory(self.memory, None);
        }
    }
}

/// Commands recorded and run on one queue, waited for before the next.
pub struct Commands {
    gpu: Rc<Gpu>,
    pool: vk::CommandPool,
    pub buffer: vk::CommandBuffer,
    fence: vk::Fence,
    running: Cell<bool>,
}

impl Commands {
    /// # Errors
    /// When the GPU cannot make them.
    pub fn new(gpu: &Rc<Gpu>, family: u32) -> Result<Self, GpuError> {
        let device = &gpu.device;
        let info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        // SAFETY: the infos are valid for the calls; what fails part way is
        // let go of by the device's end.
        unsafe {
            let pool = device
                .create_command_pool(&info, None)
                .called("making a command pool")?;
            let buffer = device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .command_buffer_count(1),
                )
                .called("making a command buffer")?[0];
            let fence = device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .called("making a fence")?;
            Ok(Self {
                gpu: Rc::clone(gpu),
                pool,
                buffer,
                fence,
                running: Cell::new(false),
            })
        }
    }

    /// Starts recording anew.
    ///
    /// # Safety
    /// No prior submission of this command buffer may still be executing on
    /// the GPU (wait for the previous run with [`Self::wait`] first).
    ///
    /// # Errors
    /// When the GPU fails.
    pub unsafe fn begin(&self) -> Result<vk::CommandBuffer, GpuError> {
        let device = &self.gpu.device;
        // SAFETY: the buffer is not running: each run is waited for.
        unsafe {
            device
                .reset_command_buffer(self.buffer, vk::CommandBufferResetFlags::empty())
                .called("resetting commands")?;
            device
                .begin_command_buffer(
                    self.buffer,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .called("recording commands")?;
        }
        Ok(self.buffer)
    }

    /// Runs what was recorded on `queue`, after `wait` and before `signal`.
    ///
    /// # Safety
    /// This command buffer must currently be in the recording state from
    /// [`Self::begin`], `queue` must belong to the same device and queue family
    /// this pool was created for, every semaphore handle in `wait` and `signal`
    /// must be valid on `gpu.device`, and all resources referenced by recorded
    /// commands must remain alive until [`Self::wait`] completes.
    ///
    /// # Errors
    /// When the GPU fails.
    pub unsafe fn run(
        &self,
        queue: vk::Queue,
        wait: &[vk::SemaphoreSubmitInfo<'_>],
        signal: &[vk::SemaphoreSubmitInfo<'_>],
    ) -> Result<(), GpuError> {
        let device = &self.gpu.device;
        let buffers = [vk::CommandBufferSubmitInfo::default().command_buffer(self.buffer)];
        let submit = vk::SubmitInfo2::default()
            .command_buffer_infos(&buffers)
            .wait_semaphore_infos(wait)
            .signal_semaphore_infos(signal);
        // SAFETY: the recording is done and the queue is the family's.
        unsafe {
            device
                .end_command_buffer(self.buffer)
                .called("recording commands")?;
            let _guard = self.gpu.shared.lock_queue_for(queue);
            device
                .queue_submit2(queue, std::slice::from_ref(&submit), self.fence)
                .called("running commands")?;
        }
        self.running.set(true);
        Ok(())
    }

    /// Waits for the last run to end.
    ///
    /// # Errors
    /// When the GPU fails.
    pub fn wait(&self) -> Result<(), GpuError> {
        if !self.running.replace(false) {
            return Ok(());
        }
        let device = &self.gpu.device;
        // SAFETY: the fence is this one's.
        unsafe {
            device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .called("waiting for the GPU")?;
            device
                .reset_fences(&[self.fence])
                .called("waiting for the GPU")
        }
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        let device = &self.gpu.device;
        // SAFETY: what still runs is waited for first; what a hung GPU
        // never finishes stays leaked so GPU memory is never freed while referenced.
        unsafe {
            if self.running.get()
                && device
                    .wait_for_fences(&[self.fence], true, 1_000_000_000)
                    .is_err()
            {
                return;
            }
            device.destroy_fence(self.fence, None);
            device.destroy_command_pool(self.pool, None);
        }
    }
}

/// A semaphore taking on what a sync file waits for, for a run to wait on it
/// on the GPU.
pub struct SyncFile {
    gpu: Rc<Gpu>,
    semaphore: vk::Semaphore,
}

impl SyncFile {
    /// # Errors
    /// When the GPU cannot make it.
    pub fn new(gpu: &Rc<Gpu>) -> Result<Self, GpuError> {
        let info = vk::SemaphoreCreateInfo::default();
        // SAFETY: the info is valid for the call.
        let semaphore =
            unsafe { gpu.device.create_semaphore(&info, None) }.called("making a semaphore")?;
        Ok(Self {
            gpu: Rc::clone(gpu),
            semaphore,
        })
    }

    /// Imports `file` into this semaphore and returns the submit wait info for
    /// the next run. The previous run waiting on it must finish first.
    ///
    /// # Safety
    /// No GPU queue operation may currently be waiting on or signaling this
    /// semaphore, and `file` must be a valid Linux `sync_file` descriptor.
    ///
    /// # Errors
    /// When the GPU does not take the sync file.
    pub unsafe fn take(&self, file: OwnedFd) -> Result<vk::SemaphoreSubmitInfo<'static>, GpuError> {
        let info = vk::ImportSemaphoreFdInfoKHR::default()
            .semaphore(self.semaphore)
            .flags(vk::SemaphoreImportFlags::TEMPORARY)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
            .fd(file.as_raw_fd());
        // SAFETY: the semaphore waits on nothing, and the descriptor is a
        // sync file, which Vulkan owns once the import succeeds.
        unsafe { self.gpu.semaphore_fd.import_semaphore_fd(&info) }
            .called("taking in a sync file")?;
        let _ = file.into_raw_fd();
        Ok(vk::SemaphoreSubmitInfo::default()
            .semaphore(self.semaphore)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS))
    }
}

impl Drop for SyncFile {
    fn drop(&mut self) {
        // SAFETY: nothing waits on it once its owner is dropping it.
        unsafe { self.gpu.device.destroy_semaphore(self.semaphore, None) };
    }
}

/// A semaphore that counts up, which one queue signals and another waits
/// for.
pub struct Timeline {
    gpu: Rc<Gpu>,
    pub semaphore: vk::Semaphore,
}

impl Timeline {
    /// # Errors
    /// When the GPU cannot make it.
    pub fn new(gpu: &Rc<Gpu>) -> Result<Self, GpuError> {
        let mut kind = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(0);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut kind);
        // SAFETY: the info is valid for the call.
        let semaphore =
            unsafe { gpu.device.create_semaphore(&info, None) }.called("making a semaphore")?;
        Ok(Self {
            gpu: Rc::clone(gpu),
            semaphore,
        })
    }

    pub fn at(
        &self,
        value: u64,
        stage: vk::PipelineStageFlags2,
    ) -> vk::SemaphoreSubmitInfo<'static> {
        vk::SemaphoreSubmitInfo::default()
            .semaphore(self.semaphore)
            .value(value)
            .stage_mask(stage)
    }
}

impl Drop for Timeline {
    fn drop(&mut self) {
        // SAFETY: nothing waits on it once its owner is dropping it.
        unsafe { self.gpu.device.destroy_semaphore(self.semaphore, None) };
    }
}
