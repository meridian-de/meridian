//! The change of quantizer worked out for each block of a converted picture,
//! read back from the GPU.

use crate::support;
use meridian_video::{
    convert::Converter,
    gpu::{Commands, Gpu, Imported},
    place::{self, Depth, Matrix, Range},
    video::DeltaMap,
};
use support::{Frame, render_node};
use wayland_client::protocol::wl_output::Transform;

/// Not a whole number of blocks either way, so the last column and row of
/// blocks are partly padding.
const PICTURE: (u32, u32) = (200, 160);
const CODED: (u32, u32) = (256, 192);
const BLOCK: (u32, u32) = (64, 64);
const BLOCKS: (u32, u32) = (4, 3);

fn deltas_for(map: DeltaMap, depth: Depth) -> Vec<i32> {
    let gpu = Gpu::open(render_node()).expect("the GPU opens");
    let (_frame, planes) = Frame::new(&gpu, PICTURE, |x, _| {
        [[0; 3], [32; 3], [16; 3], [255; 3]][(x / BLOCK.0) as usize]
    });
    let imported = Imported::new(&gpu, &planes).expect("the frame imports");
    let mut converter = Converter::new(&gpu, CODED, depth).expect("a converter");
    converter.work_out_deltas(map).expect("the pass is made");
    let place = place::place(Transform::Normal, PICTURE, None, PICTURE)
        .by(Matrix::Bt601)
        .in_range(Range::Limited, depth);
    let commands = Commands::new(&gpu, gpu.family).expect("commands");
    #[expect(unsafe_code, reason = "records and reads back GPU conversion commands")]
    // SAFETY: `commands`, `imported`, and `converter` belong to `gpu` and stay
    // alive through `commands.wait()`; `deltas()` is read only after `wait()`.
    let bytes = unsafe {
        let recording = commands.begin().expect("recording");
        converter
            .record(recording, (imported.image(), imported.view()), &place)
            .expect("the conversion records");
        commands.run(gpu.queue, &[], &[]).expect("the commands run");
        commands.wait().expect("the commands end");
        converter.deltas().expect("deltas").bytes()
    };
    let count = (map.blocks.0 * map.blocks.1) as usize;
    match map.bytes {
        1 => bytes[..count]
            .iter()
            .map(|&byte| i32::from(byte.cast_signed()))
            .collect(),
        _ => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .take(count)
            .map(|&word| i32::from_ne_bytes(word))
            .collect(),
    }
}

#[test]
fn blocks_are_quantized_finer_the_darker_they_are() {
    for depth in [Depth::Eight, Depth::Ten] {
        let map = DeltaMap {
            blocks: BLOCKS,
            block: BLOCK,
            bytes: 4,
            range: (-51, 51),
        };
        // White past the picture's edge stays as it is: the padding beside
        // it is black but counts for nothing, and the last row is as the
        // others.
        assert_eq!(
            deltas_for(map, depth),
            [-4, -2, -3, 0].repeat(3),
            "at {depth:?} bits"
        );
    }
}

#[test]
fn deltas_keep_to_the_range_and_size_the_encoder_takes() {
    let deltas = deltas_for(
        DeltaMap {
            blocks: BLOCKS,
            block: BLOCK,
            bytes: 1,
            range: (-3, 3),
        },
        Depth::Eight,
    );
    assert_eq!(deltas, [-3, -2, -3, 0].repeat(3));
}
