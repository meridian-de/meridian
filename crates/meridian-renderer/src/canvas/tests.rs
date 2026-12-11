mod cards;
mod compositing;

use std::{cell::RefCell, time::Instant};

use meridian_canvas::{
    Channel, Group, NodeData, NodeId, Point as At, Rect, Rectangle as Filled, Shadow, Sticky, Text,
};

use super::{
    Painting, Spot, elements,
    model::{self, Model, Resources},
};
use crate::{
    OutputElement,
    geometry::{Point, Rectangle, Scale, Size, Transform},
    gpu::{self, testing::Gpu},
    icon::Icons,
    raster::Rasterizer,
    scene,
    target::Target,
    text::Glyphs,
};

// A display large enough for a canvas of `clipped` at scale 2.
const DISPLAY: (i32, i32) = (1200, 1200);

fn clipped() -> Model {
    let id = |number| NodeId(std::num::NonZeroU32::new(number).expect("not zero"));
    let all = Rect {
        x: 0.0,
        y: 0.0,
        width: 600.0,
        height: 600.0,
    };
    let half = |x, color| {
        NodeData::Rectangle(Filled {
            rect: Rect {
                x,
                width: 300.0,
                ..all
            },
            radii: [0.0; 4],
            color,
            bottom: None,
            border: None,
        })
    };
    let group = Group {
        clip: Some(meridian_canvas::Clip {
            rect: all,
            radii: [16.0; 4],
            fade: At { x: 0.0, y: 0.0 },
        }),
        ..Group::default()
    };
    let mut model = Model::default();
    let mut effects = Vec::new();
    for edit in [
        meridian_canvas::Edit::Size {
            width: 600,
            height: 600,
        },
        meridian_canvas::Edit::Node {
            id: id(1),
            node: NodeData::Group(group),
        },
        meridian_canvas::Edit::Node {
            id: id(2),
            node: half(0.0, [1.0, 0.0, 0.0, 1.0]),
        },
        meridian_canvas::Edit::Node {
            id: id(3),
            node: half(300.0, [0.0, 0.0, 1.0, 1.0]),
        },
        meridian_canvas::Edit::Children {
            group: id(1),
            children: vec![id(2), id(3)],
        },
        meridian_canvas::Edit::Root(Some(id(1))),
    ] {
        model.tree.apply(edit, &mut effects).expect("applied");
    }
    model
}

fn shown(gpu: &mut Gpu, elements: Vec<OutputElement>) -> Vec<u8> {
    let texture = gpu::texture(&mut gpu.renderer, "test", DISPLAY).expect("a texture");
    scene::draw_into(
        &mut gpu.renderer,
        &texture,
        elements,
        Size::from(DISPLAY),
        Transform::Normal,
        [0.0; 4],
    )
    .expect("drawn");
    crate::gpu::testing::read(
        &mut gpu.renderer,
        &texture,
        Rectangle::from_size(Size::from(DISPLAY)),
    )
    .expect("read back")
    .pixels
}

#[test]
fn a_canvas_drawn_alone_between_a_displays_frame_and_its_drawing_leaves_the_frame_as_built() {
    let mut gpu = Gpu::any().expect("a GPU");
    let (glyphs, icons, raster) = (Glyphs::default(), Icons::default(), RefCell::default());
    let painting = |display| Painting {
        now: Instant::now(),
        target: &Target::SDR,
        area: None,
        glyphs: &glyphs,
        icons: &icons,
        raster: &raster,
        shape: None,
        stretch: Scale::from(1.0),
        display,
    };
    let spot = |scale: f64, origin: f64| Spot {
        origin: Point::from((origin, origin)),
        scale: Scale::from(scale),
        alpha: 1.0,
    };
    let resources = Resources::default();
    let mut alone = clipped();
    let at = spot(2.0, 0.0);
    let frame = elements(
        &mut alone,
        &resources,
        &mut gpu.renderer,
        at,
        painting(true),
    );
    let expected = shown(&mut gpu, frame);

    for drawn_alone in [spot(1.0, 0.0), spot(2.0, 0.5)] {
        let mut model = clipped();
        let frame = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at,
            painting(true),
        );
        elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            drawn_alone,
            painting(false),
        );
        assert!(
            shown(&mut gpu, frame) == expected,
            "the frame shows what the canvas drawn alone at {drawn_alone:?} drew"
        );
    }
}

