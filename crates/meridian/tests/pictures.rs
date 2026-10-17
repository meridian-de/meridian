//! Scenes drawn as the pictures stored beside this file show them, but for
//! rounding: windows with their frames and shadows, glass, the overview,
//! color conversion, the color picker's loupe, Alt+Tab's switcher, and
//! outputs scaled and turned. The pictures were first drawn by the GLES
//! renderer Meridian had before; with `MERIDIAN_WRITE_PICTURES` set, each
//! scene's picture is written anew from what is drawn now.

mod support;

use std::path::PathBuf;

use meridian::control::{Image, KeyAction, Request, Switch};
use meridian::geometry::Size;
use wayland_client::protocol::wl_output::Transform;

use support::{
    Session, Solid, displays,
    glass::meridian_glass_v1::Contrast,
    solid::{ColorSpace, Decorations, Running},
};

const ROUNDING: u8 = 3;
const EDGES: usize = 3;
const MOST: u8 = 40;

type Scene = fn(&Session) -> Vec<Running>;

fn shot(scene: Scene) -> Image {
    let session = Session::configured(|config| {
        config.output_size = Some(Size::from((800, 500)));
    });
    let _clients = scene(&session);
    session.settle();
    session.screenshot()
}

fn picture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/pictures")
        .join(format!("{name}.png"))
}

fn read_picture(name: &str) -> Image {
    let path = picture_path(name);
    let file =
        std::fs::File::open(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .expect("a PNG");
    let mut pixels = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader
        .next_frame(&mut pixels)
        .expect("the picture's pixels");
    assert_eq!(info.color_type, png::ColorType::Rgba, "{}", path.display());
    pixels.truncate(info.buffer_size());
    Image {
        width: info.width,
        height: info.height,
        pixels,
    }
}

fn opaque(image: &Image) -> impl Fn(u32, u32) -> [u8; 4] + '_ {
    move |x, y| {
        let at = ((y * image.width + x) * 4) as usize;
        [
            image.pixels[at],
            image.pixels[at + 1],
            image.pixels[at + 2],
            255,
        ]
    }
}

fn same_as_picture(name: &str, scene: Scene) {
    let drawn = shot(scene);
    let (width, height) = (drawn.width, drawn.height);
    if std::env::var_os("MERIDIAN_WRITE_PICTURES").is_some() {
        support::write_png(&picture_path(name), width, height, opaque(&drawn));
        return;
    }
    let picture = read_picture(name);
    assert_eq!((picture.width, picture.height), (width, height));
    let differences: Vec<u8> = picture
        .pixels
        .chunks_exact(4)
        .zip(drawn.pixels.chunks_exact(4))
        .map(|(a, b)| {
            a[..3]
                .iter()
                .zip(&b[..3])
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0)
        })
        .collect();
    let most = differences.iter().copied().max().unwrap_or(0);
    let off = differences.iter().filter(|&&diff| diff > ROUNDING).count();
    if most <= MOST && off * 1000 <= differences.len() * EDGES {
        return;
    }
    let directory = std::env::temp_dir().join("meridian-pictures");
    std::fs::create_dir_all(&directory).expect("a directory for the pictures");
    for (suffix, image) in [("stored", &picture), ("drawn", &drawn)] {
        support::write_png(
            &directory.join(format!("{name}-{suffix}.png")),
            width,
            height,
            opaque(image),
        );
    }
    support::write_png(
        &directory.join(format!("{name}-difference.png")),
        width,
        height,
        |x, y| {
            let diff = differences[(y * width + x) as usize].saturating_mul(6);
            [diff, diff, diff, 255]
        },
    );
    panic!(
        "{name}: {off} pixels of {} differ by more than {ROUNDING}, at most by {most}; \
         pictures in {}",
        differences.len(),
        directory.display()
    );
}

