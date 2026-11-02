//! The change of quantizer worked out for each block of a converted picture,
//! read back from the GPU.

#![expect(unsafe_code, reason = "the frame is made and written through Vulkan")]

use std::{
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    rc::Rc,
};

use ash::{khr, vk};
use meridian_video::{
    convert::Converter,
    gpu::{Commands, Gpu, Imported, Planes},
    place::{self, Matrix, Range},
    video::DeltaMap,
};
use wayland_client::protocol::wl_output::Transform;

const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
/// Not a whole number of blocks either way, so the last column and row of
/// blocks are partly padding.
const PICTURE: (u32, u32) = (200, 160);
const CODED: (u32, u32) = (256, 192);
const BLOCK: (u32, u32) = (64, 64);
const BLOCKS: (u32, u32) = (4, 3);

fn render_node() -> u64 {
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

struct Frame {
    gpu: Rc<Gpu>,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
}

impl Frame {
    fn new(gpu: &Rc<Gpu>, grey: impl Fn(u32) -> u8) -> (Self, Planes) {
        let (width, height) = PICTURE;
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
            for row in pixels.chunks_exact_mut(stride as usize) {
                for x in 0..width {
                    let value = grey(x);
                    let at = x as usize * 4;
                    row[at..at + 4].copy_from_slice(&[value, value, value, 0xff]);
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

fn deltas_for(map: DeltaMap) -> Vec<i32> {
    let gpu = Gpu::open(render_node()).expect("the GPU opens");
    let (_frame, planes) = Frame::new(&gpu, |x| [0, 32, 16, 255][(x / BLOCK.0) as usize]);
    let imported = Imported::new(&gpu, &planes).expect("the frame imports");
    let mut converter = Converter::new(&gpu, CODED).expect("a converter");
    converter.work_out_deltas(map).expect("the pass is made");
    let place = place::place(Transform::Normal, PICTURE, None, PICTURE)
        .by(Matrix::Bt601)
        .in_range(Range::Limited);
    let commands = Commands::new(&gpu, gpu.family).expect("commands");
    let recording = commands.begin().expect("recording");
    converter
        .record(recording, (imported.image(), imported.view()), &place)
        .expect("the conversion records");
    commands.run(gpu.queue, &[], &[]).expect("the commands run");
    commands.wait().expect("the commands end");
    let bytes = converter.deltas().expect("deltas").bytes();
    let count = (map.blocks.0 * map.blocks.1) as usize;
    match map.bytes {
        1 => bytes[..count]
            .iter()
            .map(|&byte| i32::from(byte.cast_signed()))
            .collect(),
        _ => bytes
            .chunks_exact(4)
            .take(count)
            .map(|word| i32::from_ne_bytes(word.try_into().expect("a word")))
            .collect(),
    }
}

#[test]
fn blocks_are_quantized_finer_the_darker_they_are() {
    let deltas = deltas_for(DeltaMap {
        blocks: BLOCKS,
        block: BLOCK,
        bytes: 4,
        range: (-51, 51),
    });
    // White past the picture's edge stays as it is: the padding beside it
    // is black but counts for nothing, and the last row is as the others.
    assert_eq!(deltas, [-4, -2, -3, 0].repeat(3));
}

#[test]
fn deltas_keep_to_the_range_and_size_the_encoder_takes() {
    let deltas = deltas_for(DeltaMap {
        blocks: BLOCKS,
        block: BLOCK,
        bytes: 1,
        range: (-3, 3),
    });
    assert_eq!(deltas, [-3, -2, -3, 0].repeat(3));
}
