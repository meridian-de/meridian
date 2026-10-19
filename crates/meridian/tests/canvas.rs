#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

mod support;

use std::num::NonZeroU32;

use meridian::geometry::Size;
use meridian_canvas::{
    Animation, Border, Channel, Clip, Contrast, Curve, DropShadow, Edit, Filter, Glass, Group,
    Image, ImageId, NodeData, NodeId, Point, Rect, Rectangle, Shadow,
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
fn a_border_is_drawn_inside_the_edge_over_the_fill() {
    let session = Session::start();
    let bordered = NodeData::Rectangle(Rectangle {
        rect: rect(10.0, 10.0, 80.0, 60.0),
        radii: [0.0; 4],
        color: RED,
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
fn a_rounded_clip_cuts_the_corners_of_what_is_in_it() {
    let session = Session::start();
    let cut = Group {
        clip: Some(Clip {
            rect: rect(40.0, 20.0, 100.0, 50.0),
            radii: [20.0; 4],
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
    })
}

fn mixed(color: [u8; 3]) -> bool {
    color[0] > 0x40 && color[2] > 0x60
}

#[test]
fn glass_shows_what_is_behind_the_canvas_blurred_under_all_it_draws() {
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
    // As a surface's glass, it goes under all the canvas draws: what
    // shows is the blur of what is behind the canvas, red and blue mixed
    // where they meet, and the green drawn before it over it.
    let middle = shot.pixel(400, 200);
    assert!(mixed(middle) && middle[1] < 0x80, "{middle:?}");
    let green = shot.pixel(310, 200);
    assert!(green[1] > 0x60 && green[0] < 0xB0, "{green:?}");
    assert_eq!(shot.pixel(100, 200), [0xE0, 0x20, 0x20]);
    painted.edit(&[Edit::Children {
        group: id(1),
        children: vec![id(3), id(2)],
    }]);
    session.settle();
    assert_eq!(session.screenshot().pixel(310, 200), green);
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
