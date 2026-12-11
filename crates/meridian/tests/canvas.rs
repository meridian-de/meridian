#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::num::NonZeroU32;

use meridian::{
    control::{Request, Response, Switch},
    geometry::Size,
};
use meridian_canvas::{
    Animation, Border, Cap, Channel, Clip, Contrast, Curve, DropShadow, Edit, FillRule, Filter,
    FontId, Glass, Glyph, Group, Icon, Image, ImageId, Join, NodeData, NodeId, Paint, Path,
    PathElement, Point, Rect, Rectangle, Shadow, Spinner, Stroke, Text,
};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size as Ppem},
};
use support::{
    BACKGROUND, Session, Solid,
    canvas::Painted,
    solid::{Decorations, Running},
    wait_until,
};

fn id(n: u32) -> NodeId {
    NodeId(NonZeroU32::new(n).unwrap())
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

fn filled(rect: Rect, color: [f32; 4]) -> NodeData {
    NodeData::Rectangle(Rectangle {
        rect,
        radii: [0.0; 4],
        color,
        bottom: None,
        border: None,
    })
}

const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

fn shadow(offset: (f32, f32), blur: f32, spread: f32, inset: bool) -> NodeData {
    NodeData::Shadow(Shadow {
        rect: rect(60.0, 30.0, 80.0, 40.0),
        radii: [0.0; 4],
        offset: Point {
            x: offset.0,
            y: offset.1,
        },
        blur,
        spread,
        color: BLACK,
        inset,
    })
}

fn group(group: Group) -> NodeData {
    NodeData::Group(group)
}

fn canvas_of(session: &Session, nodes: Vec<(u32, NodeData)>, children: &[u32]) -> Painted {
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    let mut edits: Vec<Edit> = vec![Edit::Size {
        width: 200,
        height: 100,
    }];
    edits.push(Edit::Node {
        id: id(1),
        node: group(Group::default()),
    });
    edits.extend(
        nodes
            .into_iter()
            .map(|(n, node)| Edit::Node { id: id(n), node }),
    );
    edits.push(Edit::Children {
        group: id(1),
        children: children.iter().map(|&n| id(n)).collect(),
    });
    edits.push(Edit::Root(Some(id(1))));
    painted.edit(&edits);
    session.settle();
    painted
}

#[test]
fn a_pacing_log_names_a_commit_of_canvas_edits_at_the_size_they_give() {
    let folder = tempfile::tempdir().unwrap();
    let log = folder.path().join("pacing");
    let session = Session::configured(|config| config.pacing_log = Some(log.clone()));
    let _painted = canvas_of(&session, Vec::new(), &[]);
    assert!(session.alive());
    let lines = std::fs::read_to_string(&log).unwrap();
    let commits: Vec<_> = lines
        .lines()
        .filter(|line| line.starts_with("commit ") && line.contains(" buffer=canvas "))
        .collect();
    assert!(
        commits
            .iter()
            .any(|line| line.contains(" size=200x100 ") && !line.ends_with("waited=-")),
        "{lines}"
    );
}

#[test]
fn a_rectangle_is_drawn_where_it_is_in_its_colour() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![(2, filled(rect(20.0, 10.0, 60.0, 40.0), RED))],
        &[2],
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(50, 30), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(19, 30), BACKGROUND);
    assert_eq!(shot.pixel(81, 30), BACKGROUND);
    assert_eq!(shot.pixel(50, 51), BACKGROUND);
}

#[test]
fn a_canvas_partly_off_the_output_draws_what_is_on_it() {
    let session = Session::start();
    let mut painted = canvas_of(
        &session,
        vec![(2, filled(rect(20.0, 10.0, 60.0, 40.0), RED))],
        &[2],
    );
    painted.moved(-30, 0);
    session.settle();
    let shot = session.screenshot();
    assert_eq!(shot.pixel(20, 30), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(51, 30), BACKGROUND);
}

#[test]
fn later_children_are_drawn_over_earlier_ones() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 100.0, 100.0), RED)),
            (3, filled(rect(50.0, 0.0, 100.0, 100.0), BLUE)),
        ],
        &[2, 3],
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(25, 50), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(75, 50), [0, 0, 0xFF]);
    assert_eq!(shot.pixel(125, 50), [0, 0, 0xFF]);
}

#[test]
fn a_group_moves_scales_and_cuts_what_is_in_it() {
    let session = Session::start();
    let moved = Group {
        translation: Point { x: 100.0, y: 20.0 },
        scale: Point { x: 2.0, y: 2.0 },
        clip: Some(Clip {
            rect: rect(0.0, 0.0, 20.0, 20.0),
            radii: [0.0; 4],
            fade: Point::default(),
        }),
        ..Group::default()
    };
    let painted = canvas_of(
        &session,
        vec![
            (2, group(moved)),
            (3, filled(rect(0.0, 0.0, 30.0, 30.0), RED)),
        ],
        &[2],
    );
    // Nodes may be given children once made: 3 goes into 2.
    let shot = session.screenshot();
    assert_eq!(shot.pixel(110, 30), BACKGROUND, "{:?}", shot.pixel(110, 30));
    let mut painted = painted;
    painted.edit(&[Edit::Children {
        group: id(2),
        children: vec![id(3)],
    }]);
    session.settle();
    let shot = session.screenshot();
    // Scaled twice: 0..40 on each side from (100, 20), cut at 20 of its own.
    assert_eq!(shot.pixel(101, 21), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(139, 59), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(141, 30), BACKGROUND);
    assert_eq!(shot.pixel(110, 61), BACKGROUND);
    assert_eq!(shot.pixel(99, 30), BACKGROUND);
}

#[test]
fn a_group_turns_what_is_in_it_about_its_pivot() {
    let session = Session::start();
    let turned = |turn: f32| Group {
        translation: Point { x: 100.0, y: 50.0 },
        turn,
        pivot: Point { x: 20.0, y: 10.0 },
        ..Group::default()
    };
    let mut painted = canvas_of(
        &session,
        vec![
            (2, group(turned(90.0))),
            (3, filled(rect(0.0, 0.0, 40.0, 20.0), RED)),
        ],
        &[2],
    );
    painted.edit(&[Edit::Children {
        group: id(2),
        children: vec![id(3)],
    }]);
    session.settle();
    let shot = session.screenshot();
    // A quarter turn about (120, 60): 20 across and 40 down, round it.
    assert_eq!(shot.pixel(120, 42), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(111, 78), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(128, 61), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(105, 60), BACKGROUND);
    assert_eq!(shot.pixel(135, 60), BACKGROUND);
    assert_eq!(shot.pixel(120, 37), BACKGROUND);
    painted.edit(&[Edit::Node {
        id: id(2),
        node: group(turned(-45.0)),
    }]);
    session.settle();
    let shot = session.screenshot();
    // An eighth back: its long sides run up to the right, its corners off
    // those of the unturned rectangle.
    assert_eq!(shot.pixel(120, 60), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(132, 49), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(108, 71), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(102, 52), BACKGROUND);
    assert_eq!(shot.pixel(138, 68), BACKGROUND);
}

#[test]
fn a_rectangle_with_a_bottom_colour_shades_into_it_straight_down() {
    let session = Session::start();
    let shaded = NodeData::Rectangle(Rectangle {
        rect: rect(0.0, 0.0, 100.0, 100.0),
        radii: [0.0; 4],
        color: RED,
        bottom: Some(BLUE),
        border: None,
    });
    let _painted = canvas_of(&session, vec![(2, shaded)], &[2]);
    let shot = session.screenshot();
    for (y, expected) in [
        (0, [0xFE, 0, 0x01]),
        (50, [0x7F, 0, 0x80]),
        (99, [0x01, 0, 0xFE]),
    ] {
        assert!(
            near(shot.pixel(10, y), expected),
            "{:?} at {y}",
            shot.pixel(10, y)
        );
    }
    assert_eq!(shot.pixel(10, 50), shot.pixel(90, 50), "the same across");
}

#[test]
fn a_border_is_drawn_inside_the_edge_over_the_fill() {
    let session = Session::start();
    let bordered = NodeData::Rectangle(Rectangle {
        rect: rect(10.0, 10.0, 80.0, 60.0),
        radii: [0.0; 4],
        color: RED,
        bottom: None,
        border: Some(Border {
            width: 4.0,
            color: BLUE,
        }),
    });
    let _painted = canvas_of(&session, vec![(2, bordered)], &[2]);
    let shot = session.screenshot();
    assert_eq!(shot.pixel(11, 40), [0, 0, 0xFF]);
    assert_eq!(shot.pixel(13, 40), [0, 0, 0xFF]);
    assert_eq!(shot.pixel(15, 40), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(50, 68), [0, 0, 0xFF]);
    assert_eq!(shot.pixel(9, 40), BACKGROUND);
}

#[test]
fn an_image_is_stretched_over_its_rectangle() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    // Two pixels: green, then white.
    let _image = painted.image(7, &[0xFF00_FF00, 0xFFFF_FFFF], 2);
    painted.edit(&[
        Edit::Size {
            width: 200,
            height: 100,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Image(Image {
                rect: rect(0.0, 0.0, 200.0, 100.0),
                image: ImageId(7),
                source: None,
                radii: [0.0; 4],
                blocks: 0,
                transform: meridian_canvas::Transform::Normal,
            }),
        },
        Edit::Root(Some(id(1))),
    ]);
    session.settle();
    let shot = session.screenshot();
    assert_eq!(shot.pixel(20, 50), [0, 0xFF, 0]);
    assert_eq!(shot.pixel(180, 50), [0xFF, 0xFF, 0xFF]);
    assert_eq!(shot.pixel(201, 50), BACKGROUND);
}

