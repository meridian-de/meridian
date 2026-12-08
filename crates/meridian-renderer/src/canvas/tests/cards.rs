use std::{cell::RefCell, time::Instant};

use meridian_canvas::{
    Channel, Group, Image, NodeData, NodeId, Point as At, Rect, Rectangle as Filled,
};
use meridian_vulkan::Renderer;

use super::{DISPLAY, at_one, node_id, painting_at, shown, tree, written};
use crate::{
    canvas::{
        Spot, elements,
        model::{self, Model, Resources},
    },
    geometry::{Point, Rectangle, Size},
    gpu::testing::Gpu,
    icon::Icons,
    text::Glyphs,
};

fn card_row(row: u32, color: [f32; 4]) -> meridian_canvas::Edit {
    meridian_canvas::Edit::Node {
        id: node_id(10 + row),
        node: NodeData::Rectangle(Filled {
            rect: Rect {
                x: 20.0,
                y: row as f32 * 66.0 + 10.0,
                width: 260.0,
                height: 50.0,
            },
            radii: [0.0; 4],
            color,
            bottom: None,
            border: None,
        }),
    }
}

fn shade(row: u32) -> [f32; 4] {
    let shade = (row % 5) as f32 / 5.0;
    [shade, 1.0 - shade, 0.5, 1.0]
}

fn card(scrolled: f32, more: Vec<(u32, NodeData)>) -> Model {
    let mut edits = vec![
        moved_to(scrolled),
        meridian_canvas::Edit::Node {
            id: node_id(3),
            node: NodeData::Group(Group {
                clip: Some(meridian_canvas::Clip {
                    rect: Rect {
                        x: 10.0,
                        y: 0.0,
                        width: 280.0,
                        height: 40.0 * 66.0,
                    },
                    radii: [12.0; 4],
                    fade: At { x: 0.0, y: 0.0 },
                }),
                ..Group::default()
            }),
        },
    ];
    edits.extend((0..40).map(|row| card_row(row, shade(row))));
    let mut children: Vec<NodeId> = (0..40).map(|row| node_id(10 + row)).collect();
    for (number, node) in more {
        edits.push(meridian_canvas::Edit::Node {
            id: node_id(number),
            node,
        });
        children.push(node_id(number));
    }
    edits.extend([
        meridian_canvas::Edit::Children {
            group: node_id(3),
            children,
        },
        meridian_canvas::Edit::Children {
            group: node_id(2),
            children: vec![node_id(3)],
        },
    ]);
    tree(edits, vec![node_id(2)])
}

fn moved_to(scrolled: f32) -> meridian_canvas::Edit {
    meridian_canvas::Edit::Node {
        id: node_id(2),
        node: NodeData::Group(Group {
            translation: At {
                x: 0.0,
                y: -scrolled,
            },
            ..Group::default()
        }),
    }
}

#[test]
fn a_surface_moving_across_the_output_s_edge_moves_its_group_pictures_whole() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let mut model = tree(
        vec![
            meridian_canvas::Edit::Node {
                id: node_id(2),
                node: NodeData::Group(Group {
                    shadows: vec![meridian_canvas::DropShadow {
                        offset: At { x: 0.0, y: 8.0 },
                        blur: 12.0,
                        color: [0.0, 0.0, 0.0, 0.5],
                    }],
                    ..Group::default()
                }),
            },
            card_row(1, shade(1)),
            meridian_canvas::Edit::Children {
                group: node_id(2),
                children: vec![node_id(11)],
            },
        ],
        vec![node_id(2)],
    );
    let output = Rectangle::from_size(Size::from(DISPLAY));
    let mut at = |x: f64| {
        let mut painting = painting_at(Instant::now(), &drawing);
        painting.area = Some(output);
        let spot = Spot {
            origin: Point::from((x, 0.0)),
            ..at_one()
        };
        let drawn = elements(
            &mut model,
            &Resources::default(),
            &mut gpu.renderer,
            spot,
            painting,
        );
        drawn
            .iter()
            .map(|element| element.geometry)
            .collect::<Vec<_>>()
    };
    let partly_off = at(-150.0);
    let further_off = at(-180.0);
    assert!(!partly_off.is_empty());
    let moved: Vec<_> = partly_off
        .iter()
        .map(|place| Rectangle::new((place.loc.x - 30, place.loc.y).into(), place.size))
        .collect();
    assert_eq!(further_off, moved, "the same pictures, moved");
}

#[test]
fn a_card_shows_what_changed_in_it_in_sight_or_out_of_it() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();
    let mut pixels_of = |model: &mut Model| {
        let drawn = elements(
            model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        shown(&mut gpu, drawn)
    };
    let mut model = card(0.0, Vec::new());
    // Its second tile drawn, then kept out of sight.
    for scrolled in [0.0, 300.0, 0.0] {
        model
            .tree
            .apply(moved_to(scrolled), &mut Vec::new())
            .expect("moved");
        pixels_of(&mut model);
    }
    let red = [1.0, 0.0, 0.0, 1.0];
    let blue = [0.0, 0.0, 1.0, 1.0];
    model
        .tree
        .apply(card_row(3, red), &mut Vec::new())
        .expect("set");
    model
        .tree
        .apply(card_row(10, blue), &mut Vec::new())
        .expect("set");
    let mut fresh = card(0.0, vec![]);
    fresh
        .tree
        .apply(card_row(3, red), &mut Vec::new())
        .expect("set");
    fresh
        .tree
        .apply(card_row(10, blue), &mut Vec::new())
        .expect("set");
    assert!(
        pixels_of(&mut model) == pixels_of(&mut fresh),
        "a row in sight changed"
    );
    model
        .tree
        .apply(moved_to(300.0), &mut Vec::new())
        .expect("moved");
    fresh
        .tree
        .apply(moved_to(300.0), &mut Vec::new())
        .expect("moved");
    let mut drawn_once = card(300.0, vec![]);
    drawn_once
        .tree
        .apply(card_row(3, red), &mut Vec::new())
        .expect("set");
    drawn_once
        .tree
        .apply(card_row(10, blue), &mut Vec::new())
        .expect("set");
    let expected = pixels_of(&mut drawn_once);
    assert!(
        pixels_of(&mut model) == expected,
        "a row changed out of sight comes into it"
    );
}

