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

fn green_pixels(pixels: &[u8], width: i32, (x0, y0, x1, y1): (i32, i32, i32, i32)) -> usize {
    (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| ((y * width + x) * 4 + 1) as usize))
        .filter(|&offset| pixels[offset] > 100)
        .count()
}

fn turned_bar_group(at: (f32, f32), turn: f32) -> meridian_canvas::Edit {
    meridian_canvas::Edit::Node {
        id: node_id(3),
        node: NodeData::Group(Group {
            translation: At { x: at.0, y: at.1 },
            turn,
            pivot: At { x: 8.0, y: 8.0 },
            opacity: 0.62,
            ..Group::default()
        }),
    }
}

fn tiled_turned_bar_model((width, height): (u32, u32), at: (f32, f32), scroll_y: f32) -> Model {
    let mut model = Model::default();
    let mut effects = Vec::new();
    let clip = meridian_canvas::Clip {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: height as f32,
        },
        radii: [8.0; 4],
        fade: At { x: 0.0, y: 16.0 },
    };
    let bar = Filled {
        rect: Rect {
            x: 1.0,
            y: 5.0,
            width: 14.0,
            height: 6.0,
        },
        radii: [0.0; 4],
        color: [0.0, 1.0, 0.0, 1.0],
        bottom: None,
        border: None,
    };
    let backdrop = Filled {
        rect: Rect {
            x: 0.0,
            y: -20.0,
            width: width as f32,
            height: 1400.0,
        },
        radii: [0.0; 4],
        color: [0.0, 0.0, 0.2, 1.0],
        bottom: None,
        border: None,
    };
    for edit in [
        meridian_canvas::Edit::Size { width, height },
        meridian_canvas::Edit::Node {
            id: node_id(1),
            node: NodeData::Group(Group {
                clip: Some(clip),
                ..Group::default()
            }),
        },
        meridian_canvas::Edit::Node {
            id: node_id(2),
            node: NodeData::Group(Group {
                translation: At {
                    x: 0.0,
                    y: scroll_y,
                },
                ..Group::default()
            }),
        },
        turned_bar_group(at, 90.0),
        meridian_canvas::Edit::Node {
            id: node_id(4),
            node: NodeData::Rectangle(bar),
        },
        meridian_canvas::Edit::Children {
            group: node_id(3),
            children: vec![node_id(4)],
        },
        meridian_canvas::Edit::Node {
            id: node_id(5),
            node: NodeData::Rectangle(backdrop),
        },
        meridian_canvas::Edit::Children {
            group: node_id(2),
            children: vec![node_id(5), node_id(3)],
        },
        meridian_canvas::Edit::Children {
            group: node_id(1),
            children: vec![node_id(2)],
        },
        meridian_canvas::Edit::Root(Some(node_id(1))),
    ] {
        model.tree.apply(edit, &mut effects).expect("applied");
    }
    model
}

fn tile_texture_at(
    elements: &[crate::OutputElement],
    origin: Point<i32, crate::geometry::Physical>,
) -> meridian_vulkan::Texture {
    elements
        .iter()
        .find_map(|element| {
            (element.geometry.loc == origin).then(|| match &element.draw {
                crate::scene::Draw::Texture(sampled)
                | crate::scene::Draw::Effect {
                    input: crate::scene::Input::Texture(sampled),
                    ..
                } => sampled.image.clone(),
                crate::scene::Draw::Solid(_) | crate::scene::Draw::Effect { .. } => {
                    panic!("expected tiled texture element")
                }
            })
        })
        .expect("matching tile element")
}

