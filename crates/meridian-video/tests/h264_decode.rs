//! High-profile H.264 (8x8dct, CABAC, JVT scaling matrices, B-frames) decoded
//! on the GPU via `VK_KHR_video_decode_h264` and on the CPU via `libavcodec`.

use meridian_video::{
    avcodec,
    container::VideoCodec,
    decode::{DecodeBuffers, Decoder, cpu::CpuDecoder},
    gpu::Gpu,
    h264,
    nal::Codec,
    video_decode::{DecodeStatus, Output, VideoDecoder},
};

use crate::support::render_node;

/// 128x64 High-profile H.264 stream (8x8dct, CABAC, JVT scaling matrices, ref=2,
/// 2 B-frames): top half `#C08040` (warm orange), bottom half `#283CDC` (blue).
const HIGH_PROFILE_NALS: &[&[u8]] = &[
    // SPS (High profile 100, 128x64, 8x8dct + scaling lists)
    &[
        0x67, 0x64, 0x00, 0x0a, 0xac, 0xd9, 0x42, 0x09, 0xb0, 0x11, 0x00, 0x00, 0x03, 0x00, 0x01,
        0x00, 0x00, 0x03, 0x00, 0x3c, 0x0f, 0x12, 0x25, 0x96,
    ],
    // PPS (CABAC, transform_8x8_mode_flag=1, custom scaling lists)
    &[0x68, 0xea, 0xe3, 0xcb, 0x30, 0x02, 0xc0],
    // Frame 0: IDR (POC 0)
    &[
        0x65, 0x88, 0x84, 0x00, 0x33, 0xff, 0xfe, 0xdf, 0x32, 0xf8, 0x14, 0xb7, 0xc9, 0x07, 0x43,
        0x67, 0xb8, 0x5b, 0x36, 0x64, 0xc2, 0x5c, 0x76, 0x37, 0x17, 0x72, 0xac, 0x52, 0xfc, 0xd9,
        0xe1, 0x6d, 0xb6, 0x82, 0x5f, 0x23, 0x94, 0x30, 0x99, 0x4b, 0x33, 0x7a, 0x2f, 0xe4, 0xd9,
        0x73, 0x0e, 0xa5, 0x43, 0xcc, 0x61, 0x82, 0x4d, 0xf4, 0x82, 0x64, 0x92, 0x4e, 0xb7, 0x2b,
        0xb1,
    ],
    // Frame 1 (decode order): P (POC 6)
    &[0x41, 0x9a, 0x23, 0x6c, 0x42, 0xbf, 0xfe, 0x38, 0x41, 0x23],
    // Frame 2 (decode order): reference B (POC 2)
    &[0x41, 0x9e, 0x41, 0x78, 0x85, 0x7f, 0x03, 0x47],
    // Frame 3 (decode order): non-reference B (POC 4)
    &[0x01, 0x9e, 0x62, 0x44, 0x27, 0xff, 0x04, 0x1c],
    // Frame 4 (decode order): P (POC 8)
    &[
        0x41, 0x9a, 0x64, 0x5e, 0xa1, 0x05, 0x26, 0x53, 0x08, 0x4f, 0xff, 0xfd, 0xf1, 0x02, 0x8b,
    ],
];

fn annex_b(units: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in units {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(unit);
    }
    out
}

fn access_units() -> Vec<(u64, Vec<u8>)> {
    vec![
        (0, annex_b(&HIGH_PROFILE_NALS[0..3])),
        (3, annex_b(&[HIGH_PROFILE_NALS[3]])),
        (1, annex_b(&[HIGH_PROFILE_NALS[4]])),
        (2, annex_b(&[HIGH_PROFILE_NALS[5]])),
        (4, annex_b(&[HIGH_PROFILE_NALS[6]])),
    ]
}

fn assert_two_tone_bgrx(pixels: &[u8], width: usize, height: usize, stride: usize) {
    let sample = |x: usize, y: usize| -> [u8; 3] {
        let at = y * stride + x * 4;
        // BGRX -> [R, G, B]
        [pixels[at + 2], pixels[at + 1], pixels[at]]
    };
    let top = sample(width / 2, height / 4);
    let bottom = sample(width / 2, height * 3 / 4);
    // Top half is warm orange (#C08040): R > G > B and R significantly brighter than B.
    assert!(
        top[0] > 150 && top[0] > top[1] && top[1] > top[2] && top[2] < 100,
        "unexpected top half RGB {top:?}"
    );
    // Bottom half is blue (#283CDC): B >> G and B >> R.
    assert!(
        bottom[2] > 170 && bottom[0] < 90 && bottom[1] < 100,
        "unexpected bottom half RGB {bottom:?}"
    );
}

#[test]
fn high_profile_h264_parses_and_tracks_bframe_dpb() {
    let sps = h264::parse_sps(HIGH_PROFILE_NALS[0]).expect("parse High-profile SPS");
    let pps = h264::parse_pps(HIGH_PROFILE_NALS[1]).expect("parse High-profile PPS");
    assert_eq!(sps.profile_idc, 100);
    assert_eq!(sps.shown_size(), (128, 64));
    assert!(pps.entropy_coding_mode);
    assert!(pps.transform_8x8_mode);
    assert!(pps.scaling_lists.is_some());

    let mut refs = h264::References::default();
    let mut pocs = Vec::new();
    for unit in &HIGH_PROFILE_NALS[2..] {
        let slice = h264::parse_slice(unit, |_| Some((pps.clone(), sps.clone())))
            .expect("parse High-profile slice");
        let pic = refs
            .picture(&slice, &sps, sps.dpb_slots())
            .expect("assign DPB slot");
        pocs.push(pic.poc);
    }
    // Decode order: IDR(0), P(6), B-ref(2), B(4), P(8)
    assert_eq!(pocs, vec![0, 6, 2, 4, 8]);
}

