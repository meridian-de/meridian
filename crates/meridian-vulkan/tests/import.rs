//! Dmabufs made with GBM taken in by the GPU through Vulkan: what the CPU
//! wrote reads back, and what the GPU writes reaches the CPU once the sync
//! file handed back to the buffer signals.

use crate::support;
use std::os::fd::AsFd;

use ash::vk;
use gbm::{BufferObject, BufferObjectFlags, Format as GbmFormat, Modifier};
use meridian_vulkan::{
    Access, Affine, Device, Dmabuf, Plane, Priority, Region, Renderer, Texture, format_of,
    import_sync_file, modifiers,
};
use support::gpu;

const SIZE: (u32, u32) = (64, 32);

fn projection((width, height): (u32, u32)) -> Affine {
    [
        [2.0 / width as f32, 0.0],
        [0.0, 2.0 / height as f32],
        [-1.0, -1.0],
    ]
}

fn pattern(x: u32, y: u32) -> [u8; 4] {
    [x as u8 * 3, y as u8 * 7, 0x80, 0xff]
}

fn fill(bo: &mut BufferObject<()>) {
    let (width, height) = SIZE;
    bo.map_mut(0, 0, width, height, |mapped| {
        let stride = mapped.stride() as usize;
        let bytes = mapped.buffer_mut();
        for y in 0..height {
            for x in 0..width {
                let at = y as usize * stride + x as usize * 4;
                bytes[at..at + 4].copy_from_slice(&pattern(x, y));
            }
        }
    })
    .expect("the buffer maps");
}

fn import(renderer: &mut Renderer, bo: &BufferObject<()>, target: bool) -> Texture {
    let count = i32::try_from(bo.plane_count()).expect("a plane count");
    let fds: Vec<_> = (0..count)
        .map(|plane| bo.fd_for_plane(plane).expect("the plane exports"))
        .collect();
    let planes: Vec<Plane<'_>> = fds
        .iter()
        .zip(0..count)
        .map(|(fd, plane)| Plane {
            fd: fd.as_fd(),
            offset: bo.offset(plane),
            stride: bo.stride_for_plane(plane),
        })
        .collect();
    let (width, height) = SIZE;
    let dmabuf = Dmabuf {
        width,
        height,
        fourcc: GbmFormat::Argb8888 as u32,
        modifier: u64::from(bo.modifier()),
        planes: &planes,
        encoding: meridian_vulkan::Encoding::default(),
    };
    renderer
        .import_dmabuf(&dmabuf, false, target)
        .expect("the dmabuf is taken in")
}

fn read_back(renderer: &mut Renderer, texture: &Texture) -> Vec<u8> {
    let (width, height) = SIZE;
    renderer
        .read(
            texture,
            Region {
                x: 0,
                y: 0,
                width,
                height,
            },
        )
        .expect("the copy runs")
        .stored()
        .expect("the copy ends")
        .to_vec()
}

fn expected() -> Vec<u8> {
    let (width, height) = SIZE;
    (0..height)
        .flat_map(|y| (0..width).flat_map(move |x| pattern(x, y)))
        .collect()
}

#[test]
fn a_linear_buffer_reads_back_as_written() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let (width, height) = SIZE;
    let mut bo = gpu
        .gbm
        .create_buffer_object_with_modifiers2::<()>(
            width,
            height,
            GbmFormat::Argb8888,
            [Modifier::Linear].into_iter(),
            BufferObjectFlags::RENDERING,
        )
        .expect("a linear buffer");
    fill(&mut bo);
    let imported = import(&mut renderer, &bo, false);
    assert_eq!(u64::from(bo.modifier()), u64::from(Modifier::Linear));
    assert_eq!(read_back(&mut renderer, &imported), expected());
}

#[test]
fn a_tiled_buffer_reads_back_as_written() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let format = format_of(GbmFormat::Argb8888 as u32).expect("argb8888 is drawn");
    let wanted = vk::FormatFeatureFlags2::SAMPLED_IMAGE | vk::FormatFeatureFlags2::TRANSFER_SRC;
    let tiled: Vec<Modifier> = modifiers(&gpu.vulkan, format.vk)
        .into_iter()
        .filter(|modifier| {
            modifier.drm_format_modifier != u64::from(Modifier::Linear)
                && modifier
                    .drm_format_modifier_tiling_features
                    .contains(wanted)
        })
        .map(|modifier| Modifier::from(modifier.drm_format_modifier))
        .collect();
    assert!(!tiled.is_empty(), "the GPU tiles argb8888 some way");
    let (width, height) = SIZE;
    let mut bo = gpu
        .gbm
        .create_buffer_object_with_modifiers2::<()>(
            width,
            height,
            GbmFormat::Argb8888,
            tiled.into_iter(),
            BufferObjectFlags::RENDERING,
        )
        .expect("a tiled buffer");
    fill(&mut bo);
    let imported = import(&mut renderer, &bo, false);
    assert_ne!(u64::from(bo.modifier()), u64::from(Modifier::Linear));
    assert_eq!(read_back(&mut renderer, &imported), expected());
}