#[test]
fn an_image_in_blocks_shows_each_the_mean_of_its_pixels_from_the_source_s_corner() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    // Red and green by turns, two rows of them.
    let (red, green) = (0xFFFF_0000, 0xFF00_FF00);
    let _image = painted.image(7, &[red, green, red, green, red, green, red, green], 4);
    let blocked = |node, x, source| Edit::Node {
        id: id(node),
        node: NodeData::Image(Image {
            rect: rect(x, 0.0, 100.0, 100.0),
            image: ImageId(7),
            source: Some(source),
            radii: [0.0; 4],
            blocks: 2,
            transform: meridian_canvas::Transform::Normal,
        }),
    };
    painted.edit(&[
        Edit::Size {
            width: 200,
            height: 100,
        },
        blocked(1, 0.0, rect(0.0, 0.0, 4.0, 2.0)),
        // From its second pixel: a block of green and red, then green
        // alone, the picture ending inside the block.
        blocked(2, 100.0, rect(1.0, 0.0, 3.0, 2.0)),
        Edit::Node {
            id: id(3),
            node: NodeData::Group(Group::default()),
        },
        Edit::Children {
            group: id(3),
            children: vec![id(1), id(2)],
        },
        Edit::Root(Some(id(3))),
    ]);
    session.settle();
    let shot = session.screenshot();
    let near = |[r, g, b]: [u8; 3], [er, eg, eb]: [u8; 3]| {
        r.abs_diff(er) <= 2 && g.abs_diff(eg) <= 2 && b.abs_diff(eb) <= 2
    };
    for x in [10, 40, 60, 90] {
        assert!(
            near(shot.pixel(x, 50), [128, 128, 0]),
            "{:?} at {x}",
            shot.pixel(x, 50)
        );
    }
    assert!(
        near(shot.pixel(150, 50), [128, 128, 0]),
        "{:?}",
        shot.pixel(150, 50)
    );
    assert_eq!(shot.pixel(190, 50), [0, 0xFF, 0]);
}

#[test]
fn an_output_pictured_is_an_image_drawn_as_any() {
    let session = Session::start();
    let output = session.outputs()[0].clone();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    let (_image, size) = painted.picture_output(9, false);
    assert_eq!(
        size,
        (output.width.unsigned_abs(), output.height.unsigned_abs())
    );
    // Of the background, away from the canvas, which showed nothing.
    painted.edit(&[
        Edit::Size {
            width: 200,
            height: 100,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Image(Image {
                rect: rect(0.0, 0.0, 200.0, 100.0),
                image: ImageId(9),
                source: Some(rect(400.0, 300.0, 200.0, 100.0)),
                radii: [0.0; 4],
                blocks: 0,
                transform: meridian_canvas::Transform::Normal,
            }),
        },
        Edit::Root(Some(id(1))),
    ]);
    session.settle();
    assert_eq!(session.screenshot().pixel(100, 50), BACKGROUND);
}

#[test]
fn a_canvas_is_copied_at_a_scale_into_a_buffer_from_a_point() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    painted.edit(&[
        Edit::Size {
            width: 200,
            height: 100,
        },
        Edit::Node {
            id: id(1),
            node: filled(rect(0.0, 0.0, 100.0, 100.0), RED),
        },
        Edit::Node {
            id: id(2),
            node: filled(rect(100.0, 0.0, 100.0, 100.0), BLUE),
        },
        Edit::Node {
            id: id(3),
            node: NodeData::Group(Group::default()),
        },
        Edit::Children {
            group: id(3),
            children: vec![id(1), id(2)],
        },
        Edit::Root(Some(id(3))),
    ]);
    // Twice as large, from 180 across: ten pixels of red, then blue.
    let pixels = painted.copy((180, 10), 240, (40, 10)).unwrap();
    assert_eq!(pixels[5], 0xFFFF_0000);
    assert_eq!(pixels[19], 0xFFFF_0000);
    assert_eq!(pixels[20], 0xFF00_00FF);
    assert_eq!(pixels[9 * 40 + 39], 0xFF00_00FF);
    // Past the canvas, nothing.
    let past = painted.copy((390, 0), 240, (20, 4)).unwrap();
    assert_eq!(past[15], 0);
}

#[test]
fn an_image_larger_than_the_gpu_draws_fails_and_the_client_goes_on() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    let wide = 1 << 20;
    let _wide = painted.image(8, &vec![0xFFFF_0000; wide as usize], wide);
    let failed = painted.told().failed.join("\n");
    assert!(failed.contains("1048576x1"), "{failed}");
    let _image = painted.image(7, &[0xFF00_FF00], 1);
    painted.edit(&[
        Edit::Size {
            width: 200,
            height: 100,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Image(Image {
                rect: rect(0.0, 0.0, 100.0, 100.0),
                image: ImageId(8),
                source: None,
                radii: [0.0; 4],
                blocks: 0,
                transform: meridian_canvas::Transform::Normal,
            }),
        },
        Edit::Node {
            id: id(2),
            node: NodeData::Image(Image {
                rect: rect(100.0, 0.0, 100.0, 100.0),
                image: ImageId(7),
                source: None,
                radii: [0.0; 4],
                blocks: 0,
                transform: meridian_canvas::Transform::Normal,
            }),
        },
        Edit::Node {
            id: id(3),
            node: NodeData::Group(Group::default()),
        },
        Edit::Children {
            group: id(3),
            children: vec![id(1), id(2)],
        },
        Edit::Root(Some(id(3))),
    ]);
    session.settle();
    let shot = session.screenshot();
    assert_eq!(shot.pixel(50, 50), BACKGROUND);
    assert_eq!(shot.pixel(150, 50), [0, 0xFF, 0]);
}

fn dark_pixels(session: &Session, by: u8) -> Vec<(i32, i32)> {
    let shot = session.screenshot();
    (0..64)
        .flat_map(|y| (0..64).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            shot.pixel(x, y)
                .iter()
                .zip(BACKGROUND)
                .all(|(&dark, background)| dark < background.saturating_sub(by))
        })
        .collect()
}

#[test]
fn a_spinner_s_arc_goes_round_its_faint_ring_without_commits() {
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let spinning = NodeData::Spinner(Spinner {
        rect: rect(0.0, 0.0, 64.0, 64.0),
        color: [0.0, 0.0, 0.0, 1.0],
    });
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    // Never settled: a spinner keeps moving.
    painted.edit(&[
        Edit::Size {
            width: 200,
            height: 100,
        },
        Edit::Node {
            id: id(1),
            node: spinning,
        },
        Edit::Root(Some(id(1))),
    ]);
    wait_until(|| !dark_pixels(&session, 150).is_empty(), "the spinner");
    // The ring, 8 wide, is all round: its top, bottom and sides show.
    let faint = dark_pixels(&session, 16);
    for point in [(32, 4), (32, 60), (4, 32), (60, 32)] {
        assert!(faint.contains(&point), "no ring at {point:?}");
    }
    assert!(!faint.contains(&(32, 32)), "the middle is drawn");
    let arc = dark_pixels(&session, 150);
    assert!(!arc.is_empty(), "no arc");
    assert!(arc.len() < faint.len(), "the arc is the whole ring");
    wait_until(|| dark_pixels(&session, 150) != arc, "the arc moving");
}

#[test]
fn a_canvas_without_a_root_or_destroyed_shows_nothing() {
    let session = Session::start();
    let mut painted = canvas_of(
        &session,
        vec![(2, filled(rect(0.0, 0.0, 100.0, 100.0), RED))],
        &[2],
    );
    assert_eq!(session.screenshot().pixel(50, 50), [0xFF, 0, 0]);
    painted.edit(&[Edit::Root(None)]);
    session.settle();
    assert_eq!(session.screenshot().pixel(50, 50), BACKGROUND);
    painted.edit(&[Edit::Root(Some(id(1)))]);
    session.settle();
    assert_eq!(session.screenshot().pixel(50, 50), [0xFF, 0, 0]);
    painted.destroy_canvas();
    session.settle();
    assert_eq!(session.screenshot().pixel(50, 50), BACKGROUND);
}

#[test]
fn an_edit_that_breaks_the_tree_ends_the_client() {
    let session = Session::start();
    let mut painted = canvas_of(
        &session,
        vec![(2, group(Group::default())), (3, group(Group::default()))],
        &[2],
    );
    painted.edit(&[Edit::Children {
        group: id(2),
        children: vec![id(3)],
    }]);
    let mut bytes = Vec::new();
    Edit::Children {
        group: id(3),
        children: vec![id(2)],
    }
    .write(&mut bytes);
    let error = painted.refused(&bytes);
    assert!(error.contains("node 2 would be in itself"), "{error}");
}

#[test]
fn bytes_that_are_no_edit_end_the_client() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    let error = painted.refused(&[1, 2, 3]);
    assert!(error.contains("ends early"), "{error}");
}

#[test]
fn an_animation_ends_on_its_target_and_says_so() {
    let session = Session::start();
    let mut painted = canvas_of(
        &session,
        vec![(2, filled(rect(0.0, 0.0, 100.0, 100.0), RED))],
        &[2],
    );
    painted.edit(&[Edit::Animate(Animation {
        node: id(2),
        channel: Channel::Color,
        target: BLUE,
        velocity: None,
        curve: Curve::Spring { response: 0.2 },
        cookie: 42,
    })]);
    wait_until(|| painted.told().settled == [42], "the animation settled");
    assert_eq!(painted.told().started, 1);
    session.settle();
    assert_eq!(session.screenshot().pixel(50, 50), [0, 0, 0xFF]);
}

