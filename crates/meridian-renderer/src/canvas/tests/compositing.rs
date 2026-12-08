use std::{cell::RefCell, time::Instant};

use meridian_canvas::{Channel, Filter, Group, NodeData, Point as At, Rect, Rectangle as Filled};

use super::{DISPLAY, at_one, node_id, painting_at, shown, tree, written};
use crate::{
    canvas::{
        Layer, Layers, Painting, Shapes, Spot,
        builder::Building,
        elements,
        layer::Look,
        model::{self, Model, PICTURES_KEPT_FOR, Resources},
        node::look,
        reach::Reach,
        surface::whole,
        transform::Placing,
    },
    geometry::{Point, Rectangle, Scale, Size},
    gpu::testing::Gpu,
    icon::Icons,
    rounded::Radii,
    text::Glyphs,
};

#[test]
fn glass_in_a_cut_group_is_cut_where_the_canvas_shows_stretched() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let cut = meridian_canvas::Clip {
        rect: Rect {
            x: 20.0,
            y: 20.0,
            width: 200.0,
            height: 200.0,
        },
        radii: [0.0; 4],
        fade: At { x: 0.0, y: 0.0 },
    };
    let glass = meridian_canvas::Glass {
        rect: Rect {
            x: 40.0,
            y: 40.0,
            width: 100.0,
            height: 100.0,
        },
        radii: [0.0; 4],
        opacity: 1.0,
        contrast: meridian_canvas::Contrast::None,
        frost: 3,
        fade: 0.0,
    };
    let edits = vec![
        meridian_canvas::Edit::Node {
            id: node_id(2),
            node: NodeData::Group(Group {
                clip: Some(cut),
                ..Group::default()
            }),
        },
        meridian_canvas::Edit::Node {
            id: node_id(3),
            node: NodeData::Glass(glass),
        },
        meridian_canvas::Edit::Children {
            group: node_id(2),
            children: vec![node_id(3)],
        },
    ];
    let mut model = tree(edits, vec![node_id(2)]);
    let spot = Spot {
        origin: Point::from((500.0, 300.0)),
        scale: Scale::from(1.0),
        alpha: 1.0,
    };
    let painting = Painting {
        stretch: Scale::from(0.5),
        ..painting_at(Instant::now(), &drawing)
    };
    let drawn = elements(&mut model, &resources, &mut gpu.renderer, spot, painting);
    let pane = model.glass.first().expect("a pane");
    let mark = drawn
        .iter()
        .find(|element| element.id == pane.id)
        .expect("its mark");
    let rect = pane.placed.rect;
    let middle = Point::from((
        rect.loc.x + rect.size.w / 2.0,
        rect.loc.y + rect.size.h / 2.0,
    ));
    assert!(
        mark.clip.is_none_or(|clip| clip.to_f64().contains(middle)),
        "the pane at {rect:?} is cut to {:?}",
        mark.clip
    );
}

