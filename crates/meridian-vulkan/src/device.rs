//! The GPU a DRM node names, opened with what Meridian needs of it, or
//! Vulkan's software device where there is none.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    ffi::{CStr, c_char, c_void},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use ash::{ext, khr, vk};

use crate::{Called, VulkanError};

const REQUIRED: [&CStr; 4] = [
    khr::external_memory_fd::NAME,
    khr::external_semaphore_fd::NAME,
    khr::external_fence_fd::NAME,
    khr::push_descriptor::NAME,
];

/// What a GPU needs besides to share buffers with clients and the display
/// as dmabufs, in any modifier. A software device has no modifiers, so a
/// dmabuf's rows could not be told where they lie: it takes none.
const SHARING: [&CStr; 4] = [
    ext::physical_device_drm::NAME,
    ext::external_memory_dma_buf::NAME,
    ext::image_drm_format_modifier::NAME,
    ext::queue_family_foreign::NAME,
];

/// Where a device's work stands against other programs' on the GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// As an app's.
    Normal,
    /// Ahead of apps', where the kernel grants it: the compositor's, whose
    /// frames every app waits for.
    High,
}

/// A queue and the family it is of.
#[derive(Debug, Clone, Copy)]
pub struct Queue {
    pub family: u32,
    pub queue: vk::Queue,
}

/// Vulkan Video encode queue and supported codecs on this device.
#[derive(Debug, Clone, Copy)]
pub struct VideoEncode {
    pub queue: Queue,
    pub h265: bool,
    pub h264: bool,
    /// Whether the device supports `VK_KHR_video_encode_quantization_map`.
    pub delta_maps: bool,
}

/// Vulkan Video decode queue on this device.
#[derive(Debug, Clone, Copy)]
pub struct VideoDecode {
    pub queue: Queue,
    pub h265: bool,
    pub h264: bool,
}

const QUANTIZATION_MAP_EXT: &CStr = c"VK_KHR_video_encode_quantization_map";

#[repr(C)]
struct QuantizationMapFeatures {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    maps: vk::Bool32,
}

impl Default for QuantizationMapFeatures {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_553_009),
            p_next: std::ptr::null_mut(),
            maps: vk::FALSE,
        }
    }
}

// SAFETY: laid out as the Vulkan headers declare it, starting with `sType` and `pNext`.
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for QuantizationMapFeatures {}
// SAFETY: as above.
unsafe impl vk::ExtendsDeviceCreateInfo for QuantizationMapFeatures {}

pub struct Device {
    // Holds the loader loaded for as long as anything made through it: the
    // instance and device are destroyed through its function pointers.
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    pub physical: vk::PhysicalDevice,
    pub device: ash::Device,
    /// Draws, computes and copies.
    pub graphics: Queue,
    /// Encodes video through Vulkan Video when the GPU offers it.
    pub video_encode: Option<VideoEncode>,
    /// Decodes video through Vulkan Video when the GPU offers it.
    pub video_decode: Option<VideoDecode>,
    /// Whether the queues were made at high priority, ahead of apps.
    pub prioritized: bool,
    /// Whether it takes in and draws into dmabufs: a GPU does, the
    /// software device does not.
    pub dmabufs: bool,
    /// Whether it reads YUV images through a conversion.
    pub ycbcr: bool,
    /// Whether storage images support extended formats without a format
    /// qualifier in shaders.
    pub shader_storage_image_extended_formats: bool,
    /// Its render node, as the kernel numbers it (`st_rdev`); none for
    /// the software device.
    pub render_node: Option<u64>,
    /// Nanoseconds a tick of the queue's timestamps lasts; none where it
    /// keeps no time.
    pub timestamp_period: Option<f32>,
    memory: vk::PhysicalDeviceMemoryProperties,
    pub memory_fd: khr::external_memory_fd::Device,
    pub semaphore_fd: khr::external_semaphore_fd::Device,
    pub(crate) spare_semaphores: Mutex<Vec<vk::Semaphore>>,
    queue_locks: Vec<(vk::Queue, Mutex<()>)>,
    lost: AtomicBool,
    validation: Option<Validation>,
}

#[derive(Clone, Copy)]
struct VideoFamilies {
    encode: Option<u32>,
    decode: Option<u32>,
    h265: bool,
    h264: bool,
    decode_h265: bool,
    decode_h264: bool,
}