fn scrolled(scrolled: f32) -> Model {
    let id = |number| NodeId(std::num::NonZeroU32::new(number).expect("not zero"));
    let view = Group {
        translation: At { x: 0.0, y: 50.0 },
        clip: Some(meridian_canvas::Clip {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 300.0,
                height: 400.0,
            },
            radii: [0.0; 4],
            fade: At { x: 0.0, y: 24.0 },
        }),
        ..Group::default()
    };
    let rows: Vec<NodeId> = (0..30).map(|row| id(3 + row)).collect();
    let mut edits = vec![
        meridian_canvas::Edit::Size {
            width: 300,
            height: 500,
        },
        meridian_canvas::Edit::Node {
            id: id(1),
            node: NodeData::Group(view),
        },
        meridian_canvas::Edit::Node {
            id: id(2),
            node: NodeData::Group(content(scrolled)),
        },
        meridian_canvas::Edit::Node {
            id: id(40),
            node: NodeData::Group(Group {
                clip: Some(meridian_canvas::Clip {
                    rect: Rect {
                        x: 10.0,
                        y: 0.0,
                        width: 280.0,
                        height: 1974.0,
                    },
                    radii: [12.0; 4],
                    fade: At { x: 0.0, y: 0.0 },
                }),
                ..Group::default()
            }),
        },
    ];
    for (row, &node) in rows.iter().enumerate() {
        let shade = row as f32 / 30.0;
        edits.push(meridian_canvas::Edit::Node {
            id: node,
            node: NodeData::Rectangle(Filled {
                rect: Rect {
                    x: 10.0,
                    y: row as f32 * 66.0,
                    width: 280.0,
                    height: 60.0,
                },
                radii: [8.0; 4],
                color: [shade, 0.0, 1.0 - shade, 1.0],
                bottom: None,
                border: None,
            }),
        });
    }
    edits.extend([
        meridian_canvas::Edit::Children {
            group: id(40),
            children: rows,
        },
        meridian_canvas::Edit::Children {
            group: id(2),
            children: vec![id(40)],
        },
        meridian_canvas::Edit::Children {
            group: id(1),
            children: vec![id(2)],
        },
        meridian_canvas::Edit::Root(Some(id(1))),
    ]);
    let mut model = Model::default();
    let mut effects = Vec::new();
    for edit in edits {
        model.tree.apply(edit, &mut effects).expect("applied");
    }
    model
}

fn content(scrolled: f32) -> Group {
    Group {
        translation: At {
            x: 0.0,
            y: -scrolled,
        },
        clip: Some(meridian_canvas::Clip {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 300.0,
                height: 1974.0,
            },
            radii: [0.0; 4],
            fade: At { x: 0.0, y: 0.0 },
        }),
        ..Group::default()
    }
}