fn windows(session: &Session) -> Vec<Running> {
    let (framed, window) = session.open_window(Solid::new("framed", 0x30_60C0).size(300, 200));
    session.move_window(window.id, 80, 80);
    let (own, window) = session.open_window(
        Solid::new("own", 0xE0_8020)
            .decorations(Decorations::Client)
            .size(260, 180),
    );
    session.move_window(window.id, 420, 220);
    let (gpu, window) = session.open_window(Solid::new("gpu", 0x20_A060).size(200, 120).dmabuf());
    session.move_window(window.id, 300, 40);
    vec![framed, own, gpu]
}

fn glass(session: &Session) -> Vec<Running> {
    let mut clients = Vec::new();
    for (name, color, x) in [("red", 0xE0_2020, 0), ("blue", 0x20_40E0, 400)] {
        let (client, window) = session.open_window(
            Solid::new(name, color)
                .decorations(Decorations::Client)
                .size(400, 500),
        );
        session.move_window(window.id, x, 0);
        clients.push(client);
    }
    for (contrast, x, y) in [
        (Contrast::None, 60, 40),
        (Contrast::Dark, 300, 160),
        (Contrast::Light, 460, 300),
    ] {
        let (client, window) = session.open_window(
            Solid::new("glass", 0)
                .tint(0)
                .glass(30)
                .contrast(contrast)
                .decorations(Decorations::Client)
                .size(300, 160),
        );
        session.move_window(window.id, x, y);
        clients.push(client);
    }
    clients
}

fn overview(session: &Session) -> Vec<Running> {
    let clients = windows(session);
    session.settle();
    session.request(Request::Overview(Some(Switch::On)));
    clients
}

fn converted(session: &Session) -> Vec<Running> {
    let mut clients = Vec::new();
    for (space, x) in [(ColorSpace::Pq, 60), (ColorSpace::Linear, 420)] {
        let (client, window) = session.open_window(
            Solid::new("colored", 0x94_94B0)
                .size(300, 200)
                .color_space(space),
        );
        session.move_window(window.id, x, 120);
        clients.push(client);
    }
    clients
}

fn loupe(session: &Session) -> Vec<Running> {
    let clients = windows(session);
    session.settle();
    let _picked = session.ask(Request::PickColor);
    session.request(Request::Pointer(meridian::control::PointerAction::MoveTo {
        x: 230.0,
        y: 180.0,
    }));
    clients
}

fn scaled(session: &Session) -> Vec<Running> {
    let ask = displays::Ask {
        scale: Some(1.5),
        ..displays::Ask::default()
    };
    displays::configure(session.connect(), "HEADLESS-1", &ask, false);
    windows(session)
}

fn switcher(session: &Session) -> Vec<Running> {
    session.change_settings(|desktop| desktop.glass = true);
    let clients = windows(session);
    session.settle();
    session.key("Alt_L", KeyAction::Press);
    session.key("Tab", KeyAction::Tap);
    clients
}

fn rotated(session: &Session) -> Vec<Running> {
    let ask = displays::Ask {
        transform: Some(Transform::_90),
        ..displays::Ask::default()
    };
    displays::configure(session.connect(), "HEADLESS-1", &ask, false);
    windows(session)
}

#[test]
fn windows_frames_and_shadows_match() {
    same_as_picture("windows", windows);
}

#[test]
fn glass_matches() {
    same_as_picture("glass", glass);
}

#[test]
fn the_overview_matches() {
    same_as_picture("overview", overview);
}

#[test]
fn colour_conversion_matches() {
    same_as_picture("converted", converted);
}

#[test]
fn the_loupe_matches() {
    same_as_picture("loupe", loupe);
}

#[test]
fn a_scaled_output_matches() {
    same_as_picture("scaled", scaled);
}

#[test]
fn the_switcher_matches() {
    same_as_picture("switcher", switcher);
}

#[test]
fn a_rotated_output_matches() {
    same_as_picture("rotated", rotated);
}