#[derive(Clone, Copy)]
struct QueriedFeatures {
    ycbcr: bool,
    extended_storage: bool,
    delta_maps: bool,
}

struct Opened {
    physical: vk::PhysicalDevice,
    device: ash::Device,
    graphics: Queue,
    video_encode: Option<VideoEncode>,
    video_decode: Option<VideoDecode>,
    prioritized: bool,
    dmabufs: bool,
    ycbcr: bool,
    shader_storage_image_extended_formats: bool,
}

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

fn render_node(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Option<u64> {
    let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
    // SAFETY: the device comes from this instance, and has the extension.
    unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
    if drm.has_render != vk::TRUE {
        return None;
    }
    Some(rustix::fs::makedev(
        u32::try_from(drm.render_major).ok()?,
        u32::try_from(drm.render_minor).ok()?,
    ))
}

struct Validation {
    messenger: Option<(ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
    // Boxed so the callback's pointer to it stays put through destroy_instance.
    errors: Box<AtomicUsize>,
}

/// # Safety
/// Must only be invoked by the Vulkan debug utils layer with a null or valid
/// `vk::DebugUtilsMessengerCallbackDataEXT` pointer and a `user_data` pointer
/// that is either null or points to a live `AtomicUsize` for the call duration.
unsafe extern "system" fn validated(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    errors: *mut c_void,
) -> vk::Bool32 {
    let message = if data.is_null() {
        std::borrow::Cow::Borrowed("")
    } else {
        // SAFETY: the layer hands a valid callback data pointer for the call.
        unsafe { (*data).message_as_c_str().unwrap_or_default() }.to_string_lossy()
    };
    if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        if !errors.is_null() {
            // SAFETY: `errors` points to `Validation::errors`, which outlives
            // the messenger and `vkDestroyInstance`.
            unsafe { &*errors.cast::<AtomicUsize>() }.fetch_add(1, Ordering::Relaxed);
        }
        // Tests log nowhere, and an error must be seen to be fixed.
        if !tracing::dispatcher::has_been_set() {
            eprintln!("{message}");
        }
        tracing::error!("{message}");
    } else {
        tracing::warn!("{message}");
    }
    vk::FALSE
}

fn messenger_info(errors: &AtomicUsize) -> vk::DebugUtilsMessengerCreateInfoEXT<'static> {
    vk::DebugUtilsMessengerCreateInfoEXT::default()
        .message_severity(
            vk::DebugUtilsMessageSeverityFlagsEXT::ERROR
                | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING,
        )
        .message_type(
            vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
        )
        .pfn_user_callback(Some(validated))
        .user_data(std::ptr::from_ref(errors).cast_mut().cast())
}

fn has(extensions: &[vk::ExtensionProperties], name: &CStr) -> bool {
    extensions
        .iter()
        .any(|extension| extension.extension_name_as_c_str() == Ok(name))
}

fn lacks(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    extensions: &[vk::ExtensionProperties],
    sharing: bool,
) -> Option<VulkanError> {
    // SAFETY: the device comes from this instance.
    let version = unsafe { instance.get_physical_device_properties(physical) }.api_version;
    if version < vk::API_VERSION_1_3 {
        return Some(VulkanError::Missing("Vulkan 1.3"));
    }
    let shared: &[&CStr] = if sharing { &SHARING } else { &[] };
    REQUIRED
        .iter()
        .chain(shared)
        .find(|name| !has(extensions, name))
        .map(|missing| VulkanError::Missing(missing.to_str().unwrap_or("an extension")))
}

