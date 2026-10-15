//! The same scenes drawn with GLES and with Vulkan, which must show the
//! same pixels but for rounding: windows with their frames and shadows,
//! glass, the overview, color conversion, the color picker's loupe and a
//! scaled output.

mod support;

use meridian::{
    config::RendererKind,
    control::{Image, Request, Switch},
};
use smithay::utils::Size;

use support::{
    Session, Solid, displays,
    glass::meridian_glass_v1::Contrast,
    solid::{ColorSpace, Decorations, Running},
};

const ROUNDING: u8 = 3;
const EDGES: usize = 3;
const MOST: u8 = 40;

type Scene = fn(&Session) -> Vec<Running>;

fn shot(renderer: RendererKind, scene: Scene) -> Image {
    let session = Session::configured(|config| {
        config.renderer = renderer;
        config.output_size = Some(Size::from((800, 500)));
    });
    let _clients = scene(&session);
    session.settle();
    session.screenshot()
}

fn same_on_both(name: &str, scene: Scene) {
    let gles = shot(RendererKind::Gles, scene);
    let vulkan = shot(RendererKind::Vulkan, scene);
    assert_eq!((gles.width, gles.height), (vulkan.width, vulkan.height));
    let differences: Vec<u8> = gles
        .pixels
        .chunks_exact(4)
        .zip(vulkan.pixels.chunks_exact(4))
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
    let directory = std::env::temp_dir().join("meridian-renderers");
    std::fs::create_dir_all(&directory).expect("a directory for the pictures");
    let (width, height) = (gles.width, gles.height);
    let at = |x: u32, y: u32| ((y * width + x) * 4) as usize;
    for (suffix, image) in [("gles", &gles), ("vulkan", &vulkan)] {
        support::write_png(
            &directory.join(format!("{name}-{suffix}.png")),
            width,
            height,
            |x, y| {
                let pixel = &image.pixels[at(x, y)..at(x, y) + 3];
                [pixel[0], pixel[1], pixel[2], 255]
            },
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

#[test]
fn windows_frames_and_shadows_match() {
    same_on_both("windows", windows);
}

#[test]
fn glass_matches() {
    same_on_both("glass", glass);
}

#[test]
fn the_overview_matches() {
    same_on_both("overview", overview);
}

#[test]
fn colour_conversion_matches() {
    same_on_both("converted", converted);
}

#[test]
fn the_loupe_matches() {
    same_on_both("loupe", loupe);
}

#[test]
fn a_scaled_output_matches() {
    same_on_both("scaled", scaled);
}