#[test]
fn turned_group_renders_in_offset_tile_and_tile_seam() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();

    let mut offset_tile = tiled_turned_bar_model((1000, 1000), (640.0, 640.0), 0.0);
    let drawn = elements(
        &mut offset_tile,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    assert!(drawn.iter().all(|element| element.kind() != "turned"));
    let pixels = shown(&mut gpu, drawn);
    assert!(green_pixels(&pixels, DISPLAY.0, (646, 641, 650, 644)) > 0);
    assert_eq!(green_pixels(&pixels, DISPLAY.0, (641, 646, 644, 650)), 0);

    let mut scaled_tile = tiled_turned_bar_model((650, 650), (400.0, 400.0), 0.0);
    let spot = Spot {
        origin: Point::from((20.0, 30.0)),
        scale: Scale::from(1.75),
        alpha: 1.0,
    };
    let drawn = elements(
        &mut scaled_tile,
        &resources,
        &mut gpu.renderer,
        spot,
        painting_at(now, &drawing),
    );
    let pixels = shown(&mut gpu, drawn);
    assert!(green_pixels(&pixels, DISPLAY.0, (716, 726, 756, 766)) > 0);

    let mut straddling = tiled_turned_bar_model((1000, 1000), (504.0, 504.0), 0.0);
    let drawn = elements(
        &mut straddling,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    let pixels = shown(&mut gpu, drawn);
    assert!(green_pixels(&pixels, DISPLAY.0, (509, 505, 515, 512)) > 0);
    assert!(green_pixels(&pixels, DISPLAY.0, (509, 512, 515, 519)) > 0);
}

fn read_tile_pixels(
    gpu: &mut Gpu,
    drawn: &[crate::OutputElement],
    origin: Point<i32, crate::geometry::Physical>,
) -> (i32, Vec<u8>) {
    let tile = tile_texture_at(drawn, origin);
    let (raw_w, raw_h) = tile.size();
    let (tile_w, tile_h) = (raw_w.cast_signed(), raw_h.cast_signed());
    let pixels = crate::gpu::testing::read(
        &mut gpu.renderer,
        &tile,
        Rectangle::from_size(Size::from((tile_w, tile_h))),
    )
    .expect("read tile")
    .pixels;
    (tile_w, pixels)
}

#[test]
fn turned_group_renders_in_scrolled_tile_overhang_past_surface_bounds() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();

    let mut overhang = tiled_turned_bar_model((600, 400), (80.0, 450.0), -10.0);
    let drawn = elements(
        &mut overhang,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now, &drawing),
    );
    let (tile_w, pixels) = read_tile_pixels(&mut gpu, &drawn, Point::from((0, -10)));
    assert!(green_pixels(&pixels, tile_w, (86, 451, 90, 454)) > 0);
    assert_eq!(green_pixels(&pixels, tile_w, (81, 456, 84, 460)), 0);
}

#[test]
fn resizing_group_renders_in_scrolled_tile_overhang_past_surface_bounds() {
    let mut gpu = Gpu::any().expect("a GPU");
    let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
    let resources = Resources::default();
    let now = Instant::now();

    let mut overhang = tiled_turned_bar_model((600, 400), (80.0, 450.0), -10.0);
    let mut bytes = Vec::new();
    meridian_canvas::Edit::Node {
        id: node_id(3),
        node: NodeData::Group(Group {
            translation: At { x: 80.0, y: 450.0 },
            scale: At { x: 0.5, y: 0.5 },
            opacity: 0.62,
            ..Group::default()
        }),
    }
    .write(&mut bytes);
    meridian_canvas::Edit::Animate(meridian_canvas::Animation {
        node: node_id(3),
        channel: Channel::Scale,
        target: [1.0, 1.0, 0.0, 0.0],
        velocity: None,
        curve: meridian_canvas::Curve::Spring { response: 1.0 },
        cookie: 1,
    })
    .write(&mut bytes);
    overhang.apply(&bytes, now, model::Pace::default());

    let drawn = elements(
        &mut overhang,
        &resources,
        &mut gpu.renderer,
        at_one(),
        painting_at(now + std::time::Duration::from_millis(50), &drawing),
    );
    let (tile_w, pixels) = read_tile_pixels(&mut gpu, &drawn, Point::from((0, -10)));
    assert!(green_pixels(&pixels, tile_w, (80, 450, 96, 466)) > 0);
}