impl Device {
    /// The GPU of DRM node `node`, its primary or its render node, as the
    /// kernel numbers them (`st_rdev`); without a node, or without a
    /// Vulkan GPU for it that has what Meridian needs, the software device.
    /// Its work is at `priority` where the kernel grants it, and at the
    /// normal one otherwise. With `validate`, every call is checked by the
    /// validation layer, synchronization too, when it is installed.
    ///
    /// # Errors
    /// When there is no Vulkan, or neither the GPU nor a software device
    /// has what Meridian needs.
    pub fn open(
        node: Option<u64>,
        priority: Priority,
        validate: bool,
    ) -> Result<Arc<Self>, VulkanError> {
        // SAFETY: the entry is kept in the device, so the loader stays
        // loaded until everything made through it is destroyed.
        let entry = unsafe { ash::Entry::load() }
            .map_err(|error| VulkanError::NoVulkan(error.to_string()))?;
        let validate = validate && {
            // SAFETY: the entry is loaded.
            let layers = unsafe { entry.enumerate_instance_layer_properties() }.unwrap_or_default();
            let found = layers
                .iter()
                .any(|layer| layer.layer_name_as_c_str() == Ok(VALIDATION_LAYER));
            if !found {
                tracing::warn!("the Vulkan validation layer is not installed");
            }
            found
        };
        let mut validation = validate.then(|| Validation {
            messenger: None,
            errors: Box::new(AtomicUsize::new(0)),
        });
        let application = vk::ApplicationInfo::default()
            .application_name(c"meridian")
            .api_version(vk::API_VERSION_1_3);
        let layers = [VALIDATION_LAYER.as_ptr()];
        let extensions = [ext::debug_utils::NAME.as_ptr()];
        let on = vk::TRUE;
        let settings = [vk::LayerSettingEXT {
            p_layer_name: VALIDATION_LAYER.as_ptr(),
            p_setting_name: c"validate_sync".as_ptr(),
            ty: vk::LayerSettingTypeEXT::BOOL32,
            value_count: 1,
            p_values: std::ptr::from_ref(&on).cast(),
            ..Default::default()
        }];
        let mut layer_settings = vk::LayerSettingsCreateInfoEXT::default().settings(&settings);
        let mut messenger = validation
            .as_ref()
            .map(|validation| messenger_info(&validation.errors));
        let mut info = vk::InstanceCreateInfo::default().application_info(&application);
        if let Some(messenger) = &mut messenger {
            info = info
                .enabled_layer_names(&layers)
                .enabled_extension_names(&extensions)
                .push_next(&mut layer_settings)
                .push_next(messenger);
        }
        // SAFETY: the create info and its chain live through the call.
        let instance = unsafe { entry.create_instance(&info, None) }
            .map_err(|error| VulkanError::NoVulkan(error.to_string()))?;
        if let Some(validation) = &mut validation {
            let debug_utils = ext::debug_utils::Instance::new(&entry, &instance);
            // SAFETY: the info is valid for the call; `validation.errors` stays
            // alive until after `destroy_instance` finishes.
            if let Ok(messenger) = unsafe {
                debug_utils.create_debug_utils_messenger(&messenger_info(&validation.errors), None)
            } {
                validation.messenger = Some((debug_utils, messenger));
            }
        }
        match Self::on(&instance, node, priority) {
            Ok(opened) => Ok(Self::finish_open(entry, instance, validation, opened)),
            Err(error) => {
                // SAFETY: nothing else was made with it; the entry and
                // `validation.errors` outlive `destroy_instance`.
                unsafe {
                    if let Some(validation) = &validation
                        && let Some((debug_utils, messenger)) = &validation.messenger
                    {
                        debug_utils.destroy_debug_utils_messenger(*messenger, None);
                    }
                    instance.destroy_instance(None);
                }
                Err(error)
            }
        }
    }

    fn finish_open(
        entry: ash::Entry,
        instance: ash::Instance,
        validation: Option<Validation>,
        opened: Opened,
    ) -> Arc<Self> {
        let Opened {
            physical,
            device,
            graphics,
            video_encode,
            video_decode,
            prioritized,
            dmabufs,
            ycbcr,
            shader_storage_image_extended_formats,
        } = opened;
        // SAFETY: the device comes from this instance.
        let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
        let memory_fd = khr::external_memory_fd::Device::new(&instance, &device);
        let semaphore_fd = khr::external_semaphore_fd::Device::new(&instance, &device);
        // SAFETY: the device comes from this instance.
        let period = unsafe { instance.get_physical_device_properties(physical) }
            .limits
            .timestamp_period;
        // SAFETY: the device comes from this instance.
        let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
        let timed = families
            .get(graphics.family as usize)
            .is_some_and(|family| family.timestamp_valid_bits > 0);
        let render_node = if dmabufs {
            render_node(&instance, physical)
        } else {
            None
        };
        let mut queue_locks = vec![(graphics.queue, Mutex::default())];
        for queue in video_encode
            .map(|enc| enc.queue.queue)
            .into_iter()
            .chain(video_decode.map(|dec| dec.queue.queue))
        {
            if !queue_locks.iter().any(|(existing, _)| *existing == queue) {
                queue_locks.push((queue, Mutex::default()));
            }
        }
        Arc::new(Self {
            entry,
            instance,
            physical,
            device,
            graphics,
            video_encode,
            video_decode,
            prioritized,
            dmabufs,
            ycbcr,
            shader_storage_image_extended_formats,
            render_node,
            timestamp_period: (timed && period > 0.0).then_some(period),
            memory,
            memory_fd,
            semaphore_fd,
            spare_semaphores: Mutex::default(),
            queue_locks,
            lost: AtomicBool::new(false),
            validation,
        })
    }