#[test]
fn an_animation_moves_through_the_way_while_animations_play() {
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let mut painted = canvas_of(
        &session,
        vec![(2, filled(rect(0.0, 0.0, 100.0, 100.0), RED))],
        &[2],
    );
    painted.edit(&[Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Opacity,
        target: [0.0; 4],
        velocity: None,
        curve: Curve::Spring { response: 2.0 },
        cookie: 1,
    })]);
    // On its way through a slow fade, red shows faded over the background.
    wait_until(
        || {
            let seen = session.screenshot().pixel(50, 50);
            seen[0] > BACKGROUND[0] && seen[1] > 0x20 && seen[1] < BACKGROUND[1] - 0x20
        },
        "red half faded",
    );
    wait_until(|| painted.told().settled == [1], "the fade ended");
    session.settle();
    assert_eq!(session.screenshot().pixel(50, 50), BACKGROUND);
}

#[test]
fn a_group_scaled_on_its_way_shows_what_is_in_it_where_and_as_large_as_it_is() {
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let at = Group {
        translation: Point { x: 20.0, y: 20.0 },
        ..Group::default()
    };
    let mut painted = canvas_of(
        &session,
        vec![(2, group(at)), (3, filled(rect(0.0, 0.0, 30.0, 30.0), RED))],
        &[2],
    );
    painted.edit(&[Edit::Children {
        group: id(2),
        children: vec![id(3)],
    }]);
    session.settle();
    painted.edit(&[Edit::Animate(Animation {
        node: id(2),
        channel: Channel::Scale,
        target: [2.0, 2.0, 0.0, 0.0],
        velocity: None,
        curve: Curve::Spring { response: 4.0 },
        cookie: 1,
    })]);
    let red = |x: i32, y: i32, shot: &meridian::control::Image| shot.pixel(x, y) == [0xFF, 0, 0];
    // Its top left stays where it is, and it grows as a square.
    let mut seen = None;
    wait_until(
        || {
            let shot = session.screenshot();
            let side = (0..60).take_while(|by| red(21 + by, 21, &shot)).count();
            let down = (0..60).take_while(|by| red(21, 21 + by, &shot)).count();
            let grown = side > 31 && side < 58;
            if grown {
                seen = Some((side, down, red(20, 20, &shot), red(19, 30, &shot)));
            }
            grown
        },
        "the square on its way",
    );
    let (side, down, corner, before) = seen.unwrap();
    assert!(side.abs_diff(down) <= 1, "{side} across, {down} down");
    assert!(corner && !before, "it starts at (20, 20)");
    wait_until(|| painted.told().settled == [1], "the scale ended");
    session.settle();
    let shot = session.screenshot();
    assert!(red(79, 79, &shot) && !red(81, 50, &shot));
}

#[test]
fn a_group_fading_away_as_it_shrinks_shows_what_is_in_it_where_and_as_large_as_it_is() {
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let at = Group {
        translation: Point { x: 20.0, y: 20.0 },
        ..Group::default()
    };
    let mut painted = canvas_of(
        &session,
        vec![(2, group(at)), (3, filled(rect(0.0, 0.0, 60.0, 60.0), RED))],
        &[2],
    );
    painted.edit(&[Edit::Children {
        group: id(2),
        children: vec![id(3)],
    }]);
    session.settle();
    let away = |channel, target| {
        Edit::Animate(Animation {
            node: id(2),
            channel,
            target,
            velocity: None,
            curve: Curve::Spring { response: 4.0 },
            cookie: 1,
        })
    };
    // Off the canvas to the left where it comes to rest, but whole where it
    // starts, which is what is drawn.
    painted.edit(&[
        away(Channel::Scale, [0.5, 0.5, 0.0, 0.0]),
        away(Channel::Translation, [-40.0, 20.0, 0.0, 0.0]),
        away(Channel::Opacity, [0.0; 4]),
    ]);
    let red = |x: i32, y: i32, shot: &meridian::control::Image| {
        let [r, g, _] = shot.pixel(x, y);
        i32::from(r) - i32::from(BACKGROUND[0]) > 0x18
            && i32::from(g) < i32::from(BACKGROUND[1]) - 0x18
    };
    let mut seen = None;
    wait_until(
        || {
            let shot = session.screenshot();
            let row: Vec<i32> = (0..100).filter(|&x| red(x, 30, &shot)).collect();
            let (Some(&left), Some(&right)) = (row.first(), row.last()) else {
                return false;
            };
            let side = right - left + 1;
            let down = (0..70).take_while(|by| red(left, 21 + by, &shot)).count();
            let shrunk = left > 2 && side > 31 && side < 57;
            if shrunk {
                seen = Some((side, down, red(left, 20, &shot), red(left, 19, &shot)));
            }
            shrunk
        },
        "the square on its way",
    );
    let (side, down, top, above) = seen.unwrap();
    let across = usize::try_from(side).unwrap_or(0);
    assert!(across.abs_diff(down) <= 1, "{side} across, {down} down");
    assert!(top && !above, "its top stays at 20");
    wait_until(
        || painted.told().settled == [1, 1, 1],
        "the animations ended",
    );
    session.settle();
    assert_eq!(session.screenshot().pixel(30, 30), BACKGROUND);
}

#[test]
fn a_shake_swings_one_way_then_the_other_and_comes_to_rest_where_it_was() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    });
    let mut painted = canvas_of(
        &session,
        vec![(2, filled(rect(40.0, 0.0, 20.0, 100.0), RED))],
        &[2],
    );
    painted.edit(&[Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Translation,
        target: [0.0; 4],
        velocity: None,
        curve: Curve::Shake {
            swing: [-12.0, 0.0, 0.0, 0.0],
        },
        cookie: 7,
    })]);
    let red = |x| session.screenshot().pixel(x, 50) == [0xFF, 0, 0];
    wait_until(|| red(30), "swung left");
    wait_until(|| red(68) && !red(45), "swung right");
    wait_until(|| painted.told().settled == [7], "the shake ended");
    session.settle();
    assert!(red(40) && red(59) && !red(39) && !red(60));
}

#[test]
fn a_sweep_goes_to_its_far_end_and_back_until_another_animation_takes_its_place() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    });
    let mut painted = canvas_of(
        &session,
        vec![(2, filled(rect(40.0, 0.0, 20.0, 100.0), RED))],
        &[2],
    );
    let animate = |curve, cookie| {
        Edit::Animate(Animation {
            node: id(1),
            channel: Channel::Translation,
            target: [0.0; 4],
            velocity: None,
            curve,
            cookie,
        })
    };
    let sweep = Curve::Sweep {
        span: [-30.0, 0.0, 0.0, 0.0],
        travel: 0.1,
        wait: 0.1,
    };
    painted.edit(&[animate(sweep, 5)]);
    let red = |x| session.screenshot().pixel(x, 50) == [0xFF, 0, 0];
    // At a tenth of the pace each wait and crossing takes a second.
    wait_until(|| red(15) && !red(35), "at the far end");
    wait_until(|| red(55) && !red(35), "back");
    wait_until(|| red(15) && !red(35), "at the far end again");
    painted.edit(&[animate(Curve::Spring { response: 0.05 }, 6)]);
    wait_until(|| painted.told().settled.contains(&6), "settled");
    session.settle();
    assert!(red(40) && red(59) && !red(39) && !red(60));
}

#[test]
fn a_sweep_going_on_until_its_client_ends_it_leaves_the_session_idle() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    });
    let mut painted = canvas_of(
        &session,
        vec![(2, filled(rect(40.0, 0.0, 20.0, 100.0), RED))],
        &[2],
    );
    painted.edit(&[Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Translation,
        target: [0.0; 4],
        velocity: None,
        curve: Curve::Sweep {
            span: [-30.0, 0.0, 0.0, 0.0],
            travel: 0.1,
            wait: 0.1,
        },
        cookie: 0,
    })]);
    session.settle();
    let red = |x| session.screenshot().pixel(x, 50) == [0xFF, 0, 0];
    wait_until(|| red(15) && !red(35), "at the far end");
    wait_until(|| red(55) && !red(35), "back");
}

#[test]
fn a_leap_goes_on_until_told_to_land_and_comes_down_where_it_rests() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    });
    let mut painted = canvas_of(
        &session,
        vec![(2, filled(rect(0.0, 40.0, 100.0, 20.0), RED))],
        &[2],
    );
    let leap = |leaps| {
        Edit::Animate(Animation {
            node: id(1),
            channel: Channel::Translation,
            target: [0.0; 4],
            velocity: None,
            curve: Curve::Leap {
                height: [0.0, -30.0, 0.0, 0.0],
                period: 0.1,
                leaps,
            },
            cookie: leaps,
        })
    };
    painted.edit(&[leap(0)]);
    let red = |y| session.screenshot().pixel(50, y) == [0xFF, 0, 0];
    // A leap at a tenth of the pace takes a second: up, down, and up again.
    wait_until(|| red(15) && !red(55), "up");
    wait_until(|| red(55), "down");
    wait_until(|| red(15) && !red(55), "up again");
    painted.edit(&[leap(1)]);
    wait_until(|| painted.told().settled == [1], "landed");
    session.settle();
    assert!(red(40) && red(59) && !red(39) && !red(60));
}

#[test]
fn a_sharp_shadow_is_spread_round_its_rectangle_and_not_under_it() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![(2, shadow((0.0, 0.0), 0.0, 4.0, false))],
        &[2],
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(100, 50), BACKGROUND);
    assert_eq!(shot.pixel(60, 50), BACKGROUND);
    assert_eq!(shot.pixel(58, 50), [0, 0, 0]);
    assert_eq!(shot.pixel(100, 72), [0, 0, 0]);
    assert_eq!(shot.pixel(54, 50), BACKGROUND);
    assert_eq!(shot.pixel(100, 76), BACKGROUND);
}

