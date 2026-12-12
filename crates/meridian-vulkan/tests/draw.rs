//! Frames drawn on the GPU and read back: solid quads, textures placed by
//! their matrices, blending, damage, uploads, padded targets, a carried-over GLES shader
//! with a uniform block, and dmabufs drawn from and into, ten-bit YUV among them, whole
//! or plane by plane.

use crate::support;
use std::{
    os::fd::AsFd,
    sync::Arc,
    time::{Duration, Instant},
};

use gbm::{BufferObject, BufferObjectFlags, Format as GbmFormat, Modifier};
use meridian_vulkan::{
    Affine, Device, Dmabuf, DmabufFormat, Encoding, Exported, Filter, Matrix, Params, Plane,
    Priority, Region, Renderer, Shader, Standard, Texture, VulkanError, put, put_mat3,
    set_deadline, signalled_at, vk,
};
use support::{Gpu, gpu};

const ABGR: u32 = u32::from_le_bytes(*b"AB24");
const ARGB: u32 = u32::from_le_bytes(*b"AR24");
const ABGR_HALF: u32 = u32::from_le_bytes(*b"AB4H");
const XBGR: u32 = u32::from_le_bytes(*b"XB24");
const NV12: u32 = u32::from_le_bytes(*b"NV12");
const P010: u32 = u32::from_le_bytes(*b"P010");

fn projection((width, height): (u32, u32)) -> Affine {
    [
        [2.0 / width as f32, 0.0],
        [0.0, 2.0 / height as f32],
        [-1.0, -1.0],
    ]
}

fn coordinates((width, height): (u32, u32)) -> Affine {
    [
        [1.0 / width as f32, 0.0],
        [0.0, 1.0 / height as f32],
        [0.0, 0.0],
    ]
}

fn whole((width, height): (u32, u32)) -> [f32; 4] {
    [0.0, 0.0, width as f32, height as f32]
}

fn region((width, height): (u32, u32)) -> Region {
    Region {
        x: 0,
        y: 0,
        width,
        height,
    }
}

fn read(renderer: &mut Renderer, texture: &Texture) -> Vec<u8> {
    renderer
        .read(texture, region(texture.size()))
        .expect("the texture is read back")
        .rgba()
        .expect("the copy ends")
}

fn pixel(pixels: &[u8], width: u32, (x, y): (u32, u32)) -> [u8; 4] {
    let at = (y * width + x) as usize * 4;
    pixels[at..at + 4].try_into().expect("four bytes")
}

fn pattern(x: u32, y: u32) -> [u8; 4] {
    [x as u8 * 3, y as u8 * 7, 0x80, 0xff]
}

fn pattern_bytes((width, height): (u32, u32)) -> Vec<u8> {
    (0..height)
        .flat_map(|y| (0..width).flat_map(move |x| pattern(x, y)))
        .collect()
}

fn clear(renderer: &mut Renderer, target: &Texture, color: [f32; 4]) {
    let size = target.size();
    let mut frame = renderer.frame(target, size).expect("a frame");
    frame.solid(projection(size), &[whole(size)], color, false);
    frame.finish().expect("the frame is drawn");
}

#[test]
fn a_solid_fill_reads_back() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (40, 24);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &target, [1.0, 0.0, 0.0, 1.0]);
    let pixels = read(&mut renderer, &target);
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&pixel| pixel == [255, 0, 0, 255])
    );
}

#[test]
fn half_floats_read_back_whole() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (6, 4);
    let target = renderer
        .create_texture(ABGR_HALF, size, "test")
        .expect("a target");
    let dark = [0.0123, 0.5, 2.0, 1.0];
    clear(&mut renderer, &target, dark);
    let read = renderer
        .read_halves(&target, region(size))
        .expect("the texture is read back");
    let texels = read.halves().expect("the copy ends");
    assert_eq!(texels.len(), 24);
    for texel in texels {
        for (channel, wanted) in texel.iter().zip(dark) {
            assert!((channel - wanted).abs() <= wanted / 1000.0, "{texel:?}");
        }
    }
    assert!(read.rgba().is_err());
    let bytes = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    assert!(renderer.read_halves(&bytes, region(size)).is_err());
}

#[test]
fn an_image_empty_or_larger_than_the_gpu_makes_is_refused() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    for size in [(0, 24), (40, 0), (1 << 20, 1)] {
        let made = renderer.create_texture(ABGR, size, "test");
        assert!(
            matches!(made, Err(VulkanError::Size(..))),
            "{size:?} made: {:?}",
            made.err()
        );
    }
    let pixels = vec![0; 4 << 20];
    let made = renderer.import_memory(&pixels, ARGB, (1 << 20, 1), 4 << 20, false);
    assert!(matches!(made, Err(VulkanError::Size(..))));
}

#[test]
fn a_texture_made_after_one_alike_was_let_go_draws_as_a_new_one() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (40, 24);
    let first = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &first, [1.0, 0.0, 0.0, 1.0]);
    let _ = read(&mut renderer, &first);
    drop(first);
    let second = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &second, [0.0, 1.0, 0.0, 1.0]);
    let pixels = read(&mut renderer, &second);
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&pixel| pixel == [0, 255, 0, 255])
    );
}

#[test]
fn the_memory_of_textures_gone_is_kept_a_while() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    // 8 and 12 MB, each larger than a block is made for small images.
    let sizes = [(2048, 1024), (2048, 1536)];
    let textures: Vec<Texture> = sizes
        .iter()
        .map(|&size| {
            renderer
                .create_texture(ABGR, size, "test")
                .expect("a texture")
        })
        .collect();
    drop(textures);
    let (_, kept) = renderer.gpu_memory();
    assert!(kept >= 20 << 20, "{kept} kept of both");
    let until = renderer.spares_until().expect("a time to let go of them");
    let before = until.checked_sub(Duration::from_millis(1)).unwrap();
    renderer.let_go_of_spares(before);
    assert_eq!(renderer.gpu_memory().1, kept);
    // The two blocks, each at its own time.
    for _ in 0..2 {
        if let Some(until) = renderer.spares_until() {
            renderer.let_go_of_spares(until);
        }
    }
    assert_eq!(renderer.gpu_memory().1, 0);
}

#[test]
fn a_small_texture_does_not_keep_the_memory_of_a_large_one_gone() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let large = 8 << 20;
    drop(
        renderer
            .create_texture(ABGR, (2048, 1024), "test")
            .expect("a large texture"),
    );
    let _small = renderer
        .create_texture(ABGR, (64, 64), "test")
        .expect("a small texture");
    for _ in 0..2 {
        if let Some(until) = renderer.spares_until() {
            renderer.let_go_of_spares(until);
        }
    }
    let (_, kept) = renderer.gpu_memory();
    assert!(kept < large, "{kept} kept beside the small texture");
}

#[test]
fn the_memory_of_textures_gone_goes_when_memory_runs_short() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    drop(
        renderer
            .create_texture(ABGR, (2048, 1024), "test")
            .expect("a texture"),
    );
    assert!(renderer.gpu_memory().1 > 0);
    renderer.let_go_of_all_spares();
    assert_eq!(renderer.gpu_memory().1, 0);
}