fn pictures(elements: &[OutputElement]) -> Vec<(*const scene::History, u64)> {
    elements
        .iter()
        .filter_map(|element| match &element.draw {
            scene::Draw::Texture(sampled)
            | scene::Draw::Effect {
                input: scene::Input::Texture(sampled),
                ..
            } => sampled
                .content
                .as_ref()
                .map(|content| (std::rc::Rc::as_ptr(&content.history), content.count)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_scroll_view_shows_its_content_from_tiles_drawn_before_as_it_scrolls() {
    let mut gpu = Gpu::any().expect("a GPU");
    let (glyphs, icons, raster) = (Glyphs::default(), Icons::default(), RefCell::default());
    let painting = Painting {
        now: Instant::now(),
        target: &Target::SDR,
        area: None,
        glyphs: &glyphs,
        icons: &icons,
        raster: &raster,
        shape: None,
        stretch: Scale::from(1.0),
        display: true,
    };
    let spot = Spot {
        origin: Point::from((0.0, 0.0)),
        scale: Scale::from(2.0),
        alpha: 1.0,
    };
    let resources = Resources::default();
    let mut model = scrolled(0.0);
    let mut seen = Vec::new();
    let mut last = Vec::new();
    for step in 0..12 {
        let moved = meridian_canvas::Edit::Node {
            id: NodeId(std::num::NonZeroU32::new(2).expect("not zero")),
            node: NodeData::Group(content(40.0 + step as f32 * 7.5)),
        };
        model.tree.apply(moved, &mut Vec::new()).expect("applied");
        last = elements(&mut model, &resources, &mut gpu.renderer, spot, painting);
        seen.push(pictures(&last));
    }
    // Moved by whole pixels, the tiles drawn are shown again; one is
    // drawn only as more of the content comes into the view.
    let drawn_again: usize = seen
        .windows(2)
        .map(|pair| {
            pair[1]
                .iter()
                .filter(|picture| !pair[0].contains(picture))
                .count()
        })
        .sum();
    assert!(
        drawn_again <= 2,
        "{drawn_again} pictures drawn again in 11 steps"
    );
    let mut fresh = scrolled(40.0 + 11.0 * 7.5);
    let expected = elements(&mut fresh, &resources, &mut gpu.renderer, spot, painting);
    assert!(
        shown(&mut gpu, last) == shown(&mut gpu, expected),
        "scrolled, it shows what it shows drawn there at once"
    );
}

fn headed(scrolled_by: f32, until: f32) -> Model {
    let mut model = scrolled(scrolled_by);
    let edits = [
        meridian_canvas::Edit::Node {
            id: node_id(50),
            node: NodeData::Group(Group {
                sticky: Some(Sticky { top: 0.0, until }),
                ..Group::default()
            }),
        },
        meridian_canvas::Edit::Node {
            id: node_id(51),
            node: NodeData::Rectangle(Filled {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 300.0,
                    height: 30.0,
                },
                radii: [0.0; 4],
                color: [1.0, 0.0, 0.0, 1.0],
                bottom: None,
                border: None,
            }),
        },
        meridian_canvas::Edit::Children {
            group: node_id(50),
            children: vec![node_id(51)],
        },
        meridian_canvas::Edit::Children {
            group: node_id(2),
            children: vec![node_id(40), node_id(50)],
        },
    ];
    for edit in edits {
        model.tree.apply(edit, &mut Vec::new()).expect("applied");
    }
    model
}

#[test]
fn a_sticky_heading_stays_at_the_top_of_its_scroll_view_until_its_part_goes_by() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let painting = painting_at(Instant::now(), &drawing);
    let resources = Resources::default();
    // The view's top is 50 down; red there is the heading.
    let red_at_top = |pixels: &[u8]| {
        let at = (60 * DISPLAY.0 as usize + 150) * 4;
        pixels[at..at + 3] == [255, 0, 0]
    };
    let mut model = headed(0.0, 600.0);
    // Drawn again as it was, every tile kept, it still shows.
    for _ in 0..2 {
        let still = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting,
        );
        assert!(
            red_at_top(&shown(&mut gpu, still)),
            "the heading left with its tiles kept"
        );
    }
    let mut seen = Vec::new();
    let mut last = Vec::new();
    for step in 0..12 {
        let moved = meridian_canvas::Edit::Node {
            id: node_id(2),
            node: NodeData::Group(content(40.0 + step as f32 * 7.5)),
        };
        model.tree.apply(moved, &mut Vec::new()).expect("applied");
        last = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting,
        );
        seen.push(pictures(&last));
    }
    assert!(
        red_at_top(&shown(&mut gpu, last)),
        "the heading left the top"
    );
    // The tiles the content is drawn in are shown again as the heading
    // moves over them.
    let drawn_again: usize = seen
        .windows(2)
        .map(|pair| {
            pair[1]
                .iter()
                .filter(|picture| !pair[0].contains(picture))
                .count()
        })
        .sum();
    assert!(
        drawn_again <= 2,
        "{drawn_again} pictures drawn again in 11 steps"
    );
    let mut past = headed(700.0, 600.0);
    let gone = elements(&mut past, &resources, &mut gpu.renderer, at_one(), painting);
    assert!(
        !red_at_top(&shown(&mut gpu, gone)),
        "the heading outstayed its part"
    );
    // Far from where it lies, past the tiles in sight, it shows all the
    // same.
    let mut far = headed(1200.0, 1500.0);
    let kept = elements(&mut far, &resources, &mut gpu.renderer, at_one(), painting);
    assert!(
        red_at_top(&shown(&mut gpu, kept)),
        "the heading was left out far down"
    );
}