    /// Whether a Vulkan call on this logical device returned `VK_ERROR_DEVICE_LOST`.
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// Marks this logical device as lost so subsequent calls fail fast with
    /// `VK_ERROR_DEVICE_LOST` until a fresh device is opened.
    pub fn mark_lost(&self) {
        self.lost.store(true, Ordering::Release);
    }

    pub(crate) fn ensure_alive(&self, what: &'static str) -> Result<(), VulkanError> {
        if self.is_lost() {
            return Err(VulkanError::Call(what, vk::Result::ERROR_DEVICE_LOST));
        }
        Ok(())
    }

    /// How many errors the validation layer found so far, none when it is
    /// off.
    /// The GPU's name, as its driver gives it.
    pub fn name(&self) -> String {
        // SAFETY: the physical device comes from this instance.
        let properties = unsafe { self.instance.get_physical_device_properties(self.physical) };
        properties
            .device_name_as_c_str()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn validation_errors(&self) -> usize {
        self.validation
            .as_ref()
            .map_or(0, |validation| validation.errors.load(Ordering::Relaxed))
    }

    /// Serializes graphics queue submissions across threads sharing this device.
    pub fn lock_queue(&self) -> MutexGuard<'_, ()> {
        self.queue_locks[0]
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Serializes submissions on `queue`, sharing one lock whenever two
    /// logical queue roles map to the same `vk::Queue` handle.
    pub fn lock_queue_for(&self, queue: vk::Queue) -> Option<MutexGuard<'_, ()>> {
        self.queue_locks
            .iter()
            .find(|(existing, _)| *existing == queue)
            .map(|(_, lock)| lock.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn on(
        instance: &ash::Instance,
        node: Option<u64>,
        priority: Priority,
    ) -> Result<Opened, VulkanError> {
        // SAFETY: the instance is alive.
        let physicals =
            unsafe { instance.enumerate_physical_devices() }.called("listing the GPUs")?;
        let (physical, extensions, dmabufs) = Self::select_physical(instance, &physicals, node)?;
        let families = Self::query_queue_families(instance, physical);
        let family = families
            .iter()
            .position(|(flags, _)| {
                flags.contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
            })
            .and_then(|index| u32::try_from(index).ok())
            .ok_or(VulkanError::Missing("a graphics queue"))?;
        let video = Self::select_video_families(&families, &extensions);
        let features =
            Self::query_features(instance, physical, &extensions, video.encode.is_some());
        let ahead = priority == Priority::High && has(&extensions, khr::global_priority::NAME);
        let names = Self::enabled_extension_names(dmabufs, ahead, video, features.delta_maps);
        let (device, prioritized) = Self::create_logical_device(
            instance, physical, family, video, features, &names, ahead,
        )?;
        if priority == Priority::High && !prioritized {
            tracing::info!("drawing at the GPU's normal priority");
        }
        let graphics = Queue {
            family,
            // SAFETY: the graphics queue was requested at device creation.
            queue: unsafe { device.get_device_queue(family, 0) },
        };
        let video_encode = video.encode.map(|encode_family| VideoEncode {
            queue: Queue {
                family: encode_family,
                // SAFETY: as above.
                queue: unsafe { device.get_device_queue(encode_family, 0) },
            },
            h265: video.h265,
            h264: video.h264,
            delta_maps: features.delta_maps,
        });
        let video_decode = video.decode.map(|decode_family| VideoDecode {
            queue: Queue {
                family: decode_family,
                // SAFETY: as above.
                queue: unsafe { device.get_device_queue(decode_family, 0) },
            },
            h265: video.decode_h265,
            h264: video.decode_h264,
        });
        Ok(Opened {
            physical,
            device,
            graphics,
            video_encode,
            video_decode,
            prioritized,
            dmabufs,
            ycbcr: features.ycbcr,
            shader_storage_image_extended_formats: features.extended_storage,
        })
    }

    fn select_physical(
        instance: &ash::Instance,
        physicals: &[vk::PhysicalDevice],
        node: Option<u64>,
    ) -> Result<(vk::PhysicalDevice, Vec<vk::ExtensionProperties>, bool), VulkanError> {
        match node.map(|node| Self::gpu(instance, physicals, node)) {
            Some(Ok((physical, extensions))) => Ok((physical, extensions, true)),
            Some(Err(error)) => {
                let Some((physical, extensions)) = Self::software(instance, physicals) else {
                    return Err(error);
                };
                tracing::warn!("{error}; drawing in software");
                Ok((physical, extensions, false))
            }
            None => {
                let (physical, extensions) =
                    Self::software(instance, physicals).ok_or(VulkanError::NoSoftware)?;
                Ok((physical, extensions, false))
            }
        }
    }

    fn query_queue_families(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
    ) -> Vec<(vk::QueueFlags, vk::VideoCodecOperationFlagsKHR)> {
        // SAFETY: the device comes from this instance.
        unsafe {
            let count = instance.get_physical_device_queue_family_properties2_len(physical);
            let mut videos = vec![vk::QueueFamilyVideoPropertiesKHR::default(); count];
            let mut props: Vec<_> = videos
                .iter_mut()
                .map(|video| vk::QueueFamilyProperties2::default().push_next(video))
                .collect();
            instance.get_physical_device_queue_family_properties2(physical, &mut props);
            let flags: Vec<_> = props
                .iter()
                .map(|family| family.queue_family_properties.queue_flags)
                .collect();
            drop(props);
            flags
                .into_iter()
                .zip(videos.iter().map(|video| video.video_codec_operations))
                .collect()
        }
    }

    fn select_video_families(
        families: &[(vk::QueueFlags, vk::VideoCodecOperationFlagsKHR)],
        extensions: &[vk::ExtensionProperties],
    ) -> VideoFamilies {
        let video_encode_ext = has(extensions, khr::video_queue::NAME)
            && has(extensions, khr::video_encode_queue::NAME);
        let h265_ext = video_encode_ext && has(extensions, khr::video_encode_h265::NAME);
        let h264_ext = video_encode_ext && has(extensions, khr::video_encode_h264::NAME);
        let encode = families
            .iter()
            .position(|(flags, codecs)| {
                flags.contains(vk::QueueFlags::VIDEO_ENCODE_KHR)
                    && ((h265_ext && codecs.contains(vk::VideoCodecOperationFlagsKHR::ENCODE_H265))
                        || (h264_ext
                            && codecs.contains(vk::VideoCodecOperationFlagsKHR::ENCODE_H264)))
            })
            .and_then(|index| u32::try_from(index).ok());
        let h265 = h265_ext
            && encode.is_some_and(|index| {
                families[index as usize]
                    .1
                    .contains(vk::VideoCodecOperationFlagsKHR::ENCODE_H265)
            });
        let h264 = h264_ext
            && encode.is_some_and(|index| {
                families[index as usize]
                    .1
                    .contains(vk::VideoCodecOperationFlagsKHR::ENCODE_H264)
            });
        let video_decode_ext = has(extensions, khr::video_queue::NAME)
            && has(extensions, khr::video_decode_queue::NAME);
        let decode_h265_ext = video_decode_ext && has(extensions, khr::video_decode_h265::NAME);
        let decode_h264_ext = video_decode_ext && has(extensions, khr::video_decode_h264::NAME);
        let decode = families
            .iter()
            .position(|(flags, codecs)| {
                flags.contains(vk::QueueFlags::VIDEO_DECODE_KHR)
                    && ((decode_h265_ext
                        && codecs.contains(vk::VideoCodecOperationFlagsKHR::DECODE_H265))
                        || (decode_h264_ext
                            && codecs.contains(vk::VideoCodecOperationFlagsKHR::DECODE_H264)))
            })
            .and_then(|index| u32::try_from(index).ok());
        let decode_h265 = decode_h265_ext
            && decode.is_some_and(|index| {
                families[index as usize]
                    .1
                    .contains(vk::VideoCodecOperationFlagsKHR::DECODE_H265)
            });
        let decode_h264 = decode_h264_ext
            && decode.is_some_and(|index| {
                families[index as usize]
                    .1
                    .contains(vk::VideoCodecOperationFlagsKHR::DECODE_H264)
            });
        VideoFamilies {
            encode,
            decode,
            h265,
            h264,
            decode_h265,
            decode_h264,
        }
    }

    fn query_features(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        extensions: &[vk::ExtensionProperties],
        has_encode: bool,
    ) -> QueriedFeatures {
        let mut vulkan11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut map_features = QuantizationMapFeatures::default();
        let check_maps = has_encode && has(extensions, QUANTIZATION_MAP_EXT);
        let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut vulkan11);
        if check_maps {
            features = features.push_next(&mut map_features);
        }
        // SAFETY: the physical device comes from this instance, and the
        // chain lives through the call.
        unsafe { instance.get_physical_device_features2(physical, &mut features) };
        let extended_storage = features.features.shader_storage_image_extended_formats == vk::TRUE;
        QueriedFeatures {
            ycbcr: vulkan11.sampler_ycbcr_conversion == vk::TRUE,
            extended_storage,
            delta_maps: check_maps && map_features.maps == vk::TRUE,
        }
    }

    fn enabled_extension_names(
        dmabufs: bool,
        ahead: bool,
        video: VideoFamilies,
        delta_maps: bool,
    ) -> Vec<*const c_char> {
        let mut names: Vec<*const c_char> = REQUIRED.iter().map(|name| name.as_ptr()).collect();
        if dmabufs {
            names.extend(SHARING.iter().map(|name| name.as_ptr()));
        }
        if ahead {
            names.push(khr::global_priority::NAME.as_ptr());
        }
        if video.encode.is_some() || video.decode.is_some() {
            names.push(khr::video_queue::NAME.as_ptr());
        }
        if video.decode.is_some() {
            names.push(khr::video_decode_queue::NAME.as_ptr());
            if video.decode_h265 {
                names.push(khr::video_decode_h265::NAME.as_ptr());
            }
            if video.decode_h264 {
                names.push(khr::video_decode_h264::NAME.as_ptr());
            }
        }
        if delta_maps {
            names.push(QUANTIZATION_MAP_EXT.as_ptr());
        }
        if video.encode.is_some() {
            names.push(khr::video_encode_queue::NAME.as_ptr());
            if video.h265 {
                names.push(khr::video_encode_h265::NAME.as_ptr());
            }
            if video.h264 {
                names.push(khr::video_encode_h264::NAME.as_ptr());
            }
        }
        names
    }

    fn create_logical_device(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        family: u32,
        video: VideoFamilies,
        queried: QueriedFeatures,
        names: &[*const c_char],
        ahead: bool,
    ) -> Result<(ash::Device, bool), VulkanError> {
        let create = |high: bool| {
            let priorities = [1.0];
            let mut global = vk::DeviceQueueGlobalPriorityCreateInfoKHR::default()
                .global_priority(vk::QueueGlobalPriorityKHR::HIGH);
            let mut queue = vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities);
            if high {
                queue = queue.push_next(&mut global);
            }
            let mut queues = vec![queue];
            if let Some(encode_family) = video.encode.filter(|&index| index != family) {
                queues.push(
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(encode_family)
                        .queue_priorities(&priorities),
                );
            }
            if let Some(decode_family) = video
                .decode
                .filter(|&index| index != family && Some(index) != video.encode)
            {
                queues.push(
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(decode_family)
                        .queue_priorities(&priorities),
                );
            }
            let mut vulkan11 = vk::PhysicalDeviceVulkan11Features::default()
                .sampler_ycbcr_conversion(queried.ycbcr);
            let mut vulkan12 =
                vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
            let mut vulkan13 = vk::PhysicalDeviceVulkan13Features::default()
                .synchronization2(true)
                .dynamic_rendering(true);
            let mut map_features = QuantizationMapFeatures {
                maps: vk::TRUE,
                ..QuantizationMapFeatures::default()
            };
            let mut features = vk::PhysicalDeviceFeatures2::default()
                .features(
                    vk::PhysicalDeviceFeatures::default()
                        .shader_storage_image_extended_formats(queried.extended_storage),
                )
                .push_next(&mut vulkan11)
                .push_next(&mut vulkan12)
                .push_next(&mut vulkan13);
            if queried.delta_maps {
                features = features.push_next(&mut map_features);
            }
            let info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(names)
                .push_next(&mut features);
            // SAFETY: every name and chained struct lives through the call.
            unsafe { instance.create_device(physical, &info, None) }
        };
        // High priority is the kernel's to grant; without the right to it,
        // the device is made at the normal one.
        match ahead.then(|| create(true)) {
            Some(Ok(device)) => Ok((device, true)),
            Some(Err(vk::Result::ERROR_NOT_PERMITTED_KHR)) | None => {
                Ok((create(false).called("opening the GPU")?, false))
            }
            Some(Err(error)) => Err(VulkanError::Call("opening the GPU", error)),
        }
    }

