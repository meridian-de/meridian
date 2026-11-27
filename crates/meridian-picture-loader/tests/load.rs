use std::path::Path;

use meridian_picture::{LoadError, Picture, load, load_covering, load_drawn, load_frames};

fn loaded(path: &Path, largest: Option<u32>) -> Result<Picture, LoadError> {
    async_io::block_on(load(path, largest))
}

fn png(folder: &Path, width: u32, height: u32) -> std::path::PathBuf {
    let path = folder.join("half.png");
    image::RgbaImage::from_fn(width, height, |x, _| {
        if x < width / 2 {
            image::Rgba([255, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 0, 0])
        }
    })
    .save(&path)
    .expect("the picture written");
    path
}

#[test]
fn a_png_is_read_whole() {
    let folder = tempfile::tempdir().expect("a folder");
    let picture = loaded(&png(folder.path(), 4, 2), None).expect("the picture");
    assert_eq!((picture.width, picture.height), (4, 2));
    assert!(!picture.drawing);
    let picture = async_io::block_on(load_drawn(&png(folder.path(), 4, 2), None, Some(40)))
        .expect("the picture");
    assert_eq!((picture.width, picture.height), (4, 2), "drawn as it is");
    assert_eq!(&picture.pixels[..8], [255, 0, 0, 255, 255, 0, 0, 255]);
    assert_eq!(&picture.pixels[8..16], [0; 8]);
}

#[test]
fn a_picture_is_read_within_the_largest_side_asked_for() {
    let folder = tempfile::tempdir().expect("a folder");
    let picture = loaded(&png(folder.path(), 400, 100), Some(40)).expect("the picture");
    assert_eq!((picture.width, picture.height), (40, 10));
}

#[test]
fn a_picture_is_read_as_small_as_still_covers_the_size_asked_for() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = png(folder.path(), 400, 100);
    let picture = async_io::block_on(load_covering(&path, (40, 40))).expect("the picture");
    assert_eq!((picture.width, picture.height), (160, 40));
    assert_eq!(&picture.pixels[..4], [255, 0, 0, 255]);
    let picture = async_io::block_on(load_covering(&path, (800, 50))).expect("the picture");
    assert_eq!(
        (picture.width, picture.height),
        (400, 100),
        "never enlarged"
    );
    let drawing = folder.path().join("wide.svg");
    std::fs::write(
        &drawing,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"/>"#,
    )
    .expect("the drawing written");
    let picture = async_io::block_on(load_covering(&drawing, (90, 30))).expect("the drawing");
    assert_eq!(
        (picture.width, picture.height),
        (90, 45),
        "a drawing drawn as large"
    );
}

#[test]
fn a_drawing_is_drawn_at_its_size_or_within_the_largest_side() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("square.svg");
    std::fs::write(
        &path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
          <rect width="10" height="10" fill="#00ff00"/></svg>"##,
    )
    .expect("the drawing written");
    let picture = loaded(&path, None).expect("the drawing");
    assert_eq!((picture.width, picture.height), (20, 10));
    assert!(picture.drawing);
    assert_eq!(&picture.pixels[..4], [0, 255, 0, 255]);
    assert_eq!(picture.pixels[(20 * 5 + 15) * 4 + 3], 0);
    let picture = loaded(&path, Some(200)).expect("the drawing");
    assert_eq!((picture.width, picture.height), (20, 10));
    let picture = loaded(&path, Some(4)).expect("the drawing");
    assert_eq!((picture.width, picture.height), (4, 2));
    let drawn = |largest, drawn| async_io::block_on(load_drawn(&path, largest, Some(drawn)));
    let picture = drawn(None, 80).expect("the drawing");
    assert_eq!((picture.width, picture.height), (80, 40), "drawn larger");
    assert_eq!(picture.pixels[(80 * 20 + 39) * 4 + 1], 255);
    assert_eq!(picture.pixels[(80 * 20 + 41) * 4 + 3], 0);
    let picture = drawn(Some(60), 80).expect("the drawing");
    assert_eq!(
        (picture.width, picture.height),
        (60, 30),
        "within the largest"
    );
    let picture = drawn(None, 8).expect("the drawing");
    assert_eq!((picture.width, picture.height), (8, 4));
}

