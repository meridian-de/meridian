//! The GPU a DRM node names, opened with what Meridian needs of it, or
//! Vulkan's software device where there is none.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    ffi::{CStr, c_char, c_void},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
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

pub struct Device {
    // Holds the loader loaded for as long as anything made through it: the
    // instance and device are destroyed through its function pointers.
    _entry: ash::Entry,
    pub instance: ash::Instance,
    pub physical: vk::PhysicalDevice,
    pub device: ash::Device,
    /// Draws, computes and copies.
    pub graphics: Queue,
    /// Whether the queues were made at high priority, ahead of apps.
    pub prioritized: bool,
    /// Whether it takes in and draws into dmabufs: a GPU does, the
    /// software device does not.
    pub dmabufs: bool,
    /// Whether it reads YUV images through a conversion.
    pub ycbcr: bool,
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
    queue_lock: Mutex<()>,
    validation: Option<Validation>,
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
    debug_utils: ext::debug_utils::Instance,
    messenger: vk::DebugUtilsMessengerEXT,
    // Boxed so the callback's pointer to it stays put.
    errors: Box<AtomicUsize>,
}

unsafe extern "system" fn validated(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    errors: *mut c_void,
) -> vk::Bool32 {
    // SAFETY: the layer hands a valid message for the call, and the counter
    // the messenger was made with, which outlives it.
    let (message, errors) = unsafe {
        (
            (*data).message_as_c_str().unwrap_or_default(),
            &*errors.cast::<AtomicUsize>(),
        )
    };
    let message = message.to_string_lossy();
    if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        errors.fetch_add(1, Ordering::Relaxed);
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
        let errors = Box::new(AtomicUsize::new(0));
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
        let mut messenger = messenger_info(&errors);
        let mut info = vk::InstanceCreateInfo::default().application_info(&application);
        if validate {
            info = info
                .enabled_layer_names(&layers)
                .enabled_extension_names(&extensions)
                .push_next(&mut layer_settings)
                .push_next(&mut messenger);
        }
        // SAFETY: the create info and its chain live through the call.
        let instance = unsafe { entry.create_instance(&info, None) }
            .map_err(|error| VulkanError::NoVulkan(error.to_string()))?;
        let validation = validate
            .then(|| {
                let debug_utils = ext::debug_utils::Instance::new(&entry, &instance);
                // SAFETY: the info is valid for the call; the counter it
                // points to is kept with the messenger.
                unsafe { debug_utils.create_debug_utils_messenger(&messenger_info(&errors), None) }
                    .ok()
                    .map(|messenger| Validation {
                        debug_utils,
                        messenger,
                        errors,
                    })
            })
            .flatten();
        match Self::on(&instance, node, priority) {
            Ok((physical, device, graphics, prioritized, dmabufs, ycbcr)) => {
                // SAFETY: the device comes from this instance.
                let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
                let memory_fd = khr::external_memory_fd::Device::new(&instance, &device);
                let semaphore_fd = khr::external_semaphore_fd::Device::new(&instance, &device);
                // SAFETY: the device comes from this instance.
                let period = unsafe { instance.get_physical_device_properties(physical) }
                    .limits
                    .timestamp_period;
                // SAFETY: the device comes from this instance.
                let families =
                    unsafe { instance.get_physical_device_queue_family_properties(physical) };
                let timed = families
                    .get(graphics.family as usize)
                    .is_some_and(|family| family.timestamp_valid_bits > 0);
                let render_node = if dmabufs {
                    render_node(&instance, physical)
                } else {
                    None
                };
                Ok(Arc::new(Self {
                    _entry: entry,
                    instance,
                    physical,
                    device,
                    graphics,
                    prioritized,
                    dmabufs,
                    ycbcr,
                    render_node,
                    timestamp_period: (timed && period > 0.0).then_some(period),
                    memory,
                    memory_fd,
                    semaphore_fd,
                    spare_semaphores: Mutex::default(),
                    queue_lock: Mutex::default(),
                    validation,
                }))
            }
            Err(error) => {
                // SAFETY: nothing else was made with it; the entry is still
                // here, so the loader is too.
                unsafe {
                    if let Some(validation) = &validation {
                        validation
                            .debug_utils
                            .destroy_debug_utils_messenger(validation.messenger, None);
                    }
                    instance.destroy_instance(None);
                }
                Err(error)
            }
        }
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

    /// Serializes queue submissions across threads sharing this device.
    pub fn lock_queue(&self) -> MutexGuard<'_, ()> {
        self.queue_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn on(
        instance: &ash::Instance,
        node: Option<u64>,
        priority: Priority,
    ) -> Result<(vk::PhysicalDevice, ash::Device, Queue, bool, bool, bool), VulkanError> {
        // SAFETY: the instance is alive.
        let physicals =
            unsafe { instance.enumerate_physical_devices() }.called("listing the GPUs")?;
        let gpu = node.map(|node| Self::gpu(instance, &physicals, node));
        let (physical, extensions, dmabufs) = match gpu {
            Some(Ok((physical, extensions))) => (physical, extensions, true),
            Some(Err(error)) => {
                let Some((physical, extensions)) = Self::software(instance, &physicals) else {
                    return Err(error);
                };
                tracing::warn!("{error}; drawing in software");
                (physical, extensions, false)
            }
            None => {
                let (physical, extensions) =
                    Self::software(instance, &physicals).ok_or(VulkanError::NoSoftware)?;
                (physical, extensions, false)
            }
        };
        // SAFETY: the device comes from this instance.
        let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
        let family = families
            .iter()
            .position(|family| {
                family
                    .queue_flags
                    .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
            })
            .and_then(|index| u32::try_from(index).ok())
            .ok_or(VulkanError::Missing("a graphics queue"))?;

        let mut names: Vec<*const c_char> = REQUIRED.iter().map(|name| name.as_ptr()).collect();
        if dmabufs {
            names.extend(SHARING.iter().map(|name| name.as_ptr()));
        }
        let ahead = priority == Priority::High && has(&extensions, khr::global_priority::NAME);
        if ahead {
            names.push(khr::global_priority::NAME.as_ptr());
        }
        let ycbcr = {
            let mut vulkan11 = vk::PhysicalDeviceVulkan11Features::default();
            let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut vulkan11);
            // SAFETY: the physical device comes from this instance, and the
            // chain lives through the call.
            unsafe { instance.get_physical_device_features2(physical, &mut features) };
            vulkan11.sampler_ycbcr_conversion == vk::TRUE
        };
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
            let queues = [queue];
            let mut vulkan11 =
                vk::PhysicalDeviceVulkan11Features::default().sampler_ycbcr_conversion(ycbcr);
            let mut vulkan12 =
                vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
            let mut vulkan13 = vk::PhysicalDeviceVulkan13Features::default()
                .synchronization2(true)
                .dynamic_rendering(true);
            let mut features = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut vulkan11)
                .push_next(&mut vulkan12)
                .push_next(&mut vulkan13);
            let info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&names)
                .push_next(&mut features);
            // SAFETY: every name and chained struct lives through the call.
            unsafe { instance.create_device(physical, &info, None) }
        };
        // High priority is the kernel's to grant; without the right to it,
        // the device is made at the normal one.
        let (device, prioritized) = match ahead.then(|| create(true)) {
            Some(Ok(device)) => (device, true),
            Some(Err(vk::Result::ERROR_NOT_PERMITTED_KHR)) | None => {
                (create(false).called("opening the GPU")?, false)
            }
            Some(Err(error)) => return Err(VulkanError::Call("opening the GPU", error)),
        };
        if priority == Priority::High && !prioritized {
            tracing::info!("drawing at the GPU's normal priority");
        }
        // SAFETY: the queue was asked for above.
        let queue = unsafe { device.get_device_queue(family, 0) };
        let queue = Queue { family, queue };
        Ok((physical, device, queue, prioritized, dmabufs, ycbcr))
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
        let index = self
            .memory_type(requirements.memory_type_bits, flags)
            .ok_or(VulkanError::NoMemory(what))?;
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        // SAFETY: the info is valid for the call.
        unsafe { self.device.allocate_memory(&info, None) }.called(what)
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
            if let Some(validation) = &self.validation {
                validation
                    .debug_utils
                    .destroy_debug_utils_messenger(validation.messenger, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}