#[test]
fn a_card_shows_an_image_it_holds_as_the_image_changes() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let now = Instant::now();
    let image = NodeData::Image(Image {
        rect: Rect {
            x: 40.0,
            y: 100.0,
            width: 80.0,
            height: 80.0,
        },
        image: meridian_canvas::ImageId(1),
        source: None,
        radii: [0.0; 4],
        blocks: 0,
        transform: meridian_canvas::Transform::Normal,
    });
    let filled =
        |renderer: &mut Renderer, resources: &mut Resources, [blue, green, red]: [u8; 3]| {
            let pixels: Vec<u8> = [blue, green, red, 255].repeat(16 * 16);
            let texture = renderer
                .import_memory(
                    &pixels,
                    drm_fourcc::DrmFourcc::Argb8888 as u32,
                    (16, 16),
                    64,
                    false,
                )
                .expect("an image");
            resources.set_image(
                1,
                model::Image {
                    texture,
                    held: None,
                    content: None,
                },
            );
        };
    let mut resources = Resources::default();
    filled(&mut gpu.renderer, &mut resources, [0, 0, 255]);
    let mut model = card(0.0, vec![(60, image.clone())]);
    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    let before = shown(&mut gpu, drawn);
    filled(&mut gpu.renderer, &mut resources, [255, 0, 0]);
    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    let after = shown(&mut gpu, drawn);
    let mut fresh = card(0.0, vec![(60, image)]);
    let drawn = elements(
        &mut fresh,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    assert!(after != before, "the image changed");
    assert!(
        after == shown(&mut gpu, drawn),
        "it shows the image as it is"
    );
}

#[test]
fn what_a_card_holds_that_goes_on_by_itself_is_drawn_every_time() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let rect = Rect {
        x: 40.0,
        y: 100.0,
        width: 60.0,
        height: 60.0,
    };
    let spinner = NodeData::Spinner(meridian_canvas::Spinner {
        rect,
        color: [1.0; 4],
    });
    let glass = NodeData::Glass(meridian_canvas::Glass {
        rect,
        radii: [8.0; 4],
        opacity: 1.0,
        contrast: meridian_canvas::Contrast::None,
        frost: 1,
        fade: 0.0,
    });
    let start = Instant::now();
    let mut spinning = card(0.0, vec![(60, spinner)]);
    let mut glazed = card(0.0, vec![(60, glass)]);
    for frame in 0..3 {
        let now = start + std::time::Duration::from_millis(frame * 16);
        for model in [&mut spinning, &mut glazed] {
            elements(
                model,
                &resources,
                &mut gpu.renderer,
                at_one(),
                painting_at(now, &drawing),
            );
        }
        assert!(spinning.spinning, "the spinner turns at frame {frame}");
        assert_eq!(glazed.glass.len(), 1, "the glass shows at frame {frame}");
    }
}

#[test]
fn a_row_on_its_way_in_a_card_is_drawn_where_it_is() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();
    let mut model = card(0.0, Vec::new());
    elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    let mut bytes = Vec::new();
    meridian_canvas::Edit::Animate(meridian_canvas::Animation {
        node: node_id(12),
        channel: Channel::Bounds,
        target: [120.0, 142.0, 100.0, 50.0],
        velocity: None,
        curve: meridian_canvas::Curve::Spring { response: 1.0 },
        cookie: 0,
    })
    .write(&mut bytes);
    model.apply(&bytes, now, model::Pace::default());
    let sooner = now + std::time::Duration::from_millis(100);
    elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(sooner, &drawing),
    );
    let later = now + std::time::Duration::from_millis(200);
    let row = &model.tree.get(node_id(12)).expect("the row").data;
    let shown_row = model.shown(node_id(12), row, later).into_owned();
    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(later, &drawing),
    );
    let mut fresh = card(0.0, Vec::new());
    fresh
        .tree
        .apply(
            meridian_canvas::Edit::Node {
                id: node_id(12),
                node: shown_row,
            },
            &mut Vec::new(),
        )
        .expect("set");
    let expected = elements(
        &mut fresh,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(later, &drawing),
    );
    assert!(shown(&mut gpu, drawn) == shown(&mut gpu, expected));
}

#[test]
fn a_card_moved_by_part_of_a_pixel_is_drawn_where_it_is() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let mut resources = Resources::default();
    let text = written(&mut resources);
    let now = Instant::now();
    let mut model = card(0.0, vec![text.clone()]);
    elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    let half = Spot {
        origin: Point::from((0.5, 0.5)),
        ..at_one()
    };
    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        half,
        painting_at(now, &drawing),
    );
    let expected = elements(
        &mut card(0.0, vec![text]),
        &resources,
        &mut gpu.renderer,
        half,
        painting_at(now, &drawing),
    );
    assert!(shown(&mut gpu, drawn) == shown(&mut gpu, expected));
}