#[test]
fn what_is_no_picture_is_refused_with_the_decoder_s_reason() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("words.png");
    std::fs::write(&path, b"no picture at all").expect("written");
    assert!(matches!(loaded(&path, None), Err(LoadError::Refused(_))));
    let pipe = folder.path().join("pipe");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &pipe,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .expect("a pipe");
    assert!(matches!(loaded(&pipe, None), Err(LoadError::NotFile)));
}

#[test]
fn the_loader_keeps_no_file_it_was_started_with_but_its_own() {
    let folder = tempfile::tempdir().expect("a folder");
    let picture = png(folder.path(), 256, 256);
    let handed = std::fs::File::create(folder.path().join("handed")).expect("a file");
    rustix::io::fcntl_setfd(&handed, rustix::io::FdFlags::empty()).expect("the file handed on");
    let mut loader = std::process::Command::new(meridian_picture::loader())
        .stdin(std::fs::File::open(&picture).expect("the picture"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the loader started");
    // With its pixels left unread, it waits to write them once it has
    // shut itself off.
    let folder = format!("/proc/{}/fd", loader.id());
    let open = || -> Vec<String> {
        let mut open: Vec<String> = std::fs::read_dir(&folder)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        open.sort_unstable();
        open
    };
    let given_up = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while open() != ["0", "1", "2"] && std::time::Instant::now() < given_up {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let left = open();
    loader.kill().expect("the loader stopped");
    loader.wait().expect("the loader ended");
    assert_eq!(left, ["0", "1", "2"]);
}

#[test]
fn pictures_loaded_at_once_past_the_loaders_allowed_are_all_read() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = png(folder.path(), 64, 64);
    let loading: Vec<_> = (0..12)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || loaded(&path, None))
        })
        .collect();
    for load in loading {
        let picture = load.join().expect("the load ended").expect("the picture");
        assert_eq!((picture.width, picture.height), (64, 64));
    }
    let refused = folder.path().join("words.png");
    std::fs::write(&refused, b"no picture at all").expect("written");
    for _ in 0..12 {
        assert!(loaded(&refused, None).is_err());
    }
    assert!(
        loaded(&path, None).is_ok(),
        "a turn given back after each refusal"
    );
}

#[test]
fn a_moving_gif_is_read_frame_by_frame_with_its_delays_and_a_still_as_one() {
    use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("moving.gif");
    let file = std::fs::File::create(&path).expect("the file made");
    let mut encoder = GifEncoder::new(file);
    let frame = |color, milliseconds| {
        Frame::from_parts(
            RgbaImage::from_pixel(8, 4, Rgba(color)),
            0,
            0,
            Delay::from_numer_denom_ms(milliseconds, 1),
        )
    };
    encoder
        .encode_frames([frame([255, 0, 0, 255], 40), frame([0, 0, 255, 255], 120)])
        .expect("the frames written");
    drop(encoder);
    let read = async_io::block_on(load_frames(&path, Some((4, 2)))).expect("the frames");
    assert_eq!(read.own, (8, 4));
    let frames = read.frames;
    let delays: Vec<_> = frames.iter().map(|(_, delay)| delay.as_millis()).collect();
    assert_eq!(delays, [40, 120]);
    let (second, _) = &frames[1];
    assert_eq!((second.width, second.height), (4, 2), "scaled to cover");
    assert_eq!(&second.pixels[..4], [0, 0, 255, 255]);
    let still =
        async_io::block_on(load_frames(&png(folder.path(), 4, 2), Some((2, 1)))).expect("a frame");
    assert_eq!(still.own, (4, 2));
    assert_eq!(still.frames.len(), 1);
    assert_eq!(
        (still.frames[0].0.width, still.frames[0].1.as_millis()),
        (2, 0)
    );
}

