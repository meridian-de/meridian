//! Pictures of ten bits a sample, encoded and decoded on the GPU.

#![expect(
    unsafe_code,
    reason = "a decoded picture's memory is read through Vulkan"
)]

use crate::support;
use std::{
    os::fd::{AsRawFd, OwnedFd},
    rc::Rc,
    time::Duration,
};

use ash::{khr, vk};
use meridian_video::{
    Quality,
    convert::Converter,
    gpu::{Commands, Gpu, Imported, Readable, Timeline},
    h265, nal,
    place::{self, Depth, Matrix, Range},
    video::{self, Rate, VideoEncoder},
    video_decode::{Output, VideoDecoder},
};
use rustix::fs::{SeekFrom, seek};
use support::{Frame, render_node};
use wayland_client::protocol::wl_output::Transform;

const SIZE: (u32, u32) = (256, 128);
/// Of the top half of the picture and of the bottom half, so that rows read
/// at the wrong distance show the other.
const COLOURS: [[u8; 3]; 2] = [[192, 128, 64], [40, 60, 220]];

fn colour_at(y: u32) -> [u8; 3] {
    COLOURS[(y * 2 / SIZE.1) as usize]
}

fn samples_of(colour: [u8; 3]) -> [f32; 3] {
    let [red, green, blue] = colour.map(|value| f32::from(value) / 255.0);
    let luma = 0.299 * red + 0.587 * green + 0.114 * blue;
    [
        1023.0 * luma,
        512.0 + 1023.0 * (blue - luma) / 1.772,
        512.0 + 1023.0 * (red - luma) / 1.402,
    ]
}

fn encoded(gpu: &Rc<Gpu>) -> Option<Vec<u8>> {
    let settings = video::Settings {
        quality: Quality::High,
        pictures: 60,
        matrix: Matrix::Bt601,
        range: Range::Full,
        depth: Depth::Ten,
        rate: Rate::Constant,
        kept: 1,
        quality_level: 0,
    };
    let mut encoder = VideoEncoder::new(gpu, SIZE, settings).ok()?;
    if encoder.depth != Depth::Ten {
        return None;
    }
    let (_frame, planes) = Frame::new(gpu, SIZE, |_, y| colour_at(y));
    let imported = Imported::new(gpu, &planes).expect("the frame imports");
    let mut converter = Converter::new(gpu, encoder.coded, encoder.depth).expect("a converter");
    let place = place::place(Transform::Normal, SIZE, None, SIZE)
        .by(Matrix::Bt601)
        .in_range(Range::Full, encoder.depth);
    let commands = Commands::new(gpu, gpu.family).expect("commands");
    let timeline = Timeline::new(gpu).expect("a timeline");
    // SAFETY: `commands`, `imported`, `converter`, `encoder`, and `timeline`
    // belong to `gpu`, remain alive until `commands.wait()` and `encoder.finish()`,
    // and no prior run is in flight.
    unsafe {
        let recording = commands.begin().expect("recording");
        converter
            .record(recording, (imported.image(), imported.view()), &place)
            .expect("the conversion records");
        converter.copy_to_image(
            recording,
            encoder.source(),
            vk::ImageLayout::VIDEO_ENCODE_SRC_KHR,
            vk::PipelineStageFlags2::NONE,
            vk::AccessFlags2::NONE,
        );
        commands
            .run(
                gpu.queue,
                &[],
                &[timeline.at(1, vk::PipelineStageFlags2::ALL_COMMANDS)],
            )
            .expect("the conversion runs");
        let ready = timeline.at(1, vk::PipelineStageFlags2::VIDEO_ENCODE_KHR);
        encoder
            .encode_from_last(ready, Duration::ZERO)
            .expect("the picture encodes");
    }
    commands.wait().expect("the conversion ends");
    let mut stream = encoder.parameter_sets();
    for (_, picture) in encoder.finish().expect("the bits are read") {
        nal::annex_b_into(&picture.sample, &mut stream);
    }
    Some(stream)
}