#[test]
fn pixels_growing_a_little_at_each_upload_take_the_staging_kept_of_the_last() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let mut first_until = None;
    for grown in 0..3 {
        let size = (992 + 2 * grown, 692 + 2 * grown);
        let pixels = vec![0xff; size.0 as usize * size.1 as usize * 4];
        let texture = renderer
            .import_memory(&pixels, ABGR, size, size.0 as usize * 4, false)
            .expect("the pixels are taken in");
        let _ = read(&mut renderer, &texture);
        renderer.cleanup();
        first_until = first_until.or(renderer.spares_until());
    }
    // Each upload took the one staging kept and kept it again later.
    assert!(renderer.spares_until() > first_until);
}

#[test]
fn a_readback_takes_the_memory_of_one_that_ended_and_reads_only_its_own_pixels() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let texture = renderer
        .create_texture(ABGR, (40, 24), "test")
        .expect("a target");
    clear(&mut renderer, &texture, [1.0, 0.0, 0.0, 1.0]);
    let _ = read(&mut renderer, &texture);
    renderer.cleanup();
    let (_, kept) = renderer.gpu_memory();
    let smaller = Region {
        x: 0,
        y: 0,
        width: 40,
        height: 20,
    };
    let reading = renderer.read(&texture, smaller).expect("a readback");
    let (_, after) = renderer.gpu_memory();
    assert!(
        kept.saturating_sub(after) >= 40 * 20 * 4,
        "{} of {kept} kept taken",
        kept.saturating_sub(after)
    );
    let pixels = reading.rgba().expect("the pixels");
    assert_eq!(pixels.len(), 40 * 20 * 4);
    assert_eq!(pixel(&pixels, 40, (20, 19)), [255, 0, 0, 255]);
}

#[test]
fn an_upload_after_a_larger_one_ended_writes_only_its_own_pixels() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (40, 24);
    let red: Vec<u8> = std::iter::repeat_n([255, 0, 0, 255], 40 * 24)
        .flatten()
        .collect();
    let first = renderer
        .import_memory(&red, ABGR, size, 40 * 4, false)
        .expect("the pixels are taken in");
    let _ = read(&mut renderer, &first);
    renderer.cleanup();
    let second = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &second, [0.0, 0.0, 1.0, 1.0]);
    let green: Vec<u8> = std::iter::repeat_n([0, 255, 0, 255], 40 * 24)
        .flatten()
        .collect();
    let top = Region {
        x: 0,
        y: 0,
        width: 40,
        height: 14,
    };
    renderer
        .upload(&second, &green, 40 * 4, &[top])
        .expect("the pixels are taken in");
    let pixels = read(&mut renderer, &second);
    assert_eq!(pixel(&pixels, 40, (20, 5)), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, 40, (20, 20)), [0, 0, 255, 255]);
}

#[test]
fn a_sync_file_says_when_it_signalled() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (40, 24);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    let before = std::time::Instant::now();
    clear(&mut renderer, &target, [1.0, 0.0, 0.0, 1.0]);
    let readback = renderer
        .read(&target, region(size))
        .expect("the texture is read back");
    readback.rgba().expect("the copy ends");
    let signalled = signalled_at(readback.sync_file().expect("a sync file")).expect("a time");
    assert!(before <= signalled, "{before:?} {signalled:?}");
    assert!(signalled <= std::time::Instant::now());
}

#[test]
fn a_sync_file_takes_a_deadline_before_and_after_it_signals() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (40, 24);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &target, [0.0, 1.0, 0.0, 1.0]);
    let readback = renderer
        .read(&target, region(size))
        .expect("the texture is read back");
    let sync_file = readback.sync_file().expect("a sync file");
    let soon = std::time::Instant::now() + std::time::Duration::from_millis(5);
    set_deadline(sync_file, soon).expect("a deadline taken while it runs");
    readback.rgba().expect("the copy ends");
    set_deadline(sync_file, soon).expect("a deadline taken once it ended");
}

#[test]
fn the_gpu_says_how_long_a_frame_took_once() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    if gpu.vulkan.timestamp_period.is_none() {
        return;
    }
    let size = (256, 256);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    renderer.take_gpu_time();
    clear(&mut renderer, &target, [0.0, 0.0, 1.0, 1.0]);
    let _ = read(&mut renderer, &target);
    let took = renderer.take_gpu_time().expect("a time");
    assert!(took > std::time::Duration::ZERO, "{took:?}");
    assert!(took < std::time::Duration::from_millis(100), "{took:?}");
    assert_eq!(renderer.take_gpu_time(), Some(std::time::Duration::ZERO));
}

#[test]
fn damage_draws_only_where_it_says() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (40, 24);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &target, [0.0, 0.0, 1.0, 1.0]);
    let mut frame = renderer.frame(&target, size).expect("a frame");
    frame.solid(
        projection(size),
        &[[4.0, 2.0, 10.0, 6.0], [30.0, 20.0, 5.0, 4.0]],
        [0.0, 1.0, 0.0, 1.0],
        false,
    );
    frame.finish().expect("the frame is drawn");
    let pixels = read(&mut renderer, &target);
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    assert_eq!(pixel(&pixels, 40, (4, 2)), green);
    assert_eq!(pixel(&pixels, 40, (13, 7)), green);
    assert_eq!(pixel(&pixels, 40, (14, 7)), blue);
    assert_eq!(pixel(&pixels, 40, (34, 23)), green);
    assert_eq!(pixel(&pixels, 40, (29, 23)), blue);
    assert_eq!(pixel(&pixels, 40, (0, 0)), blue);
}

#[test]
fn blending_is_premultiplied() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (8, 8);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &target, [0.0, 0.0, 1.0, 1.0]);
    let mut frame = renderer.frame(&target, size).expect("a frame");
    // Half-covering red, premultiplied.
    frame.solid(projection(size), &[whole(size)], [0.5, 0.0, 0.0, 0.5], true);
    frame.finish().expect("the frame is drawn");
    let [red, green, blue, alpha] = pixel(&read(&mut renderer, &target), 8, (3, 3));
    assert!(red.abs_diff(128) <= 1, "{red}");
    assert_eq!(green, 0);
    assert!(blue.abs_diff(128) <= 1, "{blue}");
    assert_eq!(alpha, 255);
}

#[test]
fn a_texture_draws_where_its_matrices_put_it() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    renderer.downscale = Filter::Nearest;
    renderer.upscale = Filter::Nearest;
    let size = (32, 16);
    let texture = renderer
        .import_memory(&pattern_bytes(size), ABGR, size, 32 * 4, false)
        .expect("the pixels are taken in");
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    let mut frame = renderer.frame(&target, size).expect("a frame");
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    frame
        .texture(&texture, standard, &[whole(size)], false)
        .expect("the texture is drawn");
    frame.finish().expect("the frame is drawn");
    assert_eq!(read(&mut renderer, &target), pattern_bytes(size));

    // Turned half a turn: the texture's last pixel lands first.
    let mut frame = renderer.frame(&target, size).expect("a frame");
    let turned = Standard {
        tex_matrix: [[-1.0 / 32.0, 0.0], [0.0, -1.0 / 16.0], [1.0, 1.0]],
        ..standard
    };
    frame
        .texture(&texture, turned, &[whole(size)], false)
        .expect("the texture is drawn");
    frame.finish().expect("the frame is drawn");
    let pixels = read(&mut renderer, &target);
    assert_eq!(pixel(&pixels, 32, (0, 0)), pattern(31, 15));
    assert_eq!(pixel(&pixels, 32, (31, 15)), pattern(0, 0));
}