fn node_id(number: u32) -> NodeId {
    NodeId(std::num::NonZeroU32::new(number).expect("not zero"))
}

fn tree(edits: Vec<meridian_canvas::Edit>, children: Vec<NodeId>) -> Model {
    let mut model = Model::default();
    let whole = [
        meridian_canvas::Edit::Size {
            width: 300,
            height: 400,
        },
        meridian_canvas::Edit::Node {
            id: node_id(1),
            node: NodeData::Group(Group::default()),
        },
    ];
    let top = [
        meridian_canvas::Edit::Children {
            group: node_id(1),
            children,
        },
        meridian_canvas::Edit::Root(Some(node_id(1))),
    ];
    for edit in whole.into_iter().chain(edits).chain(top) {
        model.tree.apply(edit, &mut Vec::new()).expect("applied");
    }
    model
}

fn listed(rows: std::ops::Range<u32>, scrolled: f32) -> Model {
    let mut edits = vec![meridian_canvas::Edit::Node {
        id: node_id(2),
        node: NodeData::Group(Group {
            translation: At {
                x: 0.0,
                y: -scrolled,
            },
            ..Group::default()
        }),
    }];
    for row in rows.clone() {
        let shade = (row % 10) as f32 / 10.0;
        edits.push(meridian_canvas::Edit::Node {
            id: node_id(10 + row),
            node: NodeData::Rectangle(Filled {
                rect: Rect {
                    x: 10.0,
                    y: row as f32 * 66.0,
                    width: 280.0,
                    height: 60.0,
                },
                radii: [8.0; 4],
                color: [shade, 0.5, 1.0 - shade, 1.0],
                bottom: None,
                border: None,
            }),
        });
    }
    edits.push(meridian_canvas::Edit::Children {
        group: node_id(2),
        children: rows.map(|row| node_id(10 + row)).collect(),
    });
    tree(edits, vec![node_id(2)])
}

fn painting_at(
    now: Instant,
    (glyphs, icons, raster): &(Glyphs, Icons, RefCell<Rasterizer>),
) -> Painting<'_> {
    Painting {
        now,
        target: &Target::SDR,
        area: None,
        glyphs,
        icons,
        raster,
        shape: None,
        stretch: Scale::from(1.0),
        display: true,
    }
}

fn at_one() -> Spot {
    Spot {
        origin: Point::from((0.0, 0.0)),
        scale: Scale::from(1.0),
        alpha: 1.0,
    }
}