#[test]
fn a_blurred_shadow_fades_outwards_and_falls_where_it_is_moved() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![(2, shadow((0.0, 6.0), 12.0, 0.0, false))],
        &[2],
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(100, 50), BACKGROUND);
    let below: Vec<u8> = (71..95).map(|y| shot.pixel(100, y)[1]).collect();
    assert!(below[0] < BACKGROUND[1] - 60, "{below:?}");
    assert!(below.windows(2).all(|pair| pair[0] <= pair[1]), "{below:?}");
    assert_eq!(*below.last().unwrap(), BACKGROUND[1], "{below:?}");
    // Moved down, it shows more below than above.
    let above = shot.pixel(100, 27)[1];
    let under = shot.pixel(100, 72)[1];
    assert!(under + 20 < above, "above {above}, below {under}");
}

#[test]
fn an_inset_shadow_darkens_inside_the_edge_only() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![(2, shadow((0.0, 0.0), 0.0, 6.0, true))],
        &[2],
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(62, 50), [0, 0, 0]);
    assert_eq!(shot.pixel(100, 33), [0, 0, 0]);
    assert_eq!(shot.pixel(100, 50), BACKGROUND);
    assert_eq!(shot.pixel(58, 50), BACKGROUND);
    assert_eq!(shot.pixel(100, 28), BACKGROUND);
}

#[test]
fn a_rounded_shadow_keeps_its_corners_round() {
    let session = Session::start();
    let rounded = NodeData::Shadow(Shadow {
        radii: [16.0; 4],
        ..match shadow((0.0, 0.0), 0.0, 8.0, false) {
            NodeData::Shadow(shadow) => shadow,
            _ => unreachable!(),
        }
    });
    let _painted = canvas_of(&session, vec![(2, rounded)], &[2]);
    let shot = session.screenshot();
    // The spread corner's radius is 24 about (76, 46): its very corner
    // stays clear, a point just inside the curve is dark.
    assert_eq!(shot.pixel(53, 23), BACKGROUND);
    assert_eq!(shot.pixel(60, 30), [0, 0, 0]);
    assert_eq!(shot.pixel(53, 50), [0, 0, 0]);
}

fn grouped(session: &Session, look: Group, more: Vec<(u32, NodeData)>) -> Painted {
    let mut nodes = vec![
        (2, group(look)),
        (3, filled(rect(40.0, 20.0, 100.0, 50.0), RED)),
    ];
    let mut inside = vec![id(3)];
    for (n, node) in more {
        inside.push(id(n));
        nodes.push((n, node));
    }
    let mut painted = canvas_of(session, nodes, &[2]);
    painted.edit(&[Edit::Children {
        group: id(2),
        children: inside,
    }]);
    session.settle();
    painted
}

fn blend(over: [u8; 3], alpha: f32, under: [u8; 3]) -> [u8; 3] {
    [0, 1, 2]
        .map(|i| (f32::from(over[i]) * alpha + f32::from(under[i]) * (1.0 - alpha)).round() as u8)
}

fn near(seen: [u8; 3], expected: [u8; 3]) -> bool {
    seen.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 2)
}

#[test]
fn a_faded_group_fades_as_one_picture() {
    let session = Session::start();
    let faded = Group {
        opacity: 0.5,
        ..Group::default()
    };
    let _painted = grouped(
        &session,
        faded,
        vec![(4, filled(rect(90.0, 20.0, 100.0, 50.0), BLUE))],
    );
    let shot = session.screenshot();
    // Where blue covers red, no red shows through it.
    let over = shot.pixel(110, 40);
    assert!(near(over, blend([0, 0, 0xFF], 0.5, BACKGROUND)), "{over:?}");
    let red = shot.pixel(60, 40);
    assert!(near(red, blend([0xFF, 0, 0], 0.5, BACKGROUND)), "{red:?}");
}

#[test]
fn a_canvas_faded_whole_fades_as_one_picture() {
    let session = Session::start();
    let mut painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 100.0, 100.0), RED)),
            (3, filled(rect(50.0, 0.0, 100.0, 100.0), BLUE)),
        ],
        &[2, 3],
    );
    let _faded = painted.fade(0.5);
    session.settle();
    let shot = session.screenshot();
    // Where blue covers red, only blue shows, faded over the background.
    assert!(
        near(shot.pixel(75, 50), blend([0, 0, 0xFF], 0.5, BACKGROUND)),
        "{:?}",
        shot.pixel(75, 50)
    );
    assert!(near(
        shot.pixel(25, 50),
        blend([0xFF, 0, 0], 0.5, BACKGROUND)
    ));
}

#[test]
fn the_pictures_of_a_canvas_go_with_its_surface() {
    let session = Session::start();
    let mut painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 100.0, 100.0), RED)),
            (3, filled(rect(50.0, 0.0, 100.0, 100.0), BLUE)),
        ],
        &[2, 3],
    );
    let _faded = painted.fade(0.5);
    session.settle();
    let pictures = || match session.request(Request::GpuMemory) {
        Response::GpuMemory { held, .. } => held
            .iter()
            .filter(|holding| holding.what == "faded canvas")
            .map(|holding| holding.textures)
            .sum::<usize>(),
        other => panic!("{other:?}"),
    };
    assert!(pictures() > 0, "faded whole, it is drawn as one picture");
    painted.destroy_surface();
    session.settle();
    assert_eq!(pictures(), 0);
}

#[test]
fn a_rounded_clip_cuts_the_corners_of_what_is_in_it() {
    let session = Session::start();
    let cut = Group {
        clip: Some(Clip {
            rect: rect(40.0, 20.0, 100.0, 50.0),
            radii: [20.0; 4],
            fade: Point::default(),
        }),
        ..Group::default()
    };
    let _painted = grouped(&session, cut, Vec::new());
    let shot = session.screenshot();
    assert_eq!(shot.pixel(41, 21), BACKGROUND);
    assert_eq!(shot.pixel(138, 68), BACKGROUND);
    assert_eq!(shot.pixel(90, 21), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(52, 32), [0xFF, 0, 0]);
}

#[test]
fn a_rounded_group_running_past_the_canvas_shows_what_is_in_it_where_it_is_moved() {
    let session = Session::start();
    // Rows 50 high, red and blue in turn, down a rounded group of 1200.
    let rows: Vec<(u32, NodeData)> = (0..24)
        .map(|row| {
            let color = if row % 2 == 0 { RED } else { BLUE };
            (
                10 + row,
                filled(rect(20.0, row as f32 * 50.0, 160.0, 50.0), color),
            )
        })
        .collect();
    let at = |y: f32| Group {
        translation: Point { x: 0.0, y },
        clip: Some(Clip {
            rect: rect(20.0, 0.0, 160.0, 1200.0),
            radii: [10.0; 4],
            fade: Point::default(),
        }),
        ..Group::default()
    };
    let mut painted = canvas_of(&session, vec![(2, group(at(10.0)))], &[2]);
    let mut edits: Vec<Edit> = rows
        .into_iter()
        .map(|(n, node)| Edit::Node { id: id(n), node })
        .collect();
    edits.push(Edit::Children {
        group: id(2),
        children: (10..34).map(id).collect(),
    });
    painted.edit(&edits);
    session.settle();
    for y in [-20.0, -620.0, -625.0] {
        painted.edit(&[Edit::Node {
            id: id(2),
            node: group(at(y)),
        }]);
        session.settle();
    }
    // At -625 the group's top is far above; row 12, red, starts at -25.
    let shot = session.screenshot();
    assert_eq!(shot.pixel(100, 10), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(100, 40), [0, 0, 0xFF]);
    assert_eq!(shot.pixel(100, 80), [0xFF, 0, 0]);
    painted.edit(&[Edit::Node {
        id: id(2),
        node: group(at(30.0)),
    }]);
    session.settle();
    let shot = session.screenshot();
    assert_eq!(shot.pixel(21, 31), BACKGROUND, "the top left corner is cut");
    assert_eq!(shot.pixel(100, 50), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(100, 90), [0, 0, 0xFF]);
}

#[test]
fn a_rounded_group_moved_by_parts_of_a_pixel_is_not_drawn_again() {
    let folder = tempfile::tempdir().unwrap();
    let log = folder.path().join("pacing");
    let session = Session::configured(|config| config.pacing_log = Some(log.clone()));
    let at = |y: f32| Group {
        translation: Point { x: 0.0, y },
        clip: Some(Clip {
            rect: rect(20.0, 0.0, 150.0, 60.0),
            radii: [10.0; 4],
            fade: Point::default(),
        }),
        ..Group::default()
    };
    let rows = [(3, 0.0, RED), (4, 20.0, BLUE), (5, 40.0, RED)]
        .map(|(n, y, color)| (n, filled(rect(20.0, y, 150.0, 20.0), color)));
    let mut nodes = vec![(2, group(at(10.0)))];
    nodes.extend(rows);
    let mut painted = canvas_of(&session, nodes, &[2]);
    painted.edit(&[Edit::Children {
        group: id(2),
        children: vec![id(3), id(4), id(5)],
    }]);
    session.settle();
    let drawn = || {
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .filter(|line| line.starts_with("gpu "))
            .flat_map(|line| line.split(" passes=").nth(1).unwrap_or("").split(','))
            .filter(|pass| pass.starts_with("150x"))
            .count()
    };
    let before = drawn();
    assert!(before > 0, "the group is pictured");
    for y in [10.3, 10.6, 10.9, 11.2, 11.5, 11.8] {
        painted.edit(&[Edit::Node {
            id: id(2),
            node: group(at(y)),
        }]);
        session.settle();
    }
    assert_eq!(drawn(), before, "moved, its picture is drawn again");
}