#[test]
fn an_upload_changes_only_its_region() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 8);
    let texture = renderer
        .import_memory(&pattern_bytes(size), ABGR, size, 16 * 4, false)
        .expect("the pixels are taken in");
    let white = vec![0xff; 16 * 8 * 4];
    renderer
        .upload(
            &texture,
            &white,
            16 * 4,
            &[Region {
                x: 2,
                y: 3,
                width: 4,
                height: 2,
            }],
        )
        .expect("the region is uploaded");
    let pixels = read(&mut renderer, &texture);
    assert_eq!(pixel(&pixels, 16, (2, 3)), [0xff; 4]);
    assert_eq!(pixel(&pixels, 16, (5, 4)), [0xff; 4]);
    assert_eq!(pixel(&pixels, 16, (6, 4)), pattern(6, 4));
    assert_eq!(pixel(&pixels, 16, (2, 5)), pattern(2, 5));
}

#[test]
fn pixels_read_on_another_thread_make_a_texture_and_change_its_region() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 8);
    let stager = renderer.stager();
    let whole = std::thread::spawn(move || {
        stager.stage(
            &mut pattern_bytes(size).as_slice(),
            ABGR,
            size,
            16 * 4,
            &[region(size)],
        )
    })
    .join()
    .expect("the thread reads")
    .expect("the pixels are read");
    assert!(whole.whole());
    let texture = renderer
        .import_staged(whole, false)
        .expect("the pixels are taken in");
    let stager = renderer.stager();
    let part = std::thread::spawn(move || {
        let white = vec![0xff; 16 * 8 * 4];
        let area = Region {
            x: 2,
            y: 3,
            width: 4,
            height: 2,
        };
        stager.stage(&mut white.as_slice(), ABGR, size, 16 * 4, &[area])
    })
    .join()
    .expect("the thread reads")
    .expect("the pixels are read");
    assert!(!part.whole());
    assert!(part.fits(&texture));
    renderer
        .upload_staged(&texture, part)
        .expect("the region is uploaded");
    let pixels = read(&mut renderer, &texture);
    assert_eq!(pixel(&pixels, 16, (2, 3)), [0xff; 4]);
    assert_eq!(pixel(&pixels, 16, (5, 4)), [0xff; 4]);
    assert_eq!(pixel(&pixels, 16, (6, 4)), pattern(6, 4));
    assert_eq!(pixel(&pixels, 16, (0, 0)), pattern(0, 0));
}

#[test]
fn pixels_read_for_another_texture_or_in_part_are_refused() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 8);
    let stage = |area: Region| {
        renderer
            .stager()
            .stage(
                &mut pattern_bytes(size).as_slice(),
                ABGR,
                size,
                16 * 4,
                &[area],
            )
            .expect("the pixels are read")
    };
    let part = stage(Region {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
    });
    let whole = stage(region(size));
    assert!(renderer.import_staged(part, false).is_err());
    let smaller = renderer
        .create_texture(ABGR, (8, 8), "test")
        .expect("a texture");
    assert!(!whole.fits(&smaller));
    assert!(renderer.upload_staged(&smaller, whole).is_err());
}

#[test]
fn a_padded_target_is_drawn_into_and_samples_opaque() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (8, 4);
    let padded = renderer
        .create_texture(XBGR, size, "test")
        .expect("a padded target");
    clear(&mut renderer, &padded, [0.0, 0.5, 0.0, 0.5]);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &target, [0.0, 0.0, 0.0, 0.0]);
    let mut frame = renderer.frame(&target, size).expect("a frame");
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    frame
        .texture(&padded, standard, &[whole(size)], false)
        .expect("the padded target is drawn");
    frame.finish().expect("the frame is drawn");
    let [red, green, blue, alpha] = pixel(&read(&mut renderer, &target), 8, (3, 2));
    assert_eq!(
        (red, blue, alpha),
        (0, 0, 255),
        "the padding reads as opaque"
    );
    assert!(green.abs_diff(128) <= 1, "{green}");
}

#[test]
fn a_half_float_target_reads_back_as_bytes() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (8, 4);
    let target = renderer
        .create_texture(ABGR_HALF, size, "test")
        .expect("a target");
    clear(&mut renderer, &target, [1.0, 0.5, 0.0, 1.0]);
    let [red, green, blue, alpha] = pixel(&read(&mut renderer, &target), 8, (1, 1));
    assert_eq!((red, blue, alpha), (255, 0, 255));
    assert!(green.abs_diff(128) <= 1, "{green}");
}

struct Swapped {
    scale: f32,
    tint_color: [f32; 3],
    swap: [[f32; 3]; 3],
    offset: [f32; 2],
}

impl Params for Swapped {
    const SIZE: usize = 96;

    fn write(&self, block: &mut [u8]) {
        put(block, 0, &[self.scale]);
        put(block, 16, &self.tint_color);
        put_mat3(block, 32, &self.swap);
        put(block, 80, &self.offset);
    }
}

const PARAMS: Shader = Shader {
    name: "params",
    spirv: include_bytes!("shaders/params.frag.spv"),
    sampled: true,
    params: 96,
};

#[test]
fn a_carried_over_shader_reads_its_uniforms() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    renderer.register(&PARAMS).expect("the shader is taken");
    let size = (4, 4);
    // Red 0.4 everywhere.
    let red: Vec<u8> = std::iter::repeat_n([102, 0, 0, 255], 16)
        .flatten()
        .collect();
    let texture = renderer
        .import_memory(&red, ABGR, size, 16, false)
        .expect("the pixels are taken in");
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    let mut frame = renderer.frame(&target, size).expect("a frame");
    // Red moved into blue, halved; a little green and red added.
    let params = Swapped {
        scale: 0.5,
        tint_color: [0.0, 0.25, 0.0],
        swap: [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
        offset: [0.5, 0.0],
    };
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    frame
        .effect(
            &PARAMS,
            &params,
            Some(&texture),
            standard,
            &[whole(size)],
            false,
        )
        .expect("the shader draws");
    frame.finish().expect("the frame is drawn");
    let [r, g, b, a] = pixel(&read(&mut renderer, &target), 4, (2, 2));
    assert!(r.abs_diff(128) <= 1, "{r}");
    assert!(g.abs_diff(64) <= 1, "{g}");
    assert!(b.abs_diff(51) <= 1, "{b}");
    assert_eq!(a, 255);
}