fn heif(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/pictures")
        .join(name)
}

fn colour(picture: &Picture, (x, y): (u32, u32)) -> [u8; 3] {
    let at = ((y * picture.width + x) * 4) as usize;
    [
        picture.pixels[at],
        picture.pixels[at + 1],
        picture.pixels[at + 2],
    ]
}

fn alpha(picture: &Picture, (x, y): (u32, u32)) -> u8 {
    picture.pixels[((y * picture.width + x) * 4 + 3) as usize]
}

fn near(found: [u8; 3], expected: [u8; 3]) -> bool {
    found
        .iter()
        .zip(expected)
        .all(|(&found, expected)| found.abs_diff(expected) <= 3)
}

const RED: [u8; 3] = [220, 40, 40];
const GREEN: [u8; 3] = [40, 200, 60];
const BLUE: [u8; 3] = [40, 60, 220];
const WHITE: [u8; 3] = [240, 240, 240];

// The quartered pictures were 96x64, red and green over blue and white,
// coded as a grid of two pictures 64 pixels a side and cut to size.

#[test]
fn a_heic_or_avif_grid_is_read_whole_and_turned_as_it_says() {
    for name in ["quarters-turned.heic", "quarters-turned.avif"] {
        let picture = loaded(&heif(name), None).expect("the picture");
        assert_eq!((picture.width, picture.height), (64, 96), "{name}");
        assert!(near(colour(&picture, (8, 8)), BLUE), "{name}");
        assert!(near(colour(&picture, (56, 8)), RED), "{name}");
        assert!(near(colour(&picture, (8, 88)), WHITE), "{name}");
        // The last row, which shows only part of its grid's picture.
        assert!(near(colour(&picture, (56, 95)), GREEN), "{name}");
    }
}

#[test]
fn a_heic_or_avif_is_as_clear_as_its_alpha_picture_says() {
    // Opaque red beside blue at an alpha of 96.
    for name in ["half-clear.heic", "half-clear.avif"] {
        let picture = loaded(&heif(name), None).expect("the picture");
        assert_eq!((picture.width, picture.height), (48, 32), "{name}");
        assert!(near(colour(&picture, (4, 16)), [200, 50, 50]), "{name}");
        assert_eq!(alpha(&picture, (4, 16)), 255, "{name}");
        assert!(near(colour(&picture, (44, 16)), [50, 50, 200]), "{name}");
        assert!(alpha(&picture, (44, 16)).abs_diff(96) <= 2, "{name}");
    }
}

#[test]
fn a_mirrored_heic_is_read_mirrored() {
    let picture = loaded(&heif("quarters-mirrored.heic"), None).expect("the picture");
    assert_eq!((picture.width, picture.height), (96, 64));
    assert!(near(colour(&picture, (8, 8)), GREEN));
    assert!(near(colour(&picture, (88, 8)), RED));
    assert!(near(colour(&picture, (8, 56)), WHITE));
    assert!(near(colour(&picture, (88, 56)), BLUE));
}

#[test]
fn a_heic_in_display_p3_is_read_in_srgb() {
    // Display P3's (60, 180, 90) is outside sRGB, its red cut to 0.
    let picture = loaded(&heif("display-p3.heic"), None).expect("the picture");
    let found = colour(&picture, (8, 8));
    assert!(near(found, [0, 183, 78]), "{found:?}");
}

#[test]
fn a_heic_or_avif_of_ten_bits_a_sample_is_read() {
    for name in ["ten-bits.heic", "ten-bits.avif"] {
        let picture = loaded(&heif(name), None).expect("the picture");
        assert_eq!((picture.width, picture.height), (48, 32), "{name}");
        let found = colour(&picture, (24, 16));
        assert!(near(found, [194, 46, 31]), "{name}: {found:?}");
    }
}