#[test]
fn a_rounded_window_shows_all_it_draws_near_its_corners_and_cuts_only_them() {
    let session = Session::start();
    let mut painted = Painted::window(session.connect(), "rounded", 24);
    painted.edit(&[
        Edit::Size {
            width: 600,
            height: 400,
        },
        Edit::Node {
            id: id(1),
            node: group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: filled(rect(0.0, 0.0, 600.0, 400.0), RED),
        },
        Edit::Node {
            id: id(3),
            node: filled(rect(60.0, 60.0, 40.0, 40.0), BLUE),
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(3)],
        },
        Edit::Root(Some(id(1))),
    ]);
    let window = session.wait_window("rounded");
    session.settle();
    let shot = session.screenshot();
    let (x, y) = (window.x, window.y);
    assert_eq!(shot.pixel(x + 80, y + 80), [0, 0, 0xFF]);
    assert_eq!(shot.pixel(x + 300, y + 200), [0xFF, 0, 0]);
    assert_ne!(shot.pixel(x, y), [0xFF, 0, 0], "the corner is cut");
}

#[test]
fn a_clip_fades_out_what_reaches_past_a_side_and_leaves_the_others_sharp() {
    let session = Session::start();
    let cut = Group {
        clip: Some(Clip {
            rect: rect(40.0, 20.0, 100.0, 50.0),
            radii: [0.0; 4],
            fade: Point { x: 20.0, y: 0.0 },
        }),
        ..Group::default()
    };
    let _painted = grouped(
        &session,
        cut,
        vec![(4, filled(rect(130.0, 20.0, 80.0, 50.0), RED))],
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(41, 40), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(110, 40), [0xFF, 0, 0]);
    // Half way into the fade at the right, where the red runs past.
    let half = shot.pixel(130, 40);
    assert!(
        near(half, blend([0xFF, 0, 0], 0.475, BACKGROUND)),
        "{half:?}"
    );
    assert!(near(
        shot.pixel(139, 40),
        blend([0xFF, 0, 0], 0.025, BACKGROUND)
    ));
    assert_eq!(shot.pixel(141, 40), BACKGROUND);
}

#[test]
fn a_clip_fades_its_ends_as_far_as_a_group_cut_in_it_goes_on_past_them() {
    let session = Session::start();
    let cut = Group {
        clip: Some(Clip {
            rect: rect(40.0, 20.0, 100.0, 50.0),
            radii: [0.0; 4],
            fade: Point { x: 0.0, y: 20.0 },
        }),
        ..Group::default()
    };
    // Nothing drawn of it past the ends, as a scroll view's content made
    // only where it shows: 10 pixels on past the top, 40 past the bottom.
    let content = group(Group {
        clip: Some(Clip {
            rect: rect(40.0, 10.0, 100.0, 100.0),
            radii: [0.0; 4],
            fade: Point::default(),
        }),
        ..Group::default()
    });
    let _painted = grouped(&session, cut, vec![(4, content)]);
    let shot = session.screenshot();
    // A pixel over is not counted: the top fades over 9 pixels, the bottom
    // over all 20.
    let top = shot.pixel(90, 24);
    assert!(near(top, blend([0xFF, 0, 0], 0.5, BACKGROUND)), "{top:?}");
    let bottom = shot.pixel(90, 60);
    assert!(
        near(bottom, blend([0xFF, 0, 0], 0.475, BACKGROUND)),
        "{bottom:?}"
    );
    assert_eq!(shot.pixel(90, 45), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(41, 45), [0xFF, 0, 0], "the sides stay sharp");
}

#[test]
fn a_group_casts_its_shadow_under_what_it_draws() {
    let session = Session::start();
    let casting = Group {
        shadows: vec![DropShadow {
            offset: Point { x: 0.0, y: 10.0 },
            blur: 0.0,
            color: [0.0, 0.0, 0.0, 1.0],
        }],
        ..Group::default()
    };
    let _painted = grouped(&session, casting, Vec::new());
    let shot = session.screenshot();
    assert_eq!(shot.pixel(90, 40), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(90, 75), [0, 0, 0]);
    assert_eq!(shot.pixel(90, 81), BACKGROUND);
    assert_eq!(shot.pixel(90, 25), [0xFF, 0, 0]);
}

#[test]
fn a_blurred_shadow_fades_away_from_what_casts_it() {
    let session = Session::start();
    let casting = Group {
        shadows: vec![DropShadow {
            offset: Point { x: 0.0, y: 0.0 },
            blur: 40.0,
            color: [0.0, 0.0, 0.0, 1.0],
        }],
        ..Group::default()
    };
    let _painted = grouped(&session, casting, Vec::new());
    let shot = session.screenshot();
    let below: Vec<u8> = (71..100).map(|y| shot.pixel(90, y)[1]).collect();
    assert!(below[0] < BACKGROUND[1] - 40, "{below:?}");
    assert!(
        below.windows(2).all(|pair| pair[0] <= pair[1] + 1),
        "{below:?}"
    );
    assert!(below[28] > below[0] + 30, "{below:?}");
}

#[test]
fn a_faded_shadow_fades_with_what_casts_it_and_does_not_show_through() {
    let session = Session::start();
    let casting = Group {
        opacity: 0.5,
        shadows: vec![DropShadow {
            offset: Point { x: 0.0, y: 10.0 },
            blur: 0.0,
            color: [0.0, 0.0, 0.0, 1.0],
        }],
        ..Group::default()
    };
    let _painted = grouped(&session, casting, Vec::new());
    let shot = session.screenshot();
    let over = shot.pixel(90, 60);
    assert!(near(over, blend([0xFF, 0, 0], 0.5, BACKGROUND)), "{over:?}");
    let shadow = shot.pixel(90, 75);
    assert!(
        near(shadow, blend([0, 0, 0], 0.5, BACKGROUND)),
        "{shadow:?}"
    );
}

#[test]
fn a_filter_darkens_greys_and_blurs_what_is_in_it() {
    let session = Session::start();
    let dark = Group {
        filter: Some(Filter {
            blur: 0.0,
            brightness: 0.5,
            saturation: 1.0,
        }),
        ..Group::default()
    };
    let mut painted = grouped(&session, dark, Vec::new());
    let seen = session.screenshot().pixel(90, 40);
    assert!(near(seen, [0x80, 0, 0]), "{seen:?}");
    painted.edit(&[Edit::Node {
        id: id(2),
        node: group(Group {
            filter: Some(Filter {
                blur: 0.0,
                brightness: 1.0,
                saturation: 0.0,
            }),
            ..Group::default()
        }),
    }]);
    session.settle();
    let grey = session.screenshot().pixel(90, 40);
    assert!(
        grey[0] == grey[1] && grey[1] == grey[2] && grey[0] > 0,
        "{grey:?}"
    );
    painted.edit(&[Edit::Node {
        id: id(2),
        node: group(Group {
            filter: Some(Filter {
                blur: 4.0,
                brightness: 1.0,
                saturation: 1.0,
            }),
            ..Group::default()
        }),
    }]);
    session.settle();
    let shot = session.screenshot();
    // Red spreads past the rectangle's edge, and its edge is no longer red
    // all through.
    let past = shot.pixel(90, 73);
    assert!(
        past[0] > BACKGROUND[0] && past[1] < BACKGROUND[1],
        "{past:?}"
    );
    let edge = shot.pixel(90, 69);
    assert!(edge[1] > 0x10, "{edge:?}");
    assert_eq!(shot.pixel(90, 45), [0xFF, 0, 0]);
}

#[test]
fn nothing_shows_past_the_canvas_size() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![(2, filled(rect(150.0, 50.0, 200.0, 100.0), RED))],
        &[2],
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(199, 99), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(200, 60), BACKGROUND);
    assert_eq!(shot.pixel(160, 100), BACKGROUND);
}

fn over_red_and_blue(nodes: Vec<(u32, NodeData)>, root: u32) -> (Session, Vec<Running>, Painted) {
    let session = Session::configured(|config| config.output_size = Some(Size::from((800, 500))));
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
    let mut painted = Painted::at_top_left(session.connect(), (800, 500));
    let mut edits = vec![Edit::Size {
        width: 800,
        height: 500,
    }];
    edits.extend(
        nodes
            .into_iter()
            .map(|(n, node)| Edit::Node { id: id(n), node }),
    );
    edits.push(Edit::Root(Some(id(root))));
    painted.edit(&edits);
    session.settle();
    (session, clients, painted)
}

fn pane() -> NodeData {
    NodeData::Glass(Glass {
        rect: rect(300.0, 150.0, 200.0, 100.0),
        radii: [20.0; 4],
        opacity: 1.0,
        contrast: Contrast::None,
        frost: 4,
        fade: 0.0,
    })
}

fn mixed(color: [u8; 3]) -> bool {
    color[0] > 0x40 && color[2] > 0x60
}

#[test]
fn glass_blurs_what_the_canvas_draws_under_it_with_what_is_behind() {
    let (session, _clients, mut painted) = over_red_and_blue(
        vec![
            (1, group(Group::default())),
            (
                2,
                filled(rect(300.0, 150.0, 20.0, 100.0), [0.0, 1.0, 0.0, 0.5]),
            ),
            (3, pane()),
        ],
        1,
    );
    painted.edit(&[Edit::Children {
        group: id(1),
        children: vec![id(2), id(3)],
    }]);
    session.settle();
    let shot = session.screenshot();
    // What shows is the blur of what is under it, in the canvas and behind
    // it: red and blue mixed where they meet, and the green drawn before
    // it spread out past where it is drawn.
    let middle = shot.pixel(400, 200);
    assert!(mixed(middle), "{middle:?}");
    let green = shot.pixel(310, 200);
    assert!(green[1] < 0x80, "{green:?}");
    let spread = shot.pixel(340, 200);
    assert!(spread[1] > 0x2C, "{spread:?}");
    assert_eq!(shot.pixel(100, 200), [0xE0, 0x20, 0x20]);
    // Drawn after it, the green goes over the glass as it is.
    painted.edit(&[Edit::Children {
        group: id(1),
        children: vec![id(3), id(2)],
    }]);
    session.settle();
    let shot = session.screenshot();
    let green = shot.pixel(310, 200);
    assert!(green[1] > 0x80, "{green:?}");
    let beside = shot.pixel(340, 200);
    assert!(beside[1] < 0x28, "{beside:?}");
}

