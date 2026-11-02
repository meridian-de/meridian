//! What the GPU tests share: the render node, and frames of known colors in
//! memory the GPU exports, as the compositor hands them over.

#![expect(unsafe_code, reason = "the frame is made and written through Vulkan")]

use std::{
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    rc::Rc,
};

use ash::{khr, vk};
use meridian_video::gpu::{Gpu, Planes};

const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");

pub fn render_node() -> u64 {
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
        .expect("/dev/dri")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
        })
        .collect();
    nodes.sort();
    std::fs::metadata(nodes.first().expect("a render node"))
        .expect("the render node stats")
        .rdev()
}

/// A linear XRGB frame in memory the GPU exports, written by the CPU.
pub struct Frame {
    gpu: Rc<Gpu>,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
}

impl Frame {
    /// A frame `size` large, each pixel's red, green and blue as `colour`
    /// says of it.
    pub fn new(
        gpu: &Rc<Gpu>,
        (width, height): (u32, u32),
        colour: impl Fn(u32, u32) -> [u8; 3],
    ) -> (Self, Planes) {
        let stride = (width * 4).next_multiple_of(256);
        let size = u64::from(stride * height);
        let device = &gpu.device;
        let mut external = vk::ExternalMemoryBufferCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC)
            .push_next(&mut external);
        // SAFETY: the infos are valid for their calls, and the memory is
        // mapped whole while it is written.
        unsafe {
            let buffer = device.create_buffer(&info, None).expect("a buffer");
            let requirements = device.get_buffer_memory_requirements(buffer);
            let index = gpu
                .memory_type(
                    requirements.memory_type_bits,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                )
                .expect("memory the CPU writes");
            let mut export = vk::ExportMemoryAllocateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().buffer(buffer);
            let allocate = vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(index)
                .push_next(&mut export)
                .push_next(&mut dedicated);
            let memory = device.allocate_memory(&allocate, None).expect("memory");
            device
                .bind_buffer_memory(buffer, memory, 0)
                .expect("the memory binds");
            let mapped: *mut u8 = device
                .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .expect("the memory maps")
                .cast();
            let pixels = std::slice::from_raw_parts_mut(mapped, size as usize);
            for (y, row) in (0..).zip(pixels.chunks_exact_mut(stride as usize)) {
                for x in 0..width {
                    let [red, green, blue] = colour(x, y);
                    let at = x as usize * 4;
                    row[at..at + 4].copy_from_slice(&[blue, green, red, 0xff]);
                }
            }
            device.unmap_memory(memory);
            let fd = khr::external_memory_fd::Device::new(&gpu.instance, device)
                .get_memory_fd(
                    &vk::MemoryGetFdInfoKHR::default()
                        .memory(memory)
                        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT),
                )
                .expect("the memory exports");
            let planes = Planes {
                fourcc: XRGB8888,
                modifier: 0,
                width,
                height,
                planes: vec![(OwnedFd::from_raw_fd(fd), 0, stride)],
            };
            let frame = Self {
                gpu: Rc::clone(gpu),
                buffer,
                memory,
            };
            (frame, planes)
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: the GPU is done with it: every run is waited for.
        unsafe {
            self.gpu.device.destroy_buffer(self.buffer, None);
            self.gpu.device.free_memory(self.memory, None);
        }
    }
}