fn read_back(gpu: &Rc<Gpu>, fd: &OwnedFd) -> Vec<u8> {
    let length = seek(fd, SeekFrom::End(0)).expect("the buffer's size");
    let device = &gpu.device;
    let fds = khr::external_memory_fd::Device::new(&gpu.instance, device);
    let dmabuf = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
    let mut external = vk::ExternalMemoryBufferCreateInfo::default().handle_types(dmabuf);
    let info = vk::BufferCreateInfo::default()
        .size(length)
        .usage(vk::BufferUsageFlags::TRANSFER_SRC)
        .push_next(&mut external);
    let readable = Readable::new(gpu, length as usize, vk::BufferUsageFlags::TRANSFER_DST)
        .expect("a buffer to read");
    let commands = Commands::new(gpu, gpu.family).expect("commands");
    let copied = fd.try_clone().expect("the descriptor is copied");
    // SAFETY: the infos are valid for their calls; the import takes the
    // copied descriptor, and everything made is let go of once the copy has
    // run.
    unsafe {
        let buffer = device.create_buffer(&info, None).expect("a buffer");
        let requirements = device.get_buffer_memory_requirements(buffer);
        let mut properties = vk::MemoryFdPropertiesKHR::default();
        fds.get_memory_fd_properties(dmabuf, copied.as_raw_fd(), &mut properties)
            .expect("the buffer's memory types");
        let index = gpu
            .memory_type(
                requirements.memory_type_bits & properties.memory_type_bits,
                vk::MemoryPropertyFlags::empty(),
            )
            .expect("a memory type for the buffer");
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(dmabuf)
            .fd(std::os::fd::IntoRawFd::into_raw_fd(copied));
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().buffer(buffer);
        let memory = device
            .allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(requirements.size)
                    .memory_type_index(index)
                    .push_next(&mut import)
                    .push_next(&mut dedicated),
                None,
            )
            .expect("the buffer imports");
        device
            .bind_buffer_memory(buffer, memory, 0)
            .expect("the memory binds");
        let recording = commands.begin().expect("recording");
        device.cmd_copy_buffer(
            recording,
            buffer,
            readable.buffer,
            &[vk::BufferCopy::default().size(length)],
        );
        let to_host = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ);
        device.cmd_pipeline_barrier2(
            recording,
            &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&to_host)),
        );
        commands.run(gpu.queue, &[], &[]).expect("the copy runs");
        commands.wait().expect("the copy ends");
        device.destroy_buffer(buffer, None);
        device.free_memory(memory, None);
    }
    // SAFETY: `commands.wait()` completed above, so GPU copy finished.
    unsafe { readable.bytes() }.to_vec()
}

#[test]
fn a_picture_of_ten_bits_a_sample_comes_back_from_the_decoder_as_it_was() {
    let gpu = Gpu::open(render_node()).expect("the GPU opens");
    let Some(stream) = encoded(&gpu) else {
        eprintln!("skipped: the GPU encodes no Main 10");
        return;
    };
    let mut sets = nal::ParameterSets::default();
    sets.hear(nal::Codec::H265, &stream);
    let sps = h265::parse_sps(sets.sps.as_deref().expect("a sequence")).expect("it parses");
    assert_eq!(sps.depth(), Depth::Ten);

    let mut decoder = match VideoDecoder::new(&gpu, &stream, stream.len() * 2, Output::Yuv) {
        Ok(decoder) => decoder,
        Err(error) => {
            eprintln!("skipped: {error}");
            return;
        }
    };
    assert_eq!(
        decoder.decode(0, &stream).expect("the picture decodes"),
        meridian_video::video_decode::DecodeStatus::Accepted
    );
    let (taken, number) = decoder.take().expect("a decoded picture");
    assert_eq!(number, 0);
    let buffer = &decoder.buffers()[taken];
    assert_eq!(buffer.fourcc, u32::from_le_bytes(*b"P010"));
    let (fd, _, stride) = &buffer.planes[0];
    let (_, chroma_at, _) = buffer.planes[1];
    let bytes = read_back(&gpu, fd);
    let sample = |at: u32| {
        let at = at as usize;
        f32::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]) >> 6)
    };
    let x = SIZE.0 / 2;
    for y in [SIZE.1 / 4, SIZE.1 * 3 / 4] {
        let got = [
            sample(y * stride + x * 2),
            sample(chroma_at + y / 2 * stride + x * 2),
            sample(chroma_at + y / 2 * stride + x * 2 + 2),
        ];
        let sent = samples_of(colour_at(y));
        for (got, sent) in got.into_iter().zip(sent) {
            assert!((got - sent).abs() <= 3.0, "row {y}: {got} for {sent}");
        }
    }
}
