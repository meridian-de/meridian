//! Scanout buffers of the card taken in by Vulkan on the same GPU, drawn
//! into, read back, and fenced as a commit waits on them.

use std::{fs::File, os::fd::AsFd, os::fd::OwnedFd, path::PathBuf};

use meridian_kms::{Device, Swapchain, drm::control::PlaneType};
use meridian_vulkan::{self as vulkan, Region, Renderer, vk};

const XR24: u32 = u32::from_le_bytes(*b"XR24");

fn node(prefix: &str) -> PathBuf {
    let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
        .expect("/dev/dri")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.starts_with(prefix) && name[prefix.len()..].chars().all(|c| c.is_ascii_digit())
            })
        })
        .collect();
    nodes.sort();
    nodes.into_iter().next().expect("a DRM node")
}

fn opened(path: &PathBuf) -> File {
    File::options()
        .read(true)
        .write(true)
        .open(path)
        .expect("the node opens")
}

#[test]
fn every_buffer_of_a_swapchain_is_drawn_into_and_fenced() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let device = Device::new(OwnedFd::from(opened(&node("card")))).expect("the card");
    let render = opened(&node("renderD"));
    let rdev = rustix::fs::fstat(&render).expect("the node stats").st_rdev;
    let vulkan = vulkan::Device::open(Some(rdev), vulkan::Priority::Normal, true)
        .expect("Vulkan on the render node");
    let mut renderer = Renderer::new(&vulkan).expect("a renderer");

    let objects = device.objects().expect("the card reads");
    let primary = objects
        .planes
        .iter()
        .find(|plane| plane.kind == PlaneType::Primary)
        .expect("a primary plane");
    let drawn = renderer.dmabuf_formats(vk::ImageUsageFlags::COLOR_ATTACHMENT);
    let modifiers: Vec<u64> = primary
        .formats
        .iter()
        .filter(|format| {
            format.fourcc == XR24
                && drawn
                    .iter()
                    .any(|taken| taken.fourcc == XR24 && taken.modifier == format.modifier)
        })
        .map(|format| format.modifier)
        .collect();
    assert!(
        !modifiers.is_empty(),
        "the plane and the GPU share a modifier"
    );
    let size = (256, 128);
    let swapchain = Swapchain::new(&device, size, XR24, Some(&modifiers)).expect("a swapchain");

    for index in 0..swapchain.len() {
        let planes = swapchain.slot(index).planes().expect("exported");
        let borrowed: Vec<vulkan::Plane<'_>> = planes
            .iter()
            .map(|plane| vulkan::Plane {
                fd: plane.fd.as_fd(),
                offset: plane.offset,
                stride: plane.stride,
            })
            .collect();
        let target = renderer
            .import_dmabuf(
                &vulkan::Dmabuf {
                    width: size.0,
                    height: size.1,
                    fourcc: XR24,
                    modifier: swapchain.format().modifier,
                    planes: &borrowed,
                    encoding: vulkan::Encoding::default(),
                },
                false,
                true,
            )
            .expect("taken in to draw into");
        let mut frame = renderer.frame(&target, size).expect("a frame");
        let projection = [
            [2.0 / size.0 as f32, 0.0],
            [0.0, 2.0 / size.1 as f32],
            [-1.0, -1.0],
        ];
        let green = [0.0, 1.0, 0.0, 1.0];
        frame.solid(
            projection,
            &[[0.0, 0.0, size.0 as f32, size.1 as f32]],
            green,
            false,
        );
        let ended = frame.finish().expect("drawn");
        assert!(
            ended.sync_file().is_some(),
            "a fence for the commit to wait on"
        );
        let pixels = renderer
            .read(
                &target,
                Region {
                    x: 0,
                    y: 0,
                    width: size.0,
                    height: size.1,
                },
            )
            .expect("read back")
            .rgba()
            .expect("the copy ends");
        let middle = ((size.1 / 2 * size.0 + size.0 / 2) * 4) as usize;
        assert_eq!(
            &pixels[middle..middle + 4],
            &[0, 255, 0, 255],
            "buffer {index} holds what was drawn"
        );
    }
    drop(renderer);
    assert_eq!(vulkan.validation_errors(), 0, "Vulkan was used right");
}