#[test]
fn parameters_of_another_shader_are_refused() {
    struct Small;
    impl Params for Small {
        const SIZE: usize = 16;
        fn write(&self, _: &mut [u8]) {}
    }
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    renderer.register(&PARAMS).expect("the shader is taken");
    let size = (4, 4);
    let texture = renderer
        .create_texture(ABGR, size, "test")
        .expect("a texture");
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    let mut frame = renderer.frame(&target, size).expect("a frame");
    assert!(
        frame
            .effect(
                &PARAMS,
                &Small,
                Some(&texture),
                Standard::default(),
                &[whole(size)],
                false
            )
            .is_err()
    );
}

fn linear_bo(gpu: &Gpu, size: (u32, u32)) -> BufferObject<()> {
    gpu.gbm
        .create_buffer_object_with_modifiers2::<()>(
            size.0,
            size.1,
            GbmFormat::Argb8888,
            [Modifier::Linear].into_iter(),
            BufferObjectFlags::RENDERING,
        )
        .expect("a linear buffer")
}

fn import(renderer: &mut Renderer, bo: &BufferObject<()>, target: bool) -> Texture {
    let fd = bo.fd_for_plane(0).expect("the plane exports");
    let planes = [Plane {
        fd: fd.as_fd(),
        offset: bo.offset(0),
        stride: bo.stride_for_plane(0),
    }];
    let dmabuf = Dmabuf {
        width: bo.width(),
        height: bo.height(),
        fourcc: ARGB,
        modifier: u64::from(bo.modifier()),
        planes: &planes,
        encoding: meridian_vulkan::Encoding::default(),
    };
    renderer
        .import_dmabuf(&dmabuf, false, target)
        .expect("the dmabuf is taken in")
}

#[test]
fn a_dmabuf_drawn_into_reaches_its_owner() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 8);
    let bo = linear_bo(&gpu, size);
    let target = import(&mut renderer, &bo, true);
    clear(&mut renderer, &target, [1.0, 0.5, 0.0, 1.0]);
    // Read through Vulkan, and through GBM, which waits for the fence the
    // frame handed the buffer.
    let [r, g, b, a] = pixel(&read(&mut renderer, &target), 16, (5, 5));
    assert_eq!((r, b, a), (255, 0, 255));
    assert!(g.abs_diff(128) <= 1, "{g}");
    let mapped = bo
        .map(0, 0, size.0, size.1, |mapped| {
            let at = 5 * mapped.stride() as usize + 5 * 4;
            mapped.buffer()[at..at + 4].to_vec()
        })
        .expect("the buffer maps");
    // Blue, green, red, alpha in memory.
    assert_eq!((mapped[0], mapped[2], mapped[3]), (0, 255, 255));
    assert!(mapped[1].abs_diff(128) <= 1, "{}", mapped[1]);
}

fn shareable_argb(renderer: &Renderer) -> Vec<u64> {
    renderer
        .dmabuf_formats(vk::ImageUsageFlags::COLOR_ATTACHMENT)
        .into_iter()
        .filter(|format| format.fourcc == ARGB)
        .map(|format| format.modifier)
        .collect()
}

fn middle_taken_in(gpu: &Gpu, exported: &Exported, size: (u32, u32)) -> [u8; 4] {
    let mut reader = Renderer::new(&gpu.vulkan).expect("a second renderer");
    let planes: Vec<Plane> = exported
        .planes
        .iter()
        .map(|&(offset, stride)| Plane {
            fd: exported.file.as_fd(),
            offset,
            stride,
        })
        .collect();
    let dmabuf = Dmabuf {
        width: size.0,
        height: size.1,
        fourcc: ARGB,
        modifier: exported.modifier,
        planes: &planes,
        encoding: Encoding::default(),
    };
    let shown = reader
        .import_dmabuf(&dmabuf, false, false)
        .expect("the dmabuf is taken in");
    pixel(&read(&mut reader, &shown), size.0, (size.0 / 2, size.1 / 2))
}

fn inode(exported: &Exported) -> u64 {
    rustix::fs::fstat(&exported.file)
        .expect("the dmabuf stats")
        .st_ino
}

#[test]
#[expect(unsafe_code, reason = "tests unsafe Renderer::export_dmabuf API")]
fn an_image_made_to_share_is_drawn_into_and_read_through_its_dmabuf() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (40, 24);
    let offered = shareable_argb(&renderer);
    // SAFETY: no texture is reused.
    let (target, exported) = unsafe {
        renderer
            .export_dmabuf(ARGB, size, &offered, None)
            .expect("an image to share")
    };
    assert!(offered.contains(&exported.modifier));
    clear(&mut renderer, &target, [1.0, 0.5, 0.0, 1.0]);

    let [r, g, b, a] = middle_taken_in(&gpu, &exported, size);
    assert_eq!((r, b, a), (255, 0, 255));
    assert!(g.abs_diff(128) <= 1, "{g}");

    // SAFETY: no texture is reused.
    let empty_modifiers = unsafe { renderer.export_dmabuf(ARGB, size, &[], None) };
    assert!(matches!(
        empty_modifiers,
        Err(VulkanError::Unshareable(ARGB))
    ));

    let other_device =
        meridian_vulkan::Device::open(None, meridian_vulkan::Priority::Normal, false)
            .expect("a second device");
    let mut other_renderer = Renderer::new(&other_device).expect("a second renderer");
    // SAFETY: `target` is idle; testing cross-device rejection before any bind.
    let cross_device = unsafe { other_renderer.export_dmabuf(ARGB, size, &offered, Some(&target)) };
    assert!(matches!(cross_device, Err(VulkanError::Misuse(_))));
}

#[expect(unsafe_code, reason = "the driver is asked through raw Vulkan calls")]
fn needs_own_memory(gpu: &Gpu, modifier: u64, (width, height): (u32, u32)) -> bool {
    let vulkan = &gpu.vulkan;
    let format = meridian_vulkan::format_of(ARGB).expect("ARGB is known").vk;
    let modifiers = [modifier];
    let mut list =
        vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(&modifiers);
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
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
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
        .push_next(&mut list)
        .push_next(&mut external);
    // SAFETY: the info and its chain are valid for the call.
    let image = unsafe { vulkan.device.create_image(&info, None) }.expect("an image");
    let mut dedication = vk::MemoryDedicatedRequirements::default();
    let mut asked = vk::MemoryRequirements2::default().push_next(&mut dedication);
    // SAFETY: the image was just made, and is used for nothing else.
    unsafe {
        let info = vk::ImageMemoryRequirementsInfo2::default().image(image);
        vulkan
            .device
            .get_image_memory_requirements2(&info, &mut asked);
        vulkan.device.destroy_image(image, None);
    }
    let required = dedication.requires_dedicated_allocation == vk::TRUE;
    let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
        .push_next(&mut drm)
        .push_next(&mut external);
    let mut shared = vk::ExternalImageFormatProperties::default();
    let mut properties = vk::ImageFormatProperties2::default().push_next(&mut shared);
    // SAFETY: the info and its chain are valid for the call.
    unsafe {
        vulkan
            .instance
            .get_physical_device_image_format_properties2(vulkan.physical, &info, &mut properties)
    }
    .expect("the driver tells the modifier's properties");
    required
        || shared
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::DEDICATED_ONLY)
}