#[test]
fn a_long_list_builds_only_the_rows_in_sight_wherever_it_is_moved() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();
    let mut model = listed(0..200, 0.0);
    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    assert!(drawn.len() <= 7, "{} rows built", drawn.len());

    let moved = meridian_canvas::Edit::Node {
        id: node_id(2),
        node: NodeData::Group(Group {
            translation: At { x: 0.0, y: -3000.0 },
            ..Group::default()
        }),
    };
    model.tree.apply(moved, &mut Vec::new()).expect("moved");
    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    let expected = elements(
        &mut listed(45..53, 3000.0),
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    assert!(
        shown(&mut gpu, drawn) == shown(&mut gpu, expected),
        "moved by an edit, it shows the rows moved into sight"
    );

    let mut bytes = Vec::new();
    meridian_canvas::Edit::Animate(meridian_canvas::Animation {
        node: node_id(2),
        channel: Channel::Translation,
        target: [0.0, -1000.0, 0.0, 0.0],
        velocity: None,
        curve: meridian_canvas::Curve::Spring { response: 1.0 },
        cookie: 0,
    })
    .write(&mut bytes);
    model.apply(&bytes, now, model::Pace::default());
    let later = now + std::time::Duration::from_millis(150);
    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(later, &drawing),
    );
    let content = &model.tree.get(node_id(2)).expect("the list").data;
    let NodeData::Group(group) = &*model.shown(node_id(2), content, later) else {
        panic!("the list is a group");
    };
    let scrolled = -group.translation.y;
    assert!(scrolled > 1000.0 && scrolled < 3000.0, "{scrolled}");
    let first = (scrolled / 66.0) as u32;
    let expected = elements(
        &mut listed(first..first + 8, scrolled),
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(later, &drawing),
    );
    assert!(
        shown(&mut gpu, drawn) == shown(&mut gpu, expected),
        "on its way, it shows the rows it moves into sight"
    );
}

fn below(down: f32, row: f32) -> Vec<meridian_canvas::Edit> {
    vec![
        meridian_canvas::Edit::Node {
            id: node_id(2),
            node: NodeData::Group(Group {
                translation: At { x: 0.0, y: down },
                ..Group::default()
            }),
        },
        meridian_canvas::Edit::Node {
            id: node_id(3),
            node: NodeData::Rectangle(Filled {
                rect: Rect {
                    x: 10.0,
                    y: row,
                    width: 100.0,
                    height: 60.0,
                },
                radii: [0.0; 4],
                color: [1.0, 1.0, 1.0, 1.0],
                bottom: None,
                border: None,
            }),
        },
    ]
}

#[test]
fn a_group_out_of_sight_shows_what_comes_into_sight_in_it() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();
    // In a group of its own, which is not drawn but for what is in it.
    let held = |down, row| {
        let mut edits = below(down, row);
        edits.extend([
            meridian_canvas::Edit::Node {
                id: node_id(4),
                node: NodeData::Group(Group::default()),
            },
            meridian_canvas::Edit::Children {
                group: node_id(2),
                children: vec![node_id(3)],
            },
            meridian_canvas::Edit::Children {
                group: node_id(4),
                children: vec![node_id(2)],
            },
        ]);
        tree(edits, vec![node_id(4)])
    };
    let mut drawn_at = |model: &mut Model, at| {
        elements(
            model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(at, &drawing),
        )
        .len()
    };

    let mut model = held(0.0, 1000.0);
    assert_eq!(drawn_at(&mut model, now), 0);
    let [_, row] = below(0.0, 100.0).try_into().expect("a group and a row");
    model.tree.apply(row, &mut Vec::new()).expect("moved");
    assert_eq!(drawn_at(&mut model, now), 1, "a row moved up into sight");

    let mut model = held(1000.0, 0.0);
    let mut bytes = Vec::new();
    meridian_canvas::Edit::Animate(meridian_canvas::Animation {
        node: node_id(2),
        channel: Channel::Translation,
        target: [0.0, 0.0, 0.0, 0.0],
        velocity: None,
        curve: meridian_canvas::Curve::Spring { response: 1.0 },
        cookie: 0,
    })
    .write(&mut bytes);
    model.apply(&bytes, now, model::Pace::default());
    assert_eq!(drawn_at(&mut model, now), 0);
    let later = now + std::time::Duration::from_millis(700);
    let group = &model.tree.get(node_id(2)).expect("the group").data;
    let NodeData::Group(group) = &*model.shown(node_id(2), group, later) else {
        panic!("a group");
    };
    assert!(group.translation.y < 340.0, "{}", group.translation.y);
    assert_eq!(
        drawn_at(&mut model, later),
        1,
        "a group on its way into sight"
    );
}