    fn gpu(
        instance: &ash::Instance,
        physicals: &[vk::PhysicalDevice],
        node: u64,
    ) -> Result<(vk::PhysicalDevice, Vec<vk::ExtensionProperties>), VulkanError> {
        let wanted = (
            i64::from(rustix::fs::major(node)),
            i64::from(rustix::fs::minor(node)),
        );
        let (physical, extensions) = physicals
            .iter()
            .find_map(|&physical| {
                // SAFETY: the device comes from this instance.
                let extensions =
                    unsafe { instance.enumerate_device_extension_properties(physical) }.ok()?;
                if !has(&extensions, ext::physical_device_drm::NAME) {
                    return None;
                }
                let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
                let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
                // SAFETY: the chain is valid for the call.
                unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
                let render =
                    drm.has_render == vk::TRUE && (drm.render_major, drm.render_minor) == wanted;
                let primary =
                    drm.has_primary == vk::TRUE && (drm.primary_major, drm.primary_minor) == wanted;
                (render || primary).then_some((physical, extensions))
            })
            .ok_or(VulkanError::NoDevice(node))?;
        lacks(instance, physical, &extensions, true).map_or(Ok((physical, extensions)), Err)
    }

    fn software(
        instance: &ash::Instance,
        physicals: &[vk::PhysicalDevice],
    ) -> Option<(vk::PhysicalDevice, Vec<vk::ExtensionProperties>)> {
        physicals.iter().find_map(|&physical| {
            // SAFETY: the device comes from this instance.
            let properties = unsafe { instance.get_physical_device_properties(physical) };
            if properties.device_type != vk::PhysicalDeviceType::CPU {
                return None;
            }
            // SAFETY: as above.
            let extensions =
                unsafe { instance.enumerate_device_extension_properties(physical) }.ok()?;
            lacks(instance, physical, &extensions, false)
                .is_none()
                .then_some((physical, extensions))
        })
    }

