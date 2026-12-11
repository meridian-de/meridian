//! Scenes drawn as the pictures stored beside this file show them, but for
//! rounding: windows with their frames and shadows, glass, the overview,
//! color conversion, the color picker's loupe, Alt+Tab's switcher,
//! outputs scaled and turned, and a canvas of every kind of node. The pictures were first drawn by the GLES
//! renderer Meridian had before; with `MERIDIAN_WRITE_PICTURES` set, each
//! scene's picture is written anew from what is drawn now.

use crate::support;
use std::{num::NonZeroU32, path::PathBuf};

use meridian::control::{Image, KeyAction, Request, Switch};
use meridian::geometry::Size;
use meridian_canvas::{
    Border, Cap, Clip, Contrast as GlassContrast, DropShadow, Edit, FillRule, FontId, Glass, Glyph,
    Group, Icon, Image as Picture, ImageId, Join, NodeData, NodeId, Paint, Path, PathElement,
    Point, Rect, Rectangle, Shadow, Stroke, Text,
};
use skrifa::{FontRef, MetadataProvider, instance::LocationRef, instance::Size as Ppem};
use wayland_client::protocol::wl_output::Transform;

use support::{
    Session, Solid,
    canvas::Painted,
    displays,
    solid::{ColorSpace, Decorations, Running},
};

const ROUNDING: u8 = 3;
const EDGES: usize = 3;
const MOST: u8 = 40;

type Scene<T> = fn(&Session) -> T;