#[test]
fn shadows_cast_into_sight_from_outside_it_are_drawn() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let black = [0.0, 0.0, 0.0, 1.0];
    let above = |x, height| Rect {
        x,
        y: -10.0 - height,
        width: 100.0,
        height,
    };
    let mut model = tree(
        vec![
            meridian_canvas::Edit::Node {
                id: node_id(2),
                node: NodeData::Shadow(Shadow {
                    rect: above(20.0, 100.0),
                    radii: [0.0; 4],
                    offset: At { x: 0.0, y: 0.0 },
                    blur: 160.0,
                    spread: 0.0,
                    color: black,
                    inset: false,
                }),
            },
            meridian_canvas::Edit::Node {
                id: node_id(3),
                node: NodeData::Group(Group {
                    shadows: vec![meridian_canvas::DropShadow {
                        offset: At { x: 0.0, y: 60.0 },
                        blur: 0.0,
                        color: black,
                    }],
                    ..Group::default()
                }),
            },
            meridian_canvas::Edit::Node {
                id: node_id(4),
                node: NodeData::Rectangle(Filled {
                    rect: above(160.0, 40.0),
                    radii: [0.0; 4],
                    color: [1.0, 1.0, 1.0, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
            meridian_canvas::Edit::Children {
                group: node_id(3),
                children: vec![node_id(4)],
            },
        ],
        vec![node_id(2), node_id(3)],
    );
    let drawn = elements(
        &mut model,
        &Resources::default(),
        &mut gpu.renderer,
        at_one(),
        painting_at(Instant::now(), &drawing),
    );
    let pixels = shown(&mut gpu, drawn);
    let alpha = |x: usize, y: usize| pixels[(y * DISPLAY.0 as usize + x) * 4 + 3];
    assert!(alpha(70, 10) > 0, "the blur of a shadow above reaches down");
    assert!(alpha(210, 30) > 200, "a group above casts its shadow down");
}

fn written(resources: &mut Resources) -> (u32, NodeData) {
    use skrifa::MetadataProvider;

    const SANS: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../meridian-testing/fonts/InterVariable.ttf"
    );
    let font_data = if std::path::Path::new(SANS).is_file() {
        let bytes = std::fs::read(SANS).expect("the tests' font");
        meridian_text::FontData::new(meridian_text::Blob::from(bytes), 0)
    } else {
        assert!(
            !std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
                .is_file(),
            "missing workspace test font at {SANS}"
        );
        let mut typesetter = meridian_text::Typesetter::default();
        typesetter
            .set("Keyboard", &meridian_text::Font::BODY, None)
            .runs
            .into_iter()
            .next()
            .expect("a fallback system sans run")
            .font
    };
    let face = crate::face::Face::of(&font_data, &[]).expect("a face");
    let glyphs = "Keyboard"
        .chars()
        .zip(0..)
        .map(|(letter, at)| meridian_canvas::Glyph {
            id: face.font().charmap().map(letter).expect("a glyph").to_u32(),
            offset: At {
                x: at as f32 * 9.0,
                y: 0.0,
            },
        })
        .collect();
    resources.set_font(1, std::sync::Arc::new(face));
    let text = NodeData::Text(Text {
        origin: At { x: 40.0, y: 120.0 },
        font: meridian_canvas::FontId(1),
        size: 15.0,
        color: [0.0, 0.0, 0.0, 1.0],
        skew: 0.0,
        embolden: false,
        glyphs,
    });
    (60, text)
}

#[test]
fn a_scroll_view_at_rest_fades_as_it_did() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();
    let mut model = scrolled(40.0);
    let mut frames = Vec::new();
    for _ in 0..3 {
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        frames.push(shown(&mut gpu, drawn));
    }
    assert!(frames[0] == frames[1] && frames[1] == frames[2]);
}

fn static_glass_model(resources: &mut Resources) -> Model {
    use meridian_canvas::Edit;

    let (_, text) = written(resources);
    let glass = NodeData::Glass(meridian_canvas::Glass {
        rect: Rect {
            x: 10.0,
            y: 10.0,
            width: 120.0,
            height: 80.0,
        },
        radii: [12.0; 4],
        opacity: 1.0,
        contrast: meridian_canvas::Contrast::Dark,
        frost: 1,
        fade: 0.0,
    });
    let mut model = tree(
        vec![
            Edit::Node {
                id: node_id(2),
                node: NodeData::Rectangle(Filled {
                    rect: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 240.0,
                        height: 180.0,
                    },
                    radii: [0.0; 4],
                    color: [0.2, 0.4, 0.6, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
            Edit::Node {
                id: node_id(3),
                node: glass,
            },
            Edit::Node {
                id: node_id(4),
                node: text,
            },
        ],
        vec![node_id(2), node_id(3), node_id(4)],
    );
    model.gauge = Some(model::Marked::new(Rectangle::new(
        (0.0, 0.0).into(),
        (40.0, 20.0).into(),
    )));
    model.tint = Some(model::Marked::new(Rectangle::new(
        (20.0, 10.0).into(),
        (50.0, 30.0).into(),
    )));
    model
}

#[test]
fn static_canvas_elements_cache_reuses_and_restores_glass_and_marks() {
    use std::time::Duration;

    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let mut resources = Resources::default();
    let mut model = static_glass_model(&mut resources);
    let now = Instant::now();

    let first = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    assert!(
        model.pictures.elements.is_none(),
        "first frame only records key before 2-frame promotion"
    );
    assert!(model.pictures.last_elements_key.is_some());

    let second = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now + Duration::from_millis(8), &drawing),
    );
    let cached_key = model
        .pictures
        .elements
        .as_ref()
        .expect("second identical resting frame promotes elements cache")
        .key;
    assert_eq!(model.glass.len(), 1);
    let expected_glass_id = model.glass[0].id;
    let expected_gauge = model.gauge.expect("gauge").placed;
    let expected_tint = model.tint.expect("tint").placed;
    assert!(expected_gauge.is_some() && expected_tint.is_some());

    model.glass.clear();
    model.gauge.as_mut().expect("gauge").placed = None;
    model.tint.as_mut().expect("tint").placed = None;
    let third = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now + Duration::from_millis(16), &drawing),
    );
    assert_eq!(
        model.pictures.elements.as_ref().expect("cache hit").key,
        cached_key
    );
    assert_eq!(first.len(), third.len());
    assert_eq!(model.glass.len(), 1);
    assert_eq!(model.glass[0].id, expected_glass_id);
    assert_eq!(model.gauge.expect("gauge").placed, expected_gauge);
    assert_eq!(model.tint.expect("tint").placed, expected_tint);
    assert_eq!(shown(&mut gpu, second), shown(&mut gpu, third));

    model.clear_pictures();
    assert!(model.pictures.elements.is_none());
    assert!(model.pictures.last_elements_key.is_none());
}