#[test]
#[expect(unsafe_code, reason = "tests unsafe Renderer::export_dmabuf reuse API")]
fn a_smaller_image_to_share_takes_the_memory_of_one_let_go_of() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let offered = shareable_argb(&renderer);
    let large_size = (64, 48);
    // SAFETY: no texture is reused.
    let (large, first) = unsafe {
        renderer
            .export_dmabuf(ARGB, large_size, &offered, None)
            .expect("an image to share")
    };
    let mut frame = renderer.frame(&large, large_size).expect("a frame");
    frame.solid(
        projection(large_size),
        &[whole(large_size)],
        [0.0, 0.0, 1.0, 1.0],
        false,
    );
    frame
        .finish()
        .expect("the frame is drawn")
        .wait(None)
        .expect("large finished");
    let small_size = (56, 40);
    // SAFETY: `large` is idle and not used after this call.
    let (small, second) = unsafe {
        renderer
            .export_dmabuf(ARGB, small_size, &offered, Some(&large))
            .expect("a smaller image to share")
    };
    if needs_own_memory(&gpu, first.modifier, large_size) {
        assert_ne!(inode(&first), inode(&second), "memory of its own");
    } else {
        assert_eq!(inode(&first), inode(&second), "the same dmabuf");
    }
    let mut frame = renderer.frame(&small, small_size).expect("a frame");
    frame.solid(
        projection(small_size),
        &[whole(small_size)],
        [1.0, 0.5, 0.0, 1.0],
        false,
    );
    frame
        .finish()
        .expect("the frame is drawn")
        .wait(None)
        .expect("small finished");
    let [r, g, b, a] = middle_taken_in(&gpu, &second, small_size);
    assert_eq!((r, b, a), (255, 0, 255));
    assert!(g.abs_diff(128) <= 1, "{g}");

    // SAFETY: `small` is idle and not used after this call.
    let (_, third) = unsafe {
        renderer
            .export_dmabuf(ARGB, (256, 192), &offered, Some(&small))
            .expect("a larger image to share")
    };
    assert_ne!(inode(&second), inode(&third), "more memory");
}

#[test]
fn a_frame_into_a_dmabuf_is_submitted_at_once_with_a_sync_file() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 8);
    let own = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    let mut frame = renderer.frame(&own, size).expect("a frame");
    frame.solid(projection(size), &[whole(size)], [1.0; 4], false);
    let ended = frame.finish().expect("the frame is drawn");
    assert!(ended.sync_file().is_none());
    assert!(ended.of(&renderer));
    assert!(!ended.reached().expect("the GPU answers"));
    assert!(ended.wait(None).is_err(), "a frame not yet submitted");
    renderer.flush().expect("the frame is submitted");
    ended.wait(None).expect("the frame ends");
    assert!(ended.reached().expect("the GPU answers"));

    let bo = linear_bo(&gpu, size);
    let shared = import(&mut renderer, &bo, true);
    let mut frame = renderer.frame(&shared, size).expect("a frame");
    frame.solid(projection(size), &[whole(size)], [1.0; 4], false);
    let ended = frame.finish().expect("the frame is drawn");
    let sync_file = ended.sync_file().expect("a sync file");
    assert!(meridian_vulkan::wait_for(sync_file, None).expect("the sync file polls"));
}

#[test]
fn a_dmabuf_draws_as_its_owner_filled_it() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    renderer.downscale = Filter::Nearest;
    renderer.upscale = Filter::Nearest;
    let size = (16, 8);
    let mut bo = linear_bo(&gpu, size);
    bo.map_mut(0, 0, size.0, size.1, |mapped| {
        let stride = mapped.stride() as usize;
        let bytes = mapped.buffer_mut();
        for y in 0..size.1 {
            for x in 0..size.0 {
                let [r, g, b, a] = pattern(x, y);
                let at = y as usize * stride + x as usize * 4;
                bytes[at..at + 4].copy_from_slice(&[b, g, r, a]);
            }
        }
    })
    .expect("the buffer maps");
    let texture = import(&mut renderer, &bo, false);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    let mut frame = renderer.frame(&target, size).expect("a frame");
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    frame
        .texture(&texture, standard, &[whole(size)], false)
        .expect("the texture is drawn");
    frame.finish().expect("the frame is drawn");
    assert_eq!(read(&mut renderer, &target), pattern_bytes(size));
}

fn yuv_bo(
    gpu: &Gpu,
    size: (u32, u32),
    bits: u32,
    samples: impl Fn(u32, u32) -> [u16; 3],
) -> (BufferObject<()>, u32, u32) {
    let wide = if bits > 8 { 2 } else { 1 };
    let mut bo = gpu
        .gbm
        .create_buffer_object_with_modifiers2::<()>(
            size.0 * wide,
            size.1 * 3 / 2,
            GbmFormat::R8,
            [Modifier::Linear].into_iter(),
            BufferObjectFlags::RENDERING,
        )
        .expect("a linear buffer");
    let stride = bo.stride_for_plane(0);
    let chroma_at = stride * size.1;
    bo.map_mut(0, 0, size.0 * wide, size.1 * 3 / 2, |mapped| {
        let bytes = mapped.buffer_mut();
        // More than eight bits sit at the top of sixteen.
        let mut put = |at: u32, sample: u16| {
            let at = at as usize;
            if wide == 2 {
                bytes[at..at + 2].copy_from_slice(&(sample << (16 - bits)).to_le_bytes());
            } else {
                bytes[at] = sample as u8;
            }
        };
        for y in 0..size.1 {
            for x in 0..size.0 {
                put(y * stride + x * wide, samples(x, y)[0]);
            }
        }
        for y in 0..size.1 / 2 {
            for x in 0..size.0 / 2 {
                let [_, cb, cr] = samples(2 * x, 2 * y);
                put(chroma_at + y * stride + x * 2 * wide, cb);
                put(chroma_at + y * stride + x * 2 * wide + wide, cr);
            }
        }
    })
    .expect("the buffer maps");
    (bo, stride, chroma_at)
}