#[test]
fn a_write_reaches_the_cpu_through_the_sync_file() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let (width, height) = SIZE;
    let mut bo = gpu
        .gbm
        .create_buffer_object_with_modifiers2::<()>(
            width,
            height,
            GbmFormat::Argb8888,
            [Modifier::Linear].into_iter(),
            BufferObjectFlags::RENDERING,
        )
        .expect("a linear buffer");
    fill(&mut bo);
    let target = import(&mut renderer, &bo, true);
    let mut frame = renderer.frame(&target, SIZE).expect("a frame");
    frame.solid(
        projection(SIZE),
        &[[0.0, 0.0, width as f32, height as f32]],
        [0.0, 1.0, 0.0, 1.0],
        false,
    );
    let ended = frame.finish().expect("the fill runs");
    let sync_file = ended.sync_file().expect("a GPU hands one out");
    let fd = bo.fd().expect("the buffer exports");
    import_sync_file(fd.as_fd(), sync_file, Access::Write).expect("the fence is attached");

    // Mapping waits for the buffer's fences, the one attached among them.
    let pixels = bo
        .map(0, 0, width, height, |mapped| {
            let stride = mapped.stride() as usize;
            let bytes = mapped.buffer();
            (0..height as usize)
                .flat_map(|y| bytes[y * stride..y * stride + width as usize * 4].to_vec())
                .collect::<Vec<u8>>()
        })
        .expect("the buffer maps");
    ended.wait(None).expect("the fill ends");
    let green: Vec<u8> = std::iter::repeat_n([0x00, 0xff, 0x00, 0xff], (width * height) as usize)
        .flatten()
        .collect();
    assert_eq!(pixels, green);
}

#[test]
fn a_node_with_no_gpu_draws_in_software() {
    let null = rustix::fs::makedev(1, 3);
    let device = Device::open(Some(null), Priority::Normal, false).expect("the software device");
    assert!(!device.dmabufs);
}

#[test]
#[expect(unsafe_code, reason = "tests unsafe import_external_image entry point")]
fn external_image_and_fenced_guard_work_on_shared_device() {
    use meridian_vulkan::Fenced;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct Flag(Arc<AtomicBool>);
    impl Fenced for Flag {
        fn fenced(&self, _sync_file: std::os::fd::BorrowedFd<'_>) -> bool {
            self.0.store(true, Ordering::SeqCst);
            true
        }
    }

    let device = Device::open(None, Priority::Normal, false).expect("device");
    let mut renderer = Renderer::new(&device).expect("a renderer");
    let guard = device.lock_queue();
    drop(guard);

    let fourcc = u32::from_le_bytes(*b"AR24");
    let format = format_of(fourcc).expect("argb8888");
    let owner = Arc::new(42u32);
    // SAFETY: `ext` is only queried for metadata and never submitted to GPU work.
    let ext = unsafe {
        renderer.import_external_image(
            vk::Image::null(),
            vk::ImageView::null(),
            format,
            (16, 16),
            vk::ImageLayout::GENERAL,
            false,
            owner,
        )
    };
    assert_eq!(ext.size(), (16, 16));
    assert!(ext.drawable_from());

    let pixels = vec![0u8; 16 * 16 * 4];
    let target = renderer
        .import_memory(pixels.as_slice(), fourcc, (16, 16), 64, false)
        .expect("target");
    let flag = Arc::new(AtomicBool::new(false));
    let mut frame = renderer.frame(&target, (16, 16)).expect("frame");
    frame.solid(
        [[1.0, 0.0], [0.0, 1.0], [0.0, 0.0]],
        &[[0.0, 0.0, 16.0, 16.0]],
        [1.0, 0.0, 0.0, 1.0],
        false,
    );
    frame.hand_back(Flag(Arc::clone(&flag)));
    let ended = frame.finish().expect("finish");
    renderer.flush().expect("flush");
    ended.wait(None).expect("wait");
    if ended.sync_file().is_some() {
        assert!(
            flag.load(Ordering::SeqCst),
            "hand_back must invoke Fenced::fenced when a sync file is exported"
        );
    }
}