#[test]
fn static_canvas_elements_cache_invalidates_on_edits_and_inputs() {
    use meridian_canvas::Edit;

    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let mut resources = Resources::default();
    let mut model = static_glass_model(&mut resources);
    let now = Instant::now();
    let draw = |model: &mut Model, renderer: &mut meridian_vulkan::Renderer, spot: Spot| {
        elements(
            model,
            &resources,
            renderer,
            spot,
            painting_at(now, &drawing),
        )
    };
    let promote = |model: &mut Model, renderer: &mut meridian_vulkan::Renderer, spot: Spot| {
        let _ = draw(model, renderer, spot);
        assert!(model.pictures.elements.is_none());
        draw(model, renderer, spot)
    };

    let base = promote(&mut model, &mut gpu.renderer, at_one());
    let base_key = model.pictures.elements.as_ref().expect("cached").key;

    let mut edit_bytes = Vec::new();
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 240.0,
        height: 180.0,
    };
    Edit::Node {
        id: node_id(2),
        node: NodeData::Rectangle(Filled {
            rect,
            radii: [0.0; 4],
            color: [0.8, 0.1, 0.2, 1.0],
            bottom: None,
            border: None,
        }),
    }
    .write(&mut edit_bytes);
    model.apply(&edit_bytes, now, model::Pace::default());
    assert!(model.pictures.elements.is_none() && model.pictures.last_elements_key.is_none());
    let edited = promote(&mut model, &mut gpu.renderer, at_one());
    let edited_key = model.pictures.elements.as_ref().expect("re-cached").key;
    assert_ne!(edited_key.root_changed, base_key.root_changed);
    assert_ne!(shown(&mut gpu, base), shown(&mut gpu, edited));

    for step in 1..=3 {
        let moving = Spot {
            origin: Point::from((f64::from(step) * 4.0, 0.0)),
            alpha: 0.5,
            ..at_one()
        };
        let _ = draw(&mut model, &mut gpu.renderer, moving);
        assert!(
            model.pictures.elements.is_none(),
            "changing keys each frame must not promote into elements cache"
        );
    }

    let shifted = Spot {
        origin: Point::from((12.0, 0.0)),
        alpha: 0.5,
        ..at_one()
    };
    let _ = draw(&mut model, &mut gpu.renderer, shifted);
    let shifted_key = model.pictures.elements.as_ref().expect("shifted key").key;
    assert_ne!(shifted_key.origin, edited_key.origin);
    assert_ne!(shifted_key.alpha, edited_key.alpha);

    drawing.0.prepare(crate::text::Hinting::None);
    let _ = promote(&mut model, &mut gpu.renderer, shifted);
    let hinting_key = model.pictures.elements.as_ref().expect("hinting key").key;
    assert_ne!(hinting_key.glyphs, shifted_key.glyphs);

    drawing.1.set_accent(0x0011_2233);
    let _ = promote(&mut model, &mut gpu.renderer, shifted);
    let icon_key = model.pictures.elements.as_ref().expect("icon key").key;
    assert_ne!(icon_key.icons, hinting_key.icons);
}