#[test]
fn glass_in_a_group_drawn_on_its_own_still_shows_what_is_behind() {
    let casting = Group {
        shadows: vec![DropShadow {
            offset: Point { x: 0.0, y: 8.0 },
            blur: 16.0,
            color: [0.0, 0.0, 0.0, 0.5],
        }],
        ..Group::default()
    };
    let (session, _clients, mut painted) = over_red_and_blue(
        vec![
            (1, group(casting)),
            (2, pane()),
            (
                3,
                filled(rect(320.0, 170.0, 20.0, 20.0), [0.0, 1.0, 0.0, 1.0]),
            ),
        ],
        1,
    );
    painted.edit(&[Edit::Children {
        group: id(1),
        children: vec![id(2), id(3)],
    }]);
    session.settle();
    let shot = session.screenshot();
    let middle = shot.pixel(400, 200);
    assert!(mixed(middle), "{middle:?}");
    assert_eq!(shot.pixel(330, 180), [0, 0xFF, 0]);
}

const SANS: &str = meridian_testing::FONT;

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

const EMOJI: &str = "/usr/share/fonts/google-noto-color-emoji-fonts/Noto-COLRv1.ttf";

fn glyph_of(character: char, size: f32) -> (u32, [f32; 4]) {
    let data = std::fs::read(SANS).unwrap();
    let font = FontRef::new(&data).unwrap();
    let glyph = font.charmap().map(character).unwrap();
    let bounds = font
        .glyph_metrics(Ppem::new(size), LocationRef::default())
        .bounds(glyph)
        .unwrap();
    (
        glyph.to_u32(),
        [bounds.x_min, -bounds.y_max, bounds.x_max, -bounds.y_min],
    )
}

fn text(glyph: u32, size: f32, origin: (f32, f32), offsets: &[f32]) -> NodeData {
    NodeData::Text(Text {
        origin: Point {
            x: origin.0,
            y: origin.1,
        },
        font: FontId(1),
        size,
        color: BLACK,
        skew: 0.0,
        embolden: false,
        glyphs: offsets
            .iter()
            .map(|&x| Glyph {
                id: glyph,
                offset: Point { x, y: 0.0 },
            })
            .collect(),
    })
}

fn dark(color: [u8; 3]) -> bool {
    color.iter().all(|&channel| channel < 0x20)
}

#[track_caller]
fn drawn_at(session: &Session, pen: (f32, f32), [left, top, right, bottom]: [f32; 4]) {
    let at = |x: f32, y: f32| (x.round() as i32, y.round() as i32);
    let middle = at(
        pen.0 + f32::midpoint(left, right),
        pen.1 + f32::midpoint(top, bottom),
    );
    wait_until(
        || dark(session.screenshot().pixel(middle.0, middle.1)),
        "the glyph drawn",
    );
    let shot = session.screenshot();
    for (x, y) in [
        at(pen.0 + left - 3.0, pen.1 + f32::midpoint(top, bottom)),
        at(pen.0 + right + 3.0, pen.1 + f32::midpoint(top, bottom)),
        at(pen.0 + f32::midpoint(left, right), pen.1 + top - 3.0),
        at(pen.0 + f32::midpoint(left, right), pen.1 + bottom + 3.0),
    ] {
        assert_eq!(shot.pixel(x, y), [0xFF; 3], "at ({x}, {y})");
    }
}

#[test]
fn text_is_drawn_in_its_font_where_its_glyphs_are() {
    let session = Session::start();
    let (glyph, bounds) = glyph_of('I', 60.0);
    let mut painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 200.0, 100.0), WHITE)),
            (3, text(glyph, 60.0, (30.0, 70.0), &[10.0])),
        ],
        &[2, 3],
    );
    let _font = painted.font(1, SANS, &[]);
    drawn_at(&session, (40.0, 70.0), bounds);
}

#[test]
fn a_colour_glyph_is_drawn_in_its_own_colours_whatever_the_text_colour() {
    let session = Session::start();
    let data = std::fs::read(EMOJI).unwrap();
    let font = FontRef::new(&data).unwrap();
    let glyph = font.charmap().map('\u{1F600}').unwrap();
    let bounds = font
        .color_glyphs()
        .get(glyph)
        .and_then(|painted| painted.bounding_box(LocationRef::default(), Ppem::new(60.0)))
        .unwrap();
    let (top, bottom) = (-bounds.y_max, -bounds.y_min);
    let mut painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 200.0, 100.0), WHITE)),
            (3, text(glyph.to_u32(), 60.0, (30.0, 70.0), &[10.0])),
        ],
        &[2, 3],
    );
    let _font = painted.font(1, EMOJI, &[]);
    // The grinning face's forehead, above its eyes, is yellow.
    let forehead = (
        (40.0 + f32::midpoint(bounds.x_min, bounds.x_max)).round() as i32,
        (70.0 + top + (bottom - top) * 0.12).round() as i32,
    );
    wait_until(
        || {
            let [red, green, blue] = session.screenshot().pixel(forehead.0, forehead.1);
            red > 0xD0 && green > 0xA0 && blue < 0x60
        },
        "the face drawn yellow",
    );
}

#[test]
fn text_in_a_scaled_group_is_drawn_from_its_outline_at_that_size() {
    let session = Session::start();
    let (glyph, bounds) = glyph_of('I', 60.0);
    let mut painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 200.0, 100.0), WHITE)),
            (
                3,
                group(Group {
                    scale: Point { x: 2.0, y: 2.0 },
                    ..Group::default()
                }),
            ),
            (4, text(glyph, 30.0, (15.0, 35.0), &[5.0])),
        ],
        &[2, 3],
    );
    painted.edit(&[Edit::Children {
        group: id(3),
        children: vec![id(4)],
    }]);
    let _font = painted.font(1, SANS, &[]);
    drawn_at(&session, (40.0, 70.0), bounds);
}

#[test]
fn text_of_more_glyphs_than_an_element_draws_shows_them_all() {
    let session = Session::start();
    let (glyph, bounds) = glyph_of('I', 40.0);
    let offsets: Vec<f32> = (0..36).map(|at| at as f32 * 5.5).collect();
    let mut painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 200.0, 100.0), WHITE)),
            (3, text(glyph, 40.0, (0.0, 60.0), &offsets)),
        ],
        &[2, 3],
    );
    let _font = painted.font(1, SANS, &[]);
    for x in [offsets[0], offsets[31], offsets[32], offsets[35]] {
        let middle = (
            (x + f32::midpoint(bounds[0], bounds[2])).round() as i32,
            (60.0 + f32::midpoint(bounds[1], bounds[3])).round() as i32,
        );
        wait_until(
            || dark(session.screenshot().pixel(middle.0, middle.1)),
            "every glyph drawn",
        );
    }
}

#[test]
fn text_in_a_destroyed_font_draws_nothing() {
    let session = Session::start();
    let (glyph, bounds) = glyph_of('I', 60.0);
    let mut painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 200.0, 100.0), WHITE)),
            (3, text(glyph, 60.0, (30.0, 70.0), &[10.0])),
        ],
        &[2, 3],
    );
    let font = painted.font(1, SANS, &[]);
    drawn_at(&session, (40.0, 70.0), bounds);
    font.destroy();
    painted.edit(&[]);
    let middle = (
        (40.0 + f32::midpoint(bounds[0], bounds[2])).round() as i32,
        (70.0 + f32::midpoint(bounds[1], bounds[3])).round() as i32,
    );
    wait_until(
        || session.screenshot().pixel(middle.0, middle.1) == [0xFF; 3],
        "the glyph gone",
    );
}

fn stem_widths(session: &Session, x: i32) -> (usize, usize) {
    let (_, [_, top, _, bottom]) = glyph_of('I', 60.0);
    let y = (70.0 + f32::midpoint(top, bottom)).round() as i32;
    let shot = session.screenshot();
    let dark_in = |from: i32, to: i32| (from..to).filter(|&x| dark(shot.pixel(x, y))).count();
    (dark_in(0, x), dark_in(x, 200))
}

#[test]
fn a_font_is_drawn_at_the_point_its_coordinates_give_on_its_axes() {
    let session = Session::start();
    let (glyph, bounds) = glyph_of('I', 60.0);
    let mut heavy = text(glyph, 60.0, (130.0, 70.0), &[0.0]);
    if let NodeData::Text(text) = &mut heavy {
        text.font = FontId(2);
    }
    let mut painted = canvas_of(
        &session,
        vec![
            (2, filled(rect(0.0, 0.0, 200.0, 100.0), WHITE)),
            (3, text(glyph, 60.0, (30.0, 70.0), &[0.0])),
            (4, heavy),
        ],
        &[2, 3, 4],
    );
    // As heavy as it goes: as far as its weight axis goes, the axes
    // before it at their defaults.
    let data = std::fs::read(SANS).unwrap();
    let weight = FontRef::new(&data)
        .unwrap()
        .axes()
        .iter()
        .position(|axis| axis.tag() == skrifa::Tag::new(b"wght"))
        .unwrap();
    let mut coords = vec![0; weight + 1];
    // Far past the end, as far as it goes.
    coords[weight] = i16::MAX;
    let _regular = painted.font(1, SANS, &[]);
    let _heavy = painted.font(2, SANS, &coords);
    drawn_at(&session, (30.0, 70.0), bounds);
    wait_until(
        || {
            let (regular, heavy) = stem_widths(&session, 100);
            regular > 0 && heavy > regular + 2
        },
        "a heavier stem",
    );
}