    /// The first memory type of `bits` with all of `flags`.
    pub fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.memory.memory_type_count).find(|&index| {
            bits & (1 << index) != 0
                && self.memory.memory_types[index as usize]
                    .property_flags
                    .contains(flags)
        })
    }

    pub(crate) fn device_local_bytes(&self) -> u64 {
        let count = (self.memory.memory_heap_count as usize).min(self.memory.memory_heaps.len());
        self.memory.memory_heaps[..count]
            .iter()
            .filter(|heap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
            .fold(0u64, |sum, heap| sum.saturating_add(heap.size))
    }

    /// The properties of memory type `index`.
    pub fn memory_flags(&self, index: u32) -> vk::MemoryPropertyFlags {
        self.memory.memory_types[index as usize].property_flags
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
    ) -> Result<vk::DeviceMemory, VulkanError> {
        self.ensure_alive(what)?;
        let index = self
            .memory_type(requirements.memory_type_bits, flags)
            .ok_or(VulkanError::NoMemory(what))?;
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        // SAFETY: the info is valid for the call.
        unsafe { self.device.allocate_memory(&info, None) }.called_on(self, what)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: everything made on the device holds it alive, so it is all
        // gone by now; the entry outlives this, as fields drop after.
        unsafe {
            let _ = self.device.device_wait_idle();
            for semaphore in self
                .spare_semaphores
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .drain(..)
            {
                self.device.destroy_semaphore(semaphore, None);
            }
            self.device.destroy_device(None);
            if let Some(validation) = &self.validation
                && let Some((debug_utils, messenger)) = &validation.messenger
            {
                debug_utils.destroy_debug_utils_messenger(*messenger, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}