#[test]
fn cpu_decoder_decodes_high_profile_h264_with_bframes() {
    if !avcodec::h264_available() {
        return;
    }
    let mut decoder = CpuDecoder::open(VideoCodec::H264, (128, 64)).expect("cpu decoder opens");
    let mut decoded_pts = Vec::new();
    let mut last_pixels = Vec::new();
    let mut last_stride = 0usize;

    for (pts, packet) in access_units() {
        let _ = decoder
            .feed(pts, &packet)
            .expect("feed High-profile packet");
        while let Some((slot, out_pts)) = decoder.take().expect("take") {
            let DecodeBuffers::Shm(buffers) = decoder.buffers() else {
                panic!("expected shm buffers");
            };
            let shm = &buffers[slot];
            let mut pixels = vec![0u8; (shm.stride as usize) * (shm.height as usize)];
            shm.read_into(&mut pixels).expect("read shm");
            assert_two_tone_bgrx(
                &pixels,
                shm.width as usize,
                shm.height as usize,
                shm.stride as usize,
            );
            last_pixels = pixels;
            last_stride = shm.stride as usize;
            decoded_pts.push(out_pts);
            decoder.give_back(slot).expect("give_back");
        }
    }
    decoder.flush().expect("flush");
    while let Some((slot, out_pts)) = decoder.take().expect("take flushed") {
        let DecodeBuffers::Shm(buffers) = decoder.buffers() else {
            panic!("expected shm buffers");
        };
        let shm = &buffers[slot];
        let mut pixels = vec![0u8; (shm.stride as usize) * (shm.height as usize)];
        shm.read_into(&mut pixels).expect("read shm");
        assert_two_tone_bgrx(
            &pixels,
            shm.width as usize,
            shm.height as usize,
            shm.stride as usize,
        );
        last_pixels = pixels;
        last_stride = shm.stride as usize;
        decoded_pts.push(out_pts);
        decoder.give_back(slot).expect("give_back");
    }

    assert_eq!(decoded_pts, vec![0, 1, 2, 3, 4]);
    assert_ne!(last_pixels, []);
    assert_eq!(last_stride, 128 * 4);
}

#[test]
fn cpu_decoder_drains_more_than_four_frames_without_dropping() {
    if !avcodec::h264_available() {
        return;
    }
    let mut decoder = CpuDecoder::open(VideoCodec::H264, (128, 64)).expect("cpu decoder opens");
    // Feed two copies of the 5-frame GOP (10 frames total, exceeding BUFFERS=4),
    // draining lazily via take() whenever Full or during flush().
    let mut packets = Vec::new();
    for gop in 0u64..2 {
        for (pts, data) in access_units() {
            packets.push((gop * 10 + pts, data));
        }
    }
    let mut decoded_pts = Vec::new();
    for (pts, data) in &packets {
        loop {
            match decoder.feed(*pts, data).expect("feed") {
                meridian_video::decode::Fed::Accepted | meridian_video::decode::Fed::Skipped => {
                    break;
                }
                meridian_video::decode::Fed::Full => {
                    let (slot, out_pts) = decoder
                        .take()
                        .expect("take on full")
                        .expect("slot ready when full");
                    decoded_pts.push(out_pts);
                    decoder.give_back(slot).expect("give_back");
                }
            }
        }
    }
    decoder.flush().expect("flush");
    while let Some((slot, out_pts)) = decoder.take().expect("take flushed") {
        decoded_pts.push(out_pts);
        decoder.give_back(slot).expect("give_back");
    }
    assert_eq!(decoded_pts, vec![0, 1, 2, 3, 4, 10, 11, 12, 13, 14]);
}

#[test]
fn vulkan_h264_decodes_high_profile_bframes_and_reads_back_rgb() {
    if std::env::var_os("MERIDIAN_TESTS_WITHOUT_GPU").is_some() {
        return;
    }
    let Ok(gpu) = Gpu::open(render_node()) else {
        return;
    };
    if !gpu.decoding.as_ref().is_some_and(|dec| dec.h264) {
        return;
    }

    let aus = access_units();
    let largest = aus.iter().map(|(_, p)| p.len()).max().unwrap_or(4096);
    let mut decoder = VideoDecoder::new_for(Codec::H264, &gpu, &aus[0].1, largest, Output::Rgb)
        .expect("Vulkan H.264 decoder opens");

    let mut decoded_pts = Vec::new();
    for (pts, packet) in &aus {
        let status = decoder.decode(*pts, packet).expect("decode H.264 frame");
        assert_eq!(status, DecodeStatus::Accepted);
        while let Some((slot, out_pts)) = decoder.take() {
            let planes = &decoder.buffers()[slot];
            let stride = planes.planes[0].2 as usize;
            let raw = decoder.read_back_slot(slot).expect("read back rgb");
            assert_two_tone_bgrx(&raw, planes.width as usize, planes.height as usize, stride);
            decoded_pts.push(out_pts);
            decoder.give_back(slot);
        }
    }
    decoder.flush();
    while let Some((slot, out_pts)) = decoder.take() {
        let planes = &decoder.buffers()[slot];
        let stride = planes.planes[0].2 as usize;
        let raw = decoder.read_back_slot(slot).expect("read back rgb");
        assert_two_tone_bgrx(&raw, planes.width as usize, planes.height as usize, stride);
        decoded_pts.push(out_pts);
        decoder.give_back(slot);
    }

    assert_eq!(decoded_pts, vec![0, 1, 2, 3, 4]);
    assert_eq!(gpu.shared.validation_errors(), 0);
}