fn yuv_dmabuf_draws_its_colours(gpu: &Gpu, bits: u32, effect: bool) -> bool {
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    renderer.downscale = Filter::Nearest;
    renderer.upscale = Filter::Nearest;
    renderer.register(&PARAMS).expect("the shader is taken");
    let size = (16, 8);
    let colours = [[230, 40, 30], [20, 200, 60], [40, 60, 220], [128, 128, 128]];
    let colour = |x: u32, y: u32| colours[(x / 8 + 2 * (y / 4)) as usize];
    let (most, half) = (
        f32::from((1 << bits) - 1_u16),
        f32::from(1_u16 << (bits - 1)),
    );
    let ycbcr = |[r, g, b]: [u8; 3]| {
        let [r, g, b] = [r, g, b].map(|value| f32::from(value) / 255.0);
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        [
            most * luma,
            half + most * (b - luma) / 1.8556,
            half + most * (r - luma) / 1.5748,
        ]
        .map(|value| value.round() as u16)
    };
    let (bo, row_bytes, chroma_at) = yuv_bo(gpu, size, bits, |x, y| ycbcr(colour(x, y)));
    let fd = bo.fd_for_plane(0).expect("the plane exports");
    let planes = [
        Plane {
            fd: fd.as_fd(),
            offset: 0,
            stride: row_bytes,
        },
        Plane {
            fd: fd.as_fd(),
            offset: chroma_at,
            stride: row_bytes,
        },
    ];
    let dmabuf = Dmabuf {
        width: size.0,
        height: size.1,
        fourcc: if bits > 8 { P010 } else { NV12 },
        modifier: u64::from(Modifier::Linear),
        planes: &planes,
        encoding: Encoding {
            matrix: Matrix::Bt709,
            full_range: true,
        },
    };
    let Ok(texture) = renderer.import_dmabuf(&dmabuf, false, false) else {
        return false;
    };
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    let mut frame = renderer.frame(&target, size).expect("a frame");
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    if effect {
        let unchanged = Swapped {
            scale: 1.0,
            tint_color: [0.0; 3],
            swap: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            offset: [0.0; 2],
        };
        frame.effect(
            &PARAMS,
            &unchanged,
            Some(&texture),
            standard,
            &[whole(size)],
            false,
        )
    } else {
        frame.texture(&texture, standard, &[whole(size)], false)
    }
    .expect("the texture is drawn");
    frame.finish().expect("the frame is drawn");
    let pixels = read(&mut renderer, &target);
    for y in [1, 2, 5, 6] {
        for x in [2, 5, 10, 13] {
            let [r, g, b, _] = pixel(&pixels, size.0, (x, y));
            let sent = colour(x, y);
            for (got, sent) in [r, g, b].into_iter().zip(sent) {
                assert!(
                    got.abs_diff(sent) <= 2,
                    "{bits} bits, effect {effect}: ({x}, {y}) shows {:?} for {sent:?}",
                    [r, g, b]
                );
            }
        }
    }
    true
}

#[test]
fn a_dmabuf_of_ten_bit_yuv_draws_as_the_colours_it_holds() {
    if !yuv_dmabuf_draws_its_colours(&gpu(), 10, false) {
        eprintln!("skipped: the GPU takes no linear P010");
    }
}

#[test]
fn yuv_a_gpu_reads_no_image_of_is_drawn_from_its_planes() {
    let mut gpu = gpu();
    Arc::get_mut(&mut gpu.vulkan)
        .expect("nothing else holds the device")
        .ycbcr = false;
    let offered = Renderer::new(&gpu.vulkan)
        .expect("a renderer")
        .dmabuf_formats(vk::ImageUsageFlags::SAMPLED);
    for fourcc in [NV12, P010] {
        assert!(
            offered.contains(&DmabufFormat {
                fourcc,
                modifier: u64::from(Modifier::Linear),
                planes: 2,
            }),
            "{offered:?}"
        );
    }
    for bits in [8, 10] {
        for effect in [false, true] {
            assert!(yuv_dmabuf_draws_its_colours(&gpu, bits, effect));
        }
    }
}

fn open_on(bo: &BufferObject<()>) -> usize {
    use std::os::unix::fs::MetadataExt;
    let of = |metadata: std::fs::Metadata| (metadata.dev(), metadata.ino());
    let fd = bo.fd_for_plane(0).expect("the plane exports");
    let buffer = of(std::fs::File::from(fd)
        .metadata()
        .expect("the dmabuf stats"));
    std::fs::read_dir("/proc/self/fd")
        .expect("the open files list")
        .filter_map(|entry| std::fs::metadata(entry.ok()?.path()).ok())
        .filter(|metadata| of(metadata.clone()) == buffer)
        .count()
}

#[test]
fn a_dmabuf_let_go_of_is_closed_once_a_run_after_its_memory_was_freed_ends() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 8);
    let bo = linear_bo(&gpu, size);
    let texture = import(&mut renderer, &bo, false);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    let mut frame = renderer.frame(&target, size).expect("a frame");
    frame
        .texture(&texture, standard, &[whole(size)], false)
        .expect("the texture is drawn");
    let ended = frame.finish().expect("the frame is drawn");
    renderer.flush().expect("the frame is submitted");
    ended.wait(None).expect("the frame ends");
    renderer.cleanup();
    assert_eq!(open_on(&bo), 1);

    drop(texture);
    renderer.flush().expect("the memory is freed");
    assert_eq!(open_on(&bo), 1, "closed before a run after the free ended");

    clear(&mut renderer, &target, [1.0; 4]);
    let _ = read(&mut renderer, &target);
    renderer.cleanup();
    renderer.flush().expect("nothing to submit");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while open_on(&bo) > 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the dmabuf stays open"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_lost_device_stops_accepting_work_and_drops_cleanly() {
    let device = Device::open(None, Priority::Normal, true).expect("a software Vulkan device");
    let weak = std::sync::Arc::downgrade(&device);
    let mut renderer = Renderer::new(&device).expect("a renderer");
    let size = (16, 16);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &target, [0.25, 0.5, 0.75, 1.0]);
    renderer.flush().expect("submitted");

    device.mark_lost();
    assert!(renderer.device_lost());
    assert!(!renderer.running());
    assert!(
        renderer
            .create_texture(ABGR, size, "after loss")
            .is_err_and(|error| error.is_device_lost())
    );
    assert!(
        renderer
            .frame(&target, size)
            .is_err_and(|error| error.is_device_lost())
    );
    assert!(renderer.flush().is_err_and(|error| error.is_device_lost()));

    drop(target);
    drop(renderer);
    drop(device);
    assert!(
        weak.upgrade().is_none(),
        "a lost device must not leak Arc<Device> on drop"
    );
}

#[test]
fn textures_and_staged_buffers_from_another_device_are_refused() {
    let device_a = Device::open(None, Priority::Normal, true).expect("device A");
    let device_b = Device::open(None, Priority::Normal, true).expect("device B");
    let mut renderer_a = Renderer::new(&device_a).expect("renderer A");
    let mut renderer_b = Renderer::new(&device_b).expect("renderer B");
    let size = (8, 8);
    let tex_a = renderer_a
        .create_texture(ABGR, size, "on A")
        .expect("tex A");
    let tex_b = renderer_b
        .create_texture(ABGR, size, "on B")
        .expect("tex B");

    assert!(tex_a.on(renderer_a.device()));
    assert!(!tex_a.on(renderer_b.device()));
    assert!(matches!(
        renderer_b.frame(&tex_a, size),
        Err(VulkanError::Misuse(_))
    ));
    assert!(matches!(
        renderer_b.read(&tex_a, region(size)),
        Err(VulkanError::Misuse(_))
    ));
    let mut frame = renderer_b.frame(&tex_b, size).expect("frame on B");
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    assert!(matches!(
        frame.texture(&tex_a, standard, &[whole(size)], false),
        Err(VulkanError::Misuse(_))
    ));
    drop(frame);

    let pixels = vec![0u8; 8 * 8 * 4];
    let staged_a = renderer_a
        .stager()
        .stage(&mut pixels.as_slice(), ABGR, size, 8 * 4, &[region(size)])
        .expect("staged on A");
    assert!(matches!(
        renderer_b.upload_staged(&tex_b, staged_a),
        Err(VulkanError::Misuse(_))
    ));
}