#[test]
fn static_canvas_elements_cache_bypasses_while_animating() {
    use std::time::Duration;

    use meridian_canvas::{Animation, Curve, Edit};

    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let mut resources = Resources::default();
    let mut model = static_glass_model(&mut resources);
    let now = Instant::now();

    for _ in 0..2 {
        let _ = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
    }
    assert!(model.pictures.elements.is_some());

    let mut anim_bytes = Vec::new();
    Edit::Animate(Animation {
        node: node_id(1),
        channel: Channel::Translation,
        target: [30.0, 0.0, 0.0, 0.0],
        velocity: None,
        curve: Curve::Spring { response: 0.3 },
        cookie: 0,
    })
    .write(&mut anim_bytes);
    model.apply(&anim_bytes, now, model::Pace::default());
    let _ = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now + Duration::from_millis(16), &drawing),
    );
    assert!(
        model.pictures.elements.is_none(),
        "animating canvas must bypass elements cache"
    );
    assert!(model.pictures.last_elements_key.is_none());

    model.settle(now + Duration::from_secs(5), |_| {});
    let _ = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now + Duration::from_secs(5), &drawing),
    );
    assert!(model.pictures.elements.is_none());
    let _ = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(
            now + Duration::from_secs(5) + Duration::from_millis(8),
            &drawing,
        ),
    );
    assert!(
        model.pictures.elements.is_some(),
        "settled canvas promotes elements cache on second identical frame"
    );
}