#[test]
fn a_font_with_fewer_axes_than_coordinates_fails() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    let _font = painted.font(1, SANS, &[0; 50]);
    wait_until(|| !painted.told().failed.is_empty(), "the failure");
    let failed = painted.told().failed.join("\n");
    assert!(failed.contains("50 coordinates for"), "{failed}");
}

#[test]
fn a_font_outside_the_font_directories_or_missing_fails() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    let _outside = painted.font(1, "/etc/passwd", &[]);
    let _missing = painted.font(2, "/usr/share/fonts/none-such.ttf", &[]);
    let _relative = painted.font(3, "fonts/none-such.ttf", &[]);
    wait_until(|| painted.told().failed.len() == 3, "three failures");
    let failed = painted.told().failed.join("\n");
    assert!(failed.contains("none of the font directories"), "{failed}");
    assert!(failed.contains("not an absolute path"), "{failed}");
}

#[test]
fn a_font_handle_in_use_or_broken_coordinates_end_the_client() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    let _first = painted.font(1, SANS, &[]);
    let _second = painted.font(1, SANS, &[]);
    let error = painted.error().unwrap();
    assert!(error.contains("font 1 exists"), "{error}");

    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    let _font = painted.raw_font(1, SANS, &[0; 3]);
    let error = painted.error().unwrap();
    assert!(error.contains("3 bytes of coordinates"), "{error}");
}

fn at(x: f32, y: f32) -> Point {
    Point { x, y }
}

fn square(elements: &mut Vec<PathElement>, x: f32, y: f32, side: f32) {
    elements.extend([
        PathElement::Move(at(x, y)),
        PathElement::Line(at(x + side, y)),
        PathElement::Line(at(x + side, y + side)),
        PathElement::Line(at(x, y + side)),
        PathElement::Close,
    ]);
}

#[test]
fn a_path_is_filled_as_its_rule_says() {
    let session = Session::start();
    let mut nested = Vec::new();
    square(&mut nested, 10.0, 10.0, 80.0);
    square(&mut nested, 30.0, 30.0, 40.0);
    let filled = |rule, offset: f32| {
        let mut elements = nested.clone();
        for element in &mut elements {
            if let PathElement::Move(point) | PathElement::Line(point) = element {
                point.x += offset;
            }
        }
        NodeData::Path(Path {
            elements,
            paint: Paint::Fill { rule, color: RED },
        })
    };
    let _painted = canvas_of(
        &session,
        vec![
            (2, filled(FillRule::NonZero, 0.0)),
            (3, filled(FillRule::EvenOdd, 100.0)),
        ],
        &[2, 3],
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(20, 50), [0xFF, 0, 0]);
    assert_eq!(
        shot.pixel(50, 50),
        [0xFF, 0, 0],
        "a hole only even-odd leaves"
    );
    assert_eq!(shot.pixel(120, 50), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(150, 50), BACKGROUND);
    assert_eq!(shot.pixel(5, 50), BACKGROUND);
    assert_eq!(shot.pixel(95, 50), BACKGROUND);
}

fn stroke(cap: Cap, dashes: Vec<f32>) -> Stroke {
    Stroke {
        width: 10.0,
        cap,
        join: Join::Miter,
        miter_limit: 4.0,
        dashes,
        dash_offset: 0.0,
        color: BLUE,
    }
}

fn line(y: f32, stroke: Stroke) -> NodeData {
    NodeData::Path(Path {
        elements: vec![
            PathElement::Move(at(40.0, y)),
            PathElement::Line(at(160.0, y)),
        ],
        paint: Paint::Stroke(stroke),
    })
}

#[test]
fn a_stroke_is_drawn_round_its_line_and_capped_as_it_says() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![
            (2, line(20.0, stroke(Cap::Butt, Vec::new()))),
            (3, line(50.0, stroke(Cap::Square, Vec::new()))),
            (4, line(80.0, stroke(Cap::Round, Vec::new()))),
        ],
        &[2, 3, 4],
    );
    let shot = session.screenshot();
    for y in [20, 50, 80] {
        assert_eq!(shot.pixel(100, y), [0, 0, 0xFF], "the line at {y}");
        assert_eq!(
            shot.pixel(100, y + 3),
            [0, 0, 0xFF],
            "inside its width at {y}"
        );
        assert_eq!(shot.pixel(100, y + 7), BACKGROUND, "past its width at {y}");
    }
    assert_eq!(shot.pixel(37, 20), BACKGROUND, "a butt cap ends at the end");
    assert_eq!(
        shot.pixel(37, 50),
        [0, 0, 0xFF],
        "a square cap reaches past it"
    );
    assert_eq!(shot.pixel(37, 54), [0, 0, 0xFF], "to its corner");
    assert_eq!(shot.pixel(37, 80), [0, 0, 0xFF], "as a round one does");
    assert_eq!(shot.pixel(36, 84), BACKGROUND, "but not to its corner");
}

#[test]
fn a_dashed_stroke_is_drawn_on_and_off_and_an_odd_list_twice_over() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![
            (2, line(20.0, stroke(Cap::Butt, vec![20.0, 10.0]))),
            (3, line(60.0, stroke(Cap::Butt, vec![20.0, 10.0, 5.0]))),
        ],
        &[2, 3],
    );
    let shot = session.screenshot();
    // From 40: on to 60, off to 70, on to 90.
    assert_eq!(shot.pixel(50, 20), [0, 0, 0xFF]);
    assert_eq!(shot.pixel(65, 20), BACKGROUND);
    assert_eq!(shot.pixel(80, 20), [0, 0, 0xFF]);
    // Taken as 20 on, 10 off, 5 on, 20 off, 10 on, 5 off: from 60, off to
    // 70, on to 75, off to 95, on to 105, off to 110, on again.
    for (x, on) in [
        (65, false),
        (72, true),
        (85, false),
        (100, true),
        (107, false),
        (120, true),
    ] {
        let expected = if on { [0, 0, 0xFF] } else { BACKGROUND };
        assert_eq!(shot.pixel(x, 60), expected, "at {x}");
    }
}

#[test]
fn a_path_moved_by_whole_pixels_is_drawn_where_it_went() {
    let session = Session::start();
    let mut elements = Vec::new();
    square(&mut elements, 10.0, 10.0, 30.0);
    let mut painted = canvas_of(
        &session,
        vec![
            (
                2,
                NodeData::Path(Path {
                    elements,
                    paint: Paint::Fill {
                        rule: FillRule::NonZero,
                        color: RED,
                    },
                }),
            ),
            (3, group(Group::default())),
        ],
        &[3],
    );
    painted.edit(&[Edit::Children {
        group: id(3),
        children: vec![id(2)],
    }]);
    session.settle();
    assert_eq!(session.screenshot().pixel(25, 25), [0xFF, 0, 0]);
    painted.edit(&[Edit::Node {
        id: id(3),
        node: group(Group {
            translation: at(100.0, 20.0),
            ..Group::default()
        }),
    }]);
    session.settle();
    let shot = session.screenshot();
    assert_eq!(shot.pixel(25, 25), BACKGROUND);
    assert_eq!(shot.pixel(125, 45), [0xFF, 0, 0]);
    assert_eq!(shot.pixel(141, 45), BACKGROUND);
}

#[test]
fn a_glyph_larger_than_a_page_of_them_is_drawn_all_the_same() {
    let session = Session::start();
    let size = 1500.0;
    let (glyph, bounds) = glyph_of('I', size);
    assert!(bounds[3] - bounds[1] > 1024.0, "{bounds:?} fits a page");
    // The stem's middle across, at the top of the screen.
    let origin = (
        300.0 - f32::midpoint(bounds[0], bounds[2]),
        100.0 - bounds[1],
    );
    let mut painted = Painted::at_top_left(session.connect(), (960, 640));
    painted.edit(&[
        Edit::Size {
            width: 960,
            height: 640,
        },
        Edit::Node {
            id: id(1),
            node: group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: filled(rect(0.0, 0.0, 960.0, 640.0), WHITE),
        },
        Edit::Node {
            id: id(3),
            node: text(glyph, size, origin, &[0.0]),
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(3)],
        },
        Edit::Root(Some(id(1))),
    ]);
    let _font = painted.font(1, SANS, &[]);
    wait_until(
        || dark(session.screenshot().pixel(300, 400)),
        "the glyph drawn",
    );
    let shot = session.screenshot();
    assert!(dark(shot.pixel(300, 120)));
    assert_eq!(shot.pixel(300, 90), [0xFF; 3], "above it");
    let half = (bounds[2] - bounds[0]) / 2.0;
    assert_eq!(
        shot.pixel((300.0 + half + 5.0) as i32, 400),
        [0xFF; 3],
        "right of it"
    );
}

const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];

fn icon(name: &str, palette: [[f32; 4]; 4]) -> NodeData {
    NodeData::Icon(Icon {
        rect: rect(20.0, 20.0, 64.0, 64.0),
        names: vec![name.to_owned()],
        palette,
    })
}