#[test]
fn a_canvas_cut_to_a_fractional_window_shape_matches_one_picture_and_keeps_interior_direct() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();
    let make_model = || {
        tree(
            vec![
                meridian_canvas::Edit::Node {
                    id: node_id(2),
                    node: NodeData::Rectangle(Filled {
                        rect: Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 300.0,
                            height: 200.0,
                        },
                        radii: [0.0; 4],
                        color: [0.2, 0.5, 0.9, 1.0],
                        bottom: None,
                        border: None,
                    }),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(3),
                    node: NodeData::Rectangle(Filled {
                        rect: Rect {
                            x: 40.0,
                            y: 30.0,
                            width: 220.0,
                            height: 140.0,
                        },
                        radii: [8.0; 4],
                        color: [0.95, 0.3, 0.2, 1.0],
                        bottom: None,
                        border: None,
                    }),
                },
            ],
            vec![node_id(2), node_id(3)],
        )
    };
    let spot = Spot {
        origin: Point::from((50.25, 40.5)),
        scale: Scale::from(1.75),
        alpha: 1.0,
    };
    let shape_rect = Rectangle::new((50.25, 40.5).into(), (525.0, 350.0).into());
    let radii = Radii::all(12.0 * 1.75);
    let painting = Painting {
        shape: Some((shape_rect, radii)),
        ..painting_at(now, &drawing)
    };
    let mut model = make_model();
    let drawn = elements(&mut model, &resources, &mut gpu.renderer, spot, painting);
    // Interior elements stay direct instead of flattening into one full-window picture.
    assert!(
        drawn.len() > 4,
        "expected four corners and direct interior elements, got {}",
        drawn.len()
    );
    let actual = shown(&mut gpu, drawn);

    // Compare against a single full-window offscreen layer cut to the edge-rounded shape.
    let mut ref_model = make_model();
    let unshaped = elements(
        &mut ref_model,
        &resources,
        &mut gpu.renderer,
        spot,
        painting_at(now, &drawing),
    );
    let loc = shape_rect.loc.to_i32_round();
    let end = (shape_rect.loc + shape_rect.size.to_point()).to_i32_round();
    let snapped = Rectangle::new(loc, (end - loc).to_size());
    let look = Look {
        clip: Some((snapped.to_f64(), radii)),
        blur: (0.0, 0.0),
        brightness: 1.0,
        saturation: 1.0,
        shadows: Vec::new(),
        fade: [0.0; 4],
        opacity: 1.0,
    };
    let surface = spot.physical(whole(&ref_model));
    let mut ref_layer = Layer::default();
    let ref_elems = ref_layer
        .elements(&mut gpu.renderer, unshaped, &look, (surface, false), "ref")
        .expect("ref layer");
    let expected = shown(&mut gpu, ref_elems);
    let max_diff = actual
        .iter()
        .zip(&expected)
        .map(|(&a, &b)| a.abs_diff(b))
        .max()
        .unwrap_or(0);
    assert!(
        max_diff <= 1,
        "fractional cut_to differs from single picture by {max_diff}"
    );
}