#[test]
fn a_failed_shader_lookup_leaves_the_target_usable() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 16);
    let target = renderer
        .create_texture(ABGR, size, "test")
        .expect("a target");
    clear(&mut renderer, &target, [0.0, 0.0, 1.0, 1.0]);

    let source = renderer
        .create_texture(ABGR, size, "source")
        .expect("a source");
    clear(&mut renderer, &source, [1.0, 0.0, 0.0, 1.0]);

    let mut frame = renderer.frame(&target, size).expect("a frame");
    let params = Swapped {
        scale: 1.0,
        tint_color: [0.0; 3],
        swap: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        offset: [0.0, 0.0],
    };
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    frame
        .effect(
            &PARAMS,
            &params,
            Some(&source),
            standard,
            &[whole(size)],
            false,
        )
        .expect("draw queued");
    assert!(matches!(
        frame.finish(),
        Err(VulkanError::UnknownShader("params"))
    ));

    clear(&mut renderer, &target, [0.0, 1.0, 0.0, 1.0]);
    let pixels = read(&mut renderer, &target);
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&pixel| pixel == [0, 255, 0, 255])
    );
}

#[test]
fn a_dmabuf_with_zero_dimensions_or_undersized_bo_is_refused() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let bo = linear_bo(&gpu, (4, 4));
    let fd = bo.fd_for_plane(0).expect("plane fd");
    let plane = [Plane {
        fd: fd.as_fd(),
        offset: 0,
        stride: 16,
    }];
    let zero = Dmabuf {
        width: 0,
        height: 4,
        fourcc: ARGB,
        modifier: u64::from(Modifier::Linear),
        planes: &plane,
        encoding: meridian_vulkan::Encoding::default(),
    };
    assert!(matches!(
        renderer.import_dmabuf(&zero, false, false),
        Err(VulkanError::Size(0, 4))
    ));

    let oversized_plane = [Plane {
        fd: fd.as_fd(),
        offset: 0,
        stride: 1024 * 4,
    }];
    let oversized = Dmabuf {
        width: 1024,
        height: 1024,
        fourcc: ARGB,
        modifier: u64::from(Modifier::Linear),
        planes: &oversized_plane,
        encoding: meridian_vulkan::Encoding::default(),
    };
    assert!(
        renderer.import_dmabuf(&oversized, false, false).is_err(),
        "an undersized dmabuf BO must be rejected before GPU access"
    );
}

#[test]
fn record_batches_shared_dmabuf_reads_with_the_next_finish() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 8);
    let source_bo = linear_bo(&gpu, size);
    let source = import(&mut renderer, &source_bo, true);
    let mut frame = renderer.frame(&source, size).expect("a frame");
    frame.solid(
        projection(size),
        &[whole(size)],
        [1.0, 0.5, 0.0, 1.0],
        false,
    );
    let before = frame.finish().expect("source submitted").ticket();

    let offscreen = renderer
        .create_texture(ABGR, size, "offscreen")
        .expect("an offscreen texture");
    let target_bo = linear_bo(&gpu, size);
    let target = import(&mut renderer, &target_bo, true);
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };

    // Offscreen pass reading a shared dmabuf stays batched in the open run.
    let mut pass = renderer.frame(&offscreen, size).expect("offscreen frame");
    pass.texture(&source, standard, &[whole(size)], false)
        .expect("offscreen draw");
    pass.record().expect("offscreen recorded");

    // Final pass reads both the offscreen result and the same shared dmabuf.
    let mut final_pass = renderer.frame(&target, size).expect("target frame");
    final_pass
        .texture(&offscreen, standard, &[whole(size)], false)
        .expect("target draw from offscreen");
    final_pass
        .texture(&source, standard, &[[0.0, 0.0, 8.0, 8.0]], false)
        .expect("target draw from shared source");
    let ended = final_pass.finish().expect("batched run submitted");

    assert_eq!(
        ended.ticket(),
        before + 1,
        "record() must keep shared dmabuf reads in the same GPU submission as the following finish()"
    );
    let pixels = read(&mut renderer, &target);
    for point in [(2, 2), (12, 4)] {
        let [r, g, b, a] = pixel(&pixels, 16, point);
        assert_eq!((r, b, a), (255, 0, 255), "at {point:?}");
        assert!(g.abs_diff(128) <= 1, "at {point:?}: {g}");
    }
}

#[test]
fn ycbcr_texture_outliving_renderer_destroys_cleanly() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (16, 8);
    let (bo, stride, chroma_at) = yuv_bo(&gpu, size, 8, |_, _| [128, 128, 128]);
    let fd = bo.fd_for_plane(0).expect("the plane exports");
    let planes = [
        Plane {
            fd: fd.as_fd(),
            offset: 0,
            stride,
        },
        Plane {
            fd: fd.as_fd(),
            offset: chroma_at,
            stride,
        },
    ];
    let dmabuf = Dmabuf {
        width: size.0,
        height: size.1,
        fourcc: NV12,
        modifier: u64::from(Modifier::Linear),
        planes: &planes,
        encoding: Encoding {
            matrix: Matrix::Bt709,
            full_range: true,
        },
    };
    let held = renderer
        .import_dmabuf(&dmabuf, false, false)
        .expect("NV12 dmabuf imports");
    let released = renderer
        .import_dmabuf(&dmabuf, false, false)
        .expect("second NV12 dmabuf imports");
    let target = renderer
        .create_texture(ABGR, size, "ycbcr-drop-target")
        .expect("a target");
    let standard = Standard {
        matrix: projection(size),
        tex_matrix: coordinates(size),
        alpha: 1.0,
        ..Standard::default()
    };
    let mut frame = renderer.frame(&target, size).expect("a frame");
    frame
        .texture(&held, standard, &[whole(size)], false)
        .expect("ycbcr texture draws");
    frame.record().expect("frame recorded into open run");
    drop(released);
    drop(renderer);
    drop(target);
    drop(held);
}

#[test]
fn failed_frame_wait_preserves_batched_open_recording_and_layouts() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (8, 8);
    let target = renderer
        .create_texture(ABGR, size, "batched-target")
        .expect("a target");
    let other = renderer
        .create_texture(ABGR, size, "other-target")
        .expect("a second target");

    let mut first = renderer.frame(&target, size).expect("first frame");
    first.solid(
        projection(size),
        &[whole(size)],
        [1.0, 0.0, 0.0, 1.0],
        false,
    );
    first.record().expect("first frame recorded");

    let uploaded = renderer
        .import_memory(&pattern_bytes(size), ABGR, size, size.0 as usize * 4, false)
        .expect("upload queued");

    let bad_sync = std::os::fd::OwnedFd::from(tempfile::tempfile().expect("a temp file"));
    let mut second = renderer.frame(&other, size).expect("second frame");
    second.wait(bad_sync);
    second.solid(
        projection(size),
        &[whole(size)],
        [0.0, 0.0, 1.0, 1.0],
        false,
    );
    assert!(second.finish().is_err(), "non-sync fd must fail wait");

    let pixels = read(&mut renderer, &target);
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&p| p == [255, 0, 0, 255]),
        "batched draw in open recording was lost"
    );
    assert_eq!(read(&mut renderer, &uploaded), pattern_bytes(size));
}