#[test]
fn a_symbolic_icon_is_drawn_in_its_foreground() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![(2, icon("window-close-symbolic", [RED, GREEN, GREEN, GREEN]))],
        &[2],
    );
    // The cross meets in the middle, and leaves the corners clear.
    wait_until(
        || session.screenshot().pixel(52, 52) == [0xFF, 0, 0],
        "the icon drawn",
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(24, 24), BACKGROUND);
    assert_eq!(shot.pixel(52, 30), BACKGROUND);
}

#[test]
fn each_part_of_a_symbolic_icon_takes_its_own_colour() {
    let session = Session::start();
    let mut painted = canvas_of(
        &session,
        vec![(2, icon("battery-empty-symbolic", [RED, GREEN, GREEN, BLUE]))],
        &[2],
    );
    let icon_pixels = |session: &Session| {
        let shot = session.screenshot();
        (20..84)
            .flat_map(|y| (20..84).map(move |x| (x, y)))
            .map(|(x, y)| shot.pixel(x, y))
            .collect::<Vec<_>>()
    };
    wait_until(
        || icon_pixels(&session).contains(&[0, 0, 0xFF]),
        "the error part drawn in its colour",
    );
    painted.edit(&[Edit::Node {
        id: id(2),
        node: icon("battery-empty-symbolic", [RED, GREEN, GREEN, RED]),
    }]);
    session.settle();
    let pixels = icon_pixels(&session);
    assert!(
        !pixels.contains(&[0, 0, 0xFF]),
        "the error part painted again"
    );
    assert!(pixels.contains(&[0xFF, 0, 0]));
}

#[test]
fn a_full_colour_icon_keeps_its_own_colours() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![(2, icon("folder-documents", [RED, RED, RED, RED]))],
        &[2],
    );
    wait_until(
        || session.screenshot().pixel(52, 60) != BACKGROUND,
        "the icon drawn",
    );
    let middle = session.screenshot().pixel(52, 60);
    assert_ne!(middle, [0xFF, 0, 0], "drawn in its own colours");
}

#[test]
fn a_canvas_shows_first_with_its_icons_drawn() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    painted.edit(&[
        Edit::Size {
            width: 200,
            height: 100,
        },
        Edit::Node {
            id: id(1),
            node: group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: filled(rect(120.0, 20.0, 40.0, 40.0), BLUE),
        },
        Edit::Node {
            id: id(3),
            node: icon("window-close-symbolic", [RED, GREEN, GREEN, GREEN]),
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(3)],
        },
        Edit::Root(Some(id(1))),
    ]);
    // Looked at frame after frame, the first that shows the canvas.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let shot = loop {
        let shot = session.screenshot();
        if shot.pixel(140, 40) != BACKGROUND {
            break shot;
        }
        assert!(std::time::Instant::now() < deadline, "never shown");
    };
    assert_eq!(shot.pixel(52, 52), [0xFF, 0, 0], "shown before its icon");
}

#[test]
fn an_icon_draws_the_first_of_its_names_the_theme_has() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![(
            2,
            NodeData::Icon(Icon {
                rect: rect(20.0, 20.0, 64.0, 64.0),
                names: vec![
                    "no-such-icon-anywhere".to_owned(),
                    "window-close-symbolic".to_owned(),
                    "battery-empty-symbolic".to_owned(),
                ],
                palette: [RED, GREEN, GREEN, BLUE],
            }),
        )],
        &[2],
    );
    wait_until(
        || session.screenshot().pixel(52, 52) == [0xFF, 0, 0],
        "the cross drawn",
    );
    let shot = session.screenshot();
    assert_eq!(shot.pixel(24, 24), BACKGROUND);
    assert_eq!(shot.pixel(52, 30), BACKGROUND, "not the battery");
}

#[test]
fn an_icon_the_theme_lacks_draws_nothing() {
    let session = Session::start();
    let _painted = canvas_of(
        &session,
        vec![
            (
                2,
                NodeData::Icon(Icon {
                    rect: rect(100.0, 20.0, 64.0, 64.0),
                    names: vec!["no-such-icon-anywhere".to_owned()],
                    palette: [RED; 4],
                }),
            ),
            (3, icon("window-close-symbolic", [RED, RED, RED, RED])),
        ],
        &[2, 3],
    );
    wait_until(
        || session.screenshot().pixel(52, 52) == [0xFF, 0, 0],
        "the icon there is drawn",
    );
    let shot = session.screenshot();
    for (x, y) in [(132, 52), (110, 30), (150, 70)] {
        assert_eq!(shot.pixel(x, y), BACKGROUND, "at ({x}, {y})");
    }
}

#[test]
fn a_tint_tells_the_colour_along_the_top_of_the_window_below() {
    let session = Session::start();
    let header = |color: [f32; 4]| filled(rect(0.0, 0.0, 600.0, 40.0), color);
    let mut window = Painted::window(session.connect(), "tinted", 0);
    window.edit(&[
        Edit::Size {
            width: 600,
            height: 400,
        },
        Edit::Node {
            id: id(1),
            node: group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: filled(rect(0.0, 0.0, 600.0, 400.0), [0.9, 0.9, 0.9, 1.0]),
        },
        Edit::Node {
            id: id(3),
            node: header([36.0 / 255.0, 36.0 / 255.0, 36.0 / 255.0, 1.0]),
        },
        // A button on the header.
        Edit::Node {
            id: id(4),
            node: filled(rect(280.0, 2.0, 40.0, 36.0), BLUE),
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(3), id(4)],
        },
        Edit::Root(Some(id(1))),
    ]);
    let id_of = session.wait_window("tinted").id;
    session.move_window(id_of, 100, 100);
    session.settle();
    let mut canvas = canvas_of(&session, Vec::new(), &[]);
    // The room just below the canvas, over the window's top.
    canvas.tint((0.0, 100.0, 200.0, 20.0));
    let told = |canvas: &mut Painted, tint: Option<[u32; 3]>, what: &str| {
        wait_until(|| canvas.told().tinted.last() == Some(&tint), what);
    };
    told(&mut canvas, Some([36, 36, 36]), "the header's colour told");
    window.edit(&[Edit::Node {
        id: id(3),
        node: header([0x30 as f32 / 255.0, 0.5, 0.25, 1.0]),
    }]);
    told(&mut canvas, Some([0x30, 128, 64]), "the new colour told");
    session.minimize(id_of, Switch::On);
    told(&mut canvas, None, "no window told");
}

#[test]
fn a_gauge_tells_how_light_what_is_behind_it_is() {
    let session = Session::start();
    let fill = |color: [f32; 4]| filled(rect(0.0, 0.0, 200.0, 100.0), color);
    let (white, black) = ([1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 1.0]);
    let mut under = canvas_of(&session, vec![(2, fill(white))], &[2]);
    let mut canvas = canvas_of(&session, Vec::new(), &[]);
    canvas.gauge((0.0, 0.0, 200.0, 100.0));
    let told = |canvas: &mut Painted, light: fn(u32) -> bool, what: &str| {
        wait_until(
            || canvas.told().behind.last().copied().is_some_and(light),
            what,
        );
    };
    told(&mut canvas, |light| light > 250, "white told");
    under.edit(&[Edit::Node {
        id: id(2),
        node: fill(black),
    }]);
    told(&mut canvas, |light| light < 5, "black told");
    under.edit(&[Edit::Node {
        id: id(2),
        node: fill(white),
    }]);
    told(&mut canvas, |light| light > 250, "white told again");
}

#[test]
fn a_canvas_window_eases_its_continuous_corners_past_their_circular_radius() {
    let session = Session::configured(|config| {
        config.desktop.look.corner_scale = 2.0;
    });
    let mut window = Painted::window(session.connect(), "corners", 0);
    window.edit(&[
        Edit::Size {
            width: 300,
            height: 200,
        },
        Edit::Node {
            id: id(1),
            node: filled(rect(0.0, 0.0, 300.0, 200.0), [1.0, 1.0, 1.0, 1.0]),
        },
        Edit::Root(Some(id(1))),
    ]);
    let info = session.wait_window("corners");
    session.move_window(info.id, 100, 100);
    session.settle();
    // At Largest (radius 30), the continuous curve bends out to 42 along the
    // top edge, while a circular arc is already straight at 30.
    let continuous = session.screenshot().pixel(130, 100);
    assert!(
        continuous[0] < 240,
        "at (130, 100) with continuous corners: {continuous:?}"
    );
    session.change_settings(|desktop| desktop.look.simple_corners = true);
    session.settle();
    assert_eq!(session.screenshot().pixel(130, 100), [0xFF, 0xFF, 0xFF]);
}

#[test]
fn a_canvas_image_slot_swaps_sources_with_partial_damage() {
    let session = Session::start();
    let mut painted = Painted::at_top_left(session.connect(), (64, 64));
    let red = [0xFF_FF_00_00_u32; 64 * 64];
    let blue = [0xFF_00_00_FF_u32; 64 * 64];
    let _src_red = painted.image(1, &red, 64);
    let _src_blue = painted.image(2, &blue, 64);
    let _slot = painted.create_image_slot(10);
    painted.edit(&[
        Edit::Size {
            width: 64,
            height: 64,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Image(Image {
                rect: rect(0.0, 0.0, 64.0, 64.0),
                image: ImageId(10),
                source: None,
                radii: [0.0; 4],
                blocks: 0,
                transform: meridian_canvas::Transform::Normal,
            }),
        },
        Edit::Root(Some(id(1))),
    ]);
    painted.present_slot(10, 1, None);
    session.settle();
    assert_eq!(session.screenshot().pixel(32, 32), [0xFF, 0, 0]);

    painted.present_slot(10, 2, Some((0, 0, 64, 64)));
    session.settle();
    assert_eq!(session.screenshot().pixel(32, 32), [0, 0, 0xFF]);
}