#[test]
fn a_faded_group_with_disjoint_elements_or_single_text_skips_offscreen_picture() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let mut resources = Resources::default();
    let (_, mut text_data) = written(&mut resources);
    // Extend glyphs past a single RUN chunk within the 300px canvas width
    // so the text emits multiple glyph-run elements.
    if let NodeData::Text(text) = &mut text_data {
        let base = text.glyphs.clone();
        text.glyphs.clear();
        for row in 0..8 {
            for (i, g) in base.iter().enumerate() {
                text.glyphs.push(meridian_canvas::Glyph {
                    id: g.id,
                    offset: At {
                        x: i as f32 * 9.0,
                        y: row as f32 * 18.0,
                    },
                });
            }
        }
    }
    let mut model = tree(
        vec![
            meridian_canvas::Edit::Node {
                id: node_id(2),
                node: NodeData::Group(Group {
                    opacity: 0.65,
                    ..Group::default()
                }),
            },
            meridian_canvas::Edit::Node {
                id: node_id(3),
                node: NodeData::Rectangle(Filled {
                    rect: Rect {
                        x: 10.0,
                        y: 10.0,
                        width: 40.0,
                        height: 40.0,
                    },
                    radii: [0.0; 4],
                    color: [1.0, 0.0, 0.0, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
            meridian_canvas::Edit::Node {
                id: node_id(4),
                node: NodeData::Rectangle(Filled {
                    rect: Rect {
                        x: 80.0,
                        y: 10.0,
                        width: 40.0,
                        height: 40.0,
                    },
                    radii: [0.0; 4],
                    color: [0.0, 1.0, 0.0, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
            meridian_canvas::Edit::Children {
                group: node_id(2),
                children: vec![node_id(3), node_id(4)],
            },
            meridian_canvas::Edit::Node {
                id: node_id(5),
                node: NodeData::Group(Group {
                    opacity: 0.65,
                    ..Group::default()
                }),
            },
            meridian_canvas::Edit::Node {
                id: node_id(6),
                node: text_data,
            },
            meridian_canvas::Edit::Children {
                group: node_id(5),
                children: vec![node_id(6)],
            },
        ],
        vec![node_id(2), node_id(5)],
    );
    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(Instant::now(), &drawing),
    );
    assert!(
        drawn.len() >= 4,
        "expected direct elements, got {}",
        drawn.len()
    );
    assert!(
        model.pictures.layers.until(PICTURES_KEPT_FOR).is_none(),
        "expected no offscreen group picture for disjoint elements or single faded text"
    );
}

#[test]
fn nested_scaled_groups_bound_cumulative_scale_and_blur() {
    let scaled = Group {
        scale: At {
            x: meridian_canvas::limits::SCALE,
            y: meridian_canvas::limits::SCALE,
        },
        ..Group::default()
    };
    let blurred = Group {
        filter: Some(Filter {
            blur: 100.0,
            brightness: 1.0,
            saturation: 1.0,
        }),
        ..scaled.clone()
    };
    let placed = Placing {
        offset: (0.0, 0.0),
        scale: (1.0, 1.0),
    }
    .within(&scaled)
    .within(&scaled)
    .within(&blurred);
    let max_scale = f64::from(meridian_canvas::limits::SCALE);
    assert!(
        placed.scale.0 <= max_scale && placed.scale.1 <= max_scale,
        "cumulative scale {:?} exceeded {max_scale}",
        placed.scale
    );
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let group_look = look(
        &blurred,
        placed,
        at_one(),
        painting_at(Instant::now(), &drawing),
        [0.0; 4],
    );
    let max_blur = f64::from(meridian_canvas::limits::BLUR);
    assert!(
        group_look.blur.0 <= max_blur && group_look.blur.1 <= max_blur,
        "blur {:?} exceeded {max_blur}",
        group_look.blur
    );
}

#[test]
fn nested_scaled_groups_with_blur_draw_without_overflow() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let scaled = Group {
        scale: At {
            x: meridian_canvas::limits::SCALE,
            y: meridian_canvas::limits::SCALE,
        },
        ..Group::default()
    };
    let blurred = Group {
        filter: Some(Filter {
            blur: 0.01,
            brightness: 1.0,
            saturation: 1.0,
        }),
        ..scaled.clone()
    };
    let rect = Filled {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
        radii: [0.0; 4],
        color: [1.0, 0.0, 0.0, 1.0],
        bottom: None,
        border: None,
    };
    let mut edits: Vec<_> = (2..=5)
        .map(|id| meridian_canvas::Edit::Node {
            id: node_id(id),
            node: NodeData::Group(scaled.clone()),
        })
        .collect();
    edits.push(meridian_canvas::Edit::Node {
        id: node_id(6),
        node: NodeData::Group(blurred),
    });
    edits.push(meridian_canvas::Edit::Node {
        id: node_id(7),
        node: NodeData::Rectangle(rect),
    });
    edits.extend((2..=6).map(|id| meridian_canvas::Edit::Children {
        group: node_id(id),
        children: vec![node_id(id + 1)],
    }));
    let mut model = tree(edits, vec![node_id(2)]);
    let drawn = elements(
        &mut model,
        &Resources::default(),
        &mut gpu.renderer,
        at_one(),
        painting_at(Instant::now(), &drawing),
    );
    assert!(!drawn.is_empty());
}

#[test]
fn a_turned_group_entering_a_clipped_parent_is_not_culled() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let clipped = Group {
        clip: Some(meridian_canvas::Clip {
            rect: Rect {
                x: 160.0,
                y: 0.0,
                width: 160.0,
                height: 240.0,
            },
            radii: [0.0; 4],
            fade: At { x: 0.0, y: 0.0 },
        }),
        ..Group::default()
    };
    let turned = Group {
        translation: At { x: 160.0, y: 120.0 },
        pivot: At { x: 0.0, y: 0.0 },
        turn: 90.0,
        ..Group::default()
    };
    let rect = Filled {
        rect: Rect {
            x: -60.0,
            y: -100.0,
            width: 40.0,
            height: 40.0,
        },
        radii: [0.0; 4],
        color: [1.0, 0.0, 0.0, 1.0],
        bottom: None,
        border: None,
    };
    let mut model = tree(
        vec![
            meridian_canvas::Edit::Node {
                id: node_id(2),
                node: NodeData::Group(clipped),
            },
            meridian_canvas::Edit::Node {
                id: node_id(3),
                node: NodeData::Group(turned),
            },
            meridian_canvas::Edit::Node {
                id: node_id(4),
                node: NodeData::Rectangle(rect),
            },
            meridian_canvas::Edit::Children {
                group: node_id(3),
                children: vec![node_id(4)],
            },
            meridian_canvas::Edit::Children {
                group: node_id(2),
                children: vec![node_id(3)],
            },
        ],
        vec![node_id(2)],
    );
    let mut painting = painting_at(Instant::now(), &drawing);
    painting.area = Some(Rectangle::new((160, 0).into(), (160, 240).into()));
    let drawn = elements(
        &mut model,
        &Resources::default(),
        &mut gpu.renderer,
        at_one(),
        painting,
    );
    let pixels = shown(&mut gpu, drawn);
    let at = ((80 * DISPLAY.0 + 240) * 4) as usize;
    assert_eq!(
        &pixels[at..at + 4],
        &[255, 0, 0, 255],
        "rotated group inside clipped parent was culled"
    );
}

fn zero_scale_animated_model(now: Instant) -> Model {
    let ancestor = Group {
        scale: At { x: 0.0, y: 1.0 },
        ..Group::default()
    };
    let child = Group {
        scale: At { x: 0.5, y: 0.5 },
        ..Group::default()
    };
    let rect = Filled {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: 80.0,
            height: 60.0,
        },
        radii: [8.0; 4],
        color: [1.0, 0.0, 0.0, 1.0],
        bottom: None,
        border: None,
    };
    let mut model = tree(
        vec![
            meridian_canvas::Edit::Node {
                id: node_id(2),
                node: NodeData::Group(ancestor),
            },
            meridian_canvas::Edit::Node {
                id: node_id(3),
                node: NodeData::Group(child),
            },
            meridian_canvas::Edit::Node {
                id: node_id(4),
                node: NodeData::Rectangle(rect),
            },
            meridian_canvas::Edit::Children {
                group: node_id(3),
                children: vec![node_id(4)],
            },
            meridian_canvas::Edit::Children {
                group: node_id(2),
                children: vec![node_id(3)],
            },
        ],
        vec![node_id(2)],
    );
    let mut bytes = Vec::new();
    meridian_canvas::Edit::Animate(meridian_canvas::Animation {
        node: node_id(3),
        channel: Channel::Scale,
        target: [1.0, 1.0, 0.0, 0.0],
        velocity: None,
        curve: meridian_canvas::Curve::Spring { response: 1.0 },
        cookie: 0,
    })
    .write(&mut bytes);
    model.apply(&bytes, now, model::Pace::default());
    model
}

#[test]
fn zero_scale_ancestor_disables_resize_without_nan() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let now = Instant::now();
    let mut model = zero_scale_animated_model(now);

    let later = now + std::time::Duration::from_millis(50);
    let content = &model.tree.get(node_id(3)).expect("child group").data;
    let NodeData::Group(animated) = model.shown(node_id(3), content, later).into_owned() else {
        panic!("expected child group");
    };

    let resources = Resources::default();
    let mut layers = Layers::default();
    let mut shapes = Shapes::default();
    let bounds = Rectangle::from_size(Size::from(DISPLAY));
    let building = Building {
        canvas: &model,
        resources: &resources,
        layers: &mut layers,
        shapes: &mut shapes,
        glass: Vec::new(),
        renderer: &mut gpu.renderer,
        spot: at_one(),
        painting: painting_at(later, &drawing),
        bounds,
        surface: bounds,
        spinning: false,
        cuts: Vec::new(),
        clips: Vec::new(),
        stuck: Vec::new(),
        reach: Reach::new(&model, later),
    };
    for ancestor_scale in [(0.0, 1.0), (1.0, 0.0)] {
        let placing = Placing {
            offset: (0.0, 0.0),
            scale: ancestor_scale,
        };
        assert!(
            building.resize(node_id(3), &animated, placing).is_none(),
            "zero-scale ancestor {ancestor_scale:?} must not produce a resize transform"
        );
    }
    drop(building);

    let drawn = elements(
        &mut model,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(later, &drawing),
    );
    assert!(drawn.is_empty());
}