fn shot<T>(scene: Scene<T>) -> Image {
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

fn same_as_picture<T>(name: &str, scene: Scene<T>) {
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
        .as_chunks::<4>()
        .0
        .iter()
        .zip(drawn.pixels.as_chunks::<4>().0.iter())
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

type Panes = (Vec<Running>, Vec<Painted>);

fn glass(session: &Session) -> Panes {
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
    let mut panes = Vec::new();
    for (contrast, x, y) in [
        (GlassContrast::None, 60.0, 40.0),
        (GlassContrast::Dark, 300.0, 160.0),
        (GlassContrast::Light, 460.0, 300.0),
    ] {
        let mut painted = Painted::at_top_left(session.connect(), (800, 500));
        let id = NodeId(NonZeroU32::new(1).expect("a node"));
        painted.edit(&[
            Edit::Size {
                width: 800,
                height: 500,
            },
            Edit::Node {
                id,
                node: NodeData::Glass(Glass {
                    rect: rect(x, y, 300.0, 160.0),
                    radii: [30.0; 4],
                    opacity: 1.0,
                    contrast,
                    frost: 4,
                    fade: 0.0,
                }),
            },
            Edit::Root(Some(id)),
        ]);
        panes.push(painted);
    }
    (clients, panes)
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

const SANS: &str = meridian_testing::FONT;

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn at(x: f32, y: f32) -> Point {
    Point { x, y }
}

fn sans(line: &str, size: f32, origin: Point) -> NodeData {
    let data = std::fs::read(SANS).expect("the tests' font");
    let font = FontRef::new(&data).expect("a font");
    let metrics = font.glyph_metrics(Ppem::new(size), LocationRef::default());
    let mut pen = 0.0;
    let glyphs = line
        .chars()
        .filter_map(|character| font.charmap().map(character))
        .map(|glyph| {
            let placed = Glyph {
                id: glyph.to_u32(),
                offset: at(pen, 0.0),
            };
            pen += metrics.advance_width(glyph).unwrap_or_default();
            placed
        })
        .collect();
    NodeData::Text(Text {
        origin,
        font: FontId(1),
        size,
        color: [0.1, 0.1, 0.12, 1.0],
        skew: 0.0,
        embolden: false,
        glyphs,
    })
}

type Canvas = (Running, Painted, Vec<Box<dyn std::any::Any>>);

fn canvas(session: &Session) -> Canvas {
    let (behind, window) = session.open_window(
        Solid::new("behind", 0x30_A050)
            .decorations(Decorations::Client)
            .size(200, 150),
    );
    session.move_window(window.id, 320, 200);
    session.settle();
    let mut painted = Painted::at_top_left(session.connect(), (420, 320));
    let font = painted.font(1, SANS, &[]);
    // A checker of four pixels, stretched.
    let image = painted.image(1, &[0xFFE0_4040, 0xFFF0_F0F0, 0xFFF0_F0F0, 0xFF40_60E0], 2);
    let id = |n: u32| NodeId(NonZeroU32::new(n).expect("a node"));
    let mut edits = vec![
        Edit::Size {
            width: 420,
            height: 320,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Group(Group::default()),
        },
    ];
    edits.extend(
        canvas_nodes()
            .into_iter()
            .map(|(n, node)| Edit::Node { id: id(n), node }),
    );
    edits.push(Edit::Children {
        group: id(9),
        children: vec![id(10)],
    });
    edits.push(Edit::Children {
        group: id(1),
        children: [2, 3, 4, 5, 6, 7, 8, 9, 11].map(id).to_vec(),
    });
    edits.push(Edit::Root(Some(id(1))));
    painted.edit(&edits);
    (behind, painted, vec![Box::new(font), Box::new(image)])
}

fn canvas_nodes() -> Vec<(u32, NodeData)> {
    let mut nodes = card();
    nodes.extend(shapes());
    nodes
}

fn card() -> Vec<(u32, NodeData)> {
    let card = rect(30.0, 30.0, 170.0, 100.0);
    vec![
        (
            2,
            NodeData::Shadow(Shadow {
                rect: card,
                radii: [12.0; 4],
                offset: at(0.0, 6.0),
                blur: 16.0,
                spread: 0.0,
                color: [0.0, 0.0, 0.0, 0.4],
                inset: false,
            }),
        ),
        (
            3,
            NodeData::Rectangle(Rectangle {
                rect: card,
                radii: [12.0; 4],
                color: [1.0; 4],
                bottom: None,
                border: Some(Border {
                    width: 1.0,
                    color: [0.0, 0.0, 0.0, 0.15],
                }),
            }),
        ),
        (4, sans("Meridian canvas", 18.0, at(46.0, 66.0))),
        (
            5,
            NodeData::Icon(Icon {
                rect: rect(46.0, 84.0, 32.0, 32.0),
                names: vec!["battery-empty-symbolic".to_owned()],
                palette: [
                    [0.1, 0.1, 0.12, 1.0],
                    [0.2, 0.6, 0.3, 1.0],
                    [0.9, 0.6, 0.1, 1.0],
                    [0.9, 0.2, 0.2, 1.0],
                ],
            }),
        ),
        (
            6,
            NodeData::Icon(Icon {
                rect: rect(90.0, 84.0, 32.0, 32.0),
                names: vec!["folder-documents".to_owned()],
                palette: [[0.0, 0.0, 0.0, 1.0]; 4],
            }),
        ),
    ]
}

fn shapes() -> Vec<(u32, NodeData)> {
    vec![
        (
            7,
            NodeData::Path(Path {
                elements: vec![
                    PathElement::Move(at(300.0, 40.0)),
                    PathElement::Cubic(at(360.0, 0.0), at(400.0, 90.0), at(300.0, 130.0)),
                    PathElement::Cubic(at(200.0, 90.0), at(240.0, 0.0), at(300.0, 40.0)),
                    PathElement::Close,
                ],
                paint: Paint::Fill {
                    rule: FillRule::NonZero,
                    color: [0.25, 0.4, 0.9, 1.0],
                },
            }),
        ),
        (
            8,
            NodeData::Path(Path {
                elements: vec![
                    PathElement::Move(at(220.0, 160.0)),
                    PathElement::Quadratic(at(260.0, 120.0), at(300.0, 160.0)),
                    PathElement::Quadratic(at(340.0, 200.0), at(390.0, 160.0)),
                ],
                paint: Paint::Stroke(Stroke {
                    width: 6.0,
                    cap: Cap::Round,
                    join: Join::Round,
                    miter_limit: 4.0,
                    dashes: vec![14.0, 10.0],
                    dash_offset: 0.0,
                    color: [0.95, 0.55, 0.15, 1.0],
                }),
            }),
        ),
        (
            9,
            NodeData::Group(Group {
                translation: at(30.0, 170.0),
                opacity: 0.85,
                clip: Some(Clip {
                    rect: rect(0.0, 0.0, 160.0, 110.0),
                    radii: [18.0; 4],
                    fade: Point::default(),
                }),
                shadows: vec![DropShadow {
                    offset: at(4.0, 6.0),
                    blur: 12.0,
                    color: [0.0, 0.0, 0.0, 0.5],
                }],
                ..Group::default()
            }),
        ),
        (
            10,
            NodeData::Image(Picture {
                rect: rect(0.0, 0.0, 160.0, 110.0),
                image: ImageId(1),
                source: None,
                radii: [0.0; 4],
                blocks: 0,
                transform: meridian_canvas::Transform::Normal,
            }),
        ),
        (
            11,
            NodeData::Glass(Glass {
                rect: rect(250.0, 210.0, 140.0, 90.0),
                radii: [16.0; 4],
                opacity: 1.0,
                contrast: GlassContrast::Light,
                frost: 3,
                fade: 0.0,
            }),
        ),
    ]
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

#[test]
fn a_canvas_of_every_kind_of_node_matches() {
    same_as_picture("canvas", canvas);
}