#[test]
fn failed_renderer_wait_preserves_batched_open_recording_and_layouts() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (8, 8);
    let target = renderer
        .create_texture(ABGR, size, "batched-target")
        .expect("a target");

    let mut first = renderer.frame(&target, size).expect("first frame");
    first.solid(
        projection(size),
        &[whole(size)],
        [0.0, 1.0, 0.0, 1.0],
        false,
    );
    first.record().expect("first frame recorded");

    let bad_sync = std::os::fd::OwnedFd::from(tempfile::tempfile().expect("a temp file"));
    renderer.wait(bad_sync);
    assert!(
        renderer.keep_awake().is_err(),
        "non-sync fd must fail begin"
    );

    let pixels = read(&mut renderer, &target);
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&p| p == [0, 255, 0, 255]),
        "batched draw in open recording was lost"
    );
}

#[test]
fn warm_shared_block_steps_reuses_retains_reserve_and_frees_on_pressure() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let block = 4 << 20;
    let target = 2 * block;

    assert!(renderer.warm_shared_block(target).expect("first block"));
    assert_eq!(renderer.gpu_memory().1, block);
    assert!(renderer.spares_until().is_none());

    assert!(renderer.warm_shared_block(target).expect("second block"));
    assert_eq!(renderer.gpu_memory().1, target);
    assert!(!renderer.warm_shared_block(target).expect("at target"));
    assert_eq!(renderer.gpu_memory().1, target);
    assert!(renderer.spares_until().is_none());

    let small = renderer
        .create_texture(ABGR, (64, 64), "test-small")
        .expect("small texture");
    let (held, unused) = renderer.gpu_memory();
    let held_bytes: u64 = held.iter().map(|entry| entry.bytes).sum();
    assert!(
        unused < target,
        "small texture should bind inside warmed block"
    );
    assert_eq!(held_bytes + unused, target, "no extra block allocated");
    drop(small);
    assert_eq!(renderer.gpu_memory().1, target);
    assert!(renderer.spares_until().is_none());

    let mut textures = Vec::new();
    for _ in 0..16 {
        textures.push(
            renderer
                .create_texture(ABGR, (512, 512), "test-spill")
                .expect("spill texture"),
        );
        let (held, unused) = renderer.gpu_memory();
        let total = held.iter().map(|entry| entry.bytes).sum::<u64>() + unused;
        if total > target {
            break;
        }
    }
    drop(textures);
    assert!(
        renderer.gpu_memory().1 > target,
        "spilled allocation must create at least one excess block"
    );
    let until = renderer.spares_until().expect("excess block expires");
    renderer.let_go_of_spares(until);
    for _ in 0..4 {
        if let Some(next) = renderer.spares_until() {
            renderer.let_go_of_spares(next);
        }
    }
    assert_eq!(renderer.gpu_memory().1, target);
    assert!(renderer.spares_until().is_none());

    renderer.let_go_of_spares(Instant::now() + Duration::from_hours(1));
    assert_eq!(renderer.gpu_memory().1, target);

    renderer.let_go_of_all_spares();
    assert_eq!(renderer.gpu_memory().1, 0);

    assert!(!renderer.warm_shared_block(0).expect("clear reserve"));
    drop(
        renderer
            .create_texture(ABGR, (64, 64), "test-unreserved")
            .expect("unreserved texture"),
    );
    let until = renderer
        .spares_until()
        .expect("unreserved empty block expires normally");
    renderer.let_go_of_spares(until);
    assert_eq!(renderer.gpu_memory().1, 0);
}

#[test]
fn partial_draw_into_fresh_texture_clears_uncovered_pixels() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");
    let size = (64, 64);

    // Fill and free a suballocated texture so the next one reuses dirty bytes.
    let prior = renderer
        .create_texture(ABGR, size, "prior")
        .expect("prior texture");
    let mut fill = renderer.frame(&prior, size).expect("fill frame");
    fill.solid(
        projection(size),
        &[whole(size)],
        [1.0, 0.0, 0.0, 1.0],
        false,
    );
    fill.finish().expect("fill finished");
    let _ = read(&mut renderer, &prior);
    drop(prior);
    renderer.keep_awake().expect("reap finished runs");
    assert_eq!(renderer.gpu_memory().0.len(), 0, "prior slot is free");

    let fresh = renderer
        .create_texture(ABGR, size, "fresh")
        .expect("fresh texture");
    let mut partial = renderer.frame(&fresh, size).expect("partial frame");
    partial.within(
        Region {
            x: 0,
            y: 0,
            width: 32,
            height: 32,
        },
        false,
    );
    partial.solid(
        projection(size),
        &[[0.0, 0.0, 16.0, 16.0]],
        [0.0, 1.0, 0.0, 1.0],
        false,
    );
    partial.finish().expect("partial finished");

    let pixels = read(&mut renderer, &fresh);
    let at = |x: usize, y: usize| -> [u8; 4] {
        let base = (y * 64 + x) * 4;
        pixels[base..base + 4].try_into().expect("four bytes")
    };
    assert_eq!(at(8, 8), [0, 255, 0, 255]);
    assert_eq!(at(24, 24), [0, 0, 0, 0]);
    assert_eq!(at(48, 48), [0, 0, 0, 0]);
}

#[test]
fn heap_caps_emptied_blocks_across_resizes_and_skips_oversized_reuse() {
    let gpu = gpu();
    let mut renderer = Renderer::new(&gpu.vulkan).expect("a renderer");

    // Simulate resizing a large offscreen target across 12 distinct sizes
    // (> 4 MiB each, non-shared blocks).
    for step in 0..12_u32 {
        let width = 1280 + step * 96;
        let height = 960 + step * 48;
        let texture = renderer
            .create_texture(ABGR, (width, height), "resize-step")
            .expect("large texture");
        drop(texture);
    }
    let (_, spare_after_resize) = renderer.gpu_memory();
    assert!(
        spare_after_resize <= 24 << 20,
        "emptied resize blocks should stay capped at 24 MiB, got {spare_after_resize}"
    );

    // Freeing a 16 MiB image then allocating a 4.5 MiB image must not bind the
    // smaller image inside the oversized 16 MiB block.
    renderer.let_go_of_all_spares();
    let huge = renderer
        .create_texture(ABGR, (2048, 2048), "huge-target")
        .expect("16 MiB texture");
    drop(huge);
    let smaller = renderer
        .create_texture(ABGR, (1200, 1000), "smaller-target")
        .expect("~4.8 MiB texture");
    let (held, unused) = renderer.gpu_memory();
    let held_bytes: u64 = held.iter().map(|entry| entry.bytes).sum();
    assert!(
        held_bytes < (8 << 20),
        "smaller image bytes unexpectedly large: {held_bytes}"
    );
    // Dropping all empty blocks must reclaim the 16 MiB block (proving `smaller`
    // did not pin it with > 10 MiB of trapped unused tail).
    renderer.let_go_of_all_spares();
    let (_, trapped_tail) = renderer.gpu_memory();
    assert!(
        trapped_tail < (4 << 20),
        "smaller image pinned oversized block with {trapped_tail} unused bytes (before={unused})"
    );
    drop(smaller);
}
