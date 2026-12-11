use std::{num::NonZeroU32, time::Instant};

use meridian_canvas::{
    Animation, Border, Cap, Channel, Clip, Contrast, Curve, Decoder, DropShadow, Edit, Effect,
    FillRule, Filter, FontId, Glass, Glyph, Group, Icon, Image, ImageId, Invalid, Join, Motion,
    NodeData, NodeId, Paint, Path, PathElement, Point, Rect, Rectangle, Shadow, Sine, Spinner,
    Sticky, Stroke, Text, Transform, Tree, limits,
};

fn id(n: u32) -> NodeId {
    NodeId(NonZeroU32::new(n).expect("not 0"))
}

fn bytes(edits: &[Edit]) -> Vec<u8> {
    let mut out = Vec::new();
    for edit in edits {
        edit.write(&mut out);
    }
    out
}

fn decoded(bytes: &[u8]) -> Result<Vec<Edit>, meridian_canvas::Malformed> {
    Decoder::new(bytes).collect()
}

const RECT: Rect = Rect {
    x: 1.0,
    y: -2.5,
    width: 30.0,
    height: 40.0,
};

fn rectangle() -> NodeData {
    NodeData::Rectangle(Rectangle {
        rect: RECT,
        radii: [1.0, 2.0, 3.0, 4.0],
        color: [0.1, 0.2, 0.3, 0.4],
        bottom: Some([0.4, 0.3, 0.2, 0.1]),
        border: Some(Border {
            width: 1.0,
            color: [1.0, 1.0, 1.0, 0.5],
        }),
    })
}

fn group() -> NodeData {
    NodeData::Group(Group::default())
}

#[expect(
    clippy::too_many_lines,
    reason = "one of every kind of edit, spelled out"
)]
fn every_kind() -> Vec<Edit> {
    let nodes = [
        NodeData::Group(Group {
            translation: Point { x: 3.0, y: 4.0 },
            scale: Point { x: 0.5, y: 2.0 },
            turn: -7.5,
            pivot: Point { x: 20.0, y: 10.0 },
            opacity: 0.75,
            clip: Some(Clip {
                rect: RECT,
                radii: [8.0; 4],
                fade: Point { x: 12.0, y: 16.0 },
            }),
            filter: Some(Filter {
                blur: 48.0,
                brightness: 0.72,
                saturation: 1.3,
            }),
            shadows: vec![DropShadow {
                offset: Point { x: 0.0, y: 1.0 },
                blur: 3.0,
                color: [0.0, 0.0, 0.0, 0.5],
            }],
            sticky: Some(Sticky {
                top: 52.0,
                until: 340.0,
            }),
        }),
        rectangle(),
        NodeData::Shadow(Shadow {
            rect: RECT,
            radii: [12.0; 4],
            offset: Point { x: 0.0, y: 4.0 },
            blur: 16.0,
            spread: -1.0,
            color: [0.0, 0.0, 0.0, 0.2],
            inset: true,
        }),
        NodeData::Glass(Glass {
            rect: RECT,
            radii: [-16.0, -16.0, 16.0, 16.0],
            opacity: 1.0,
            contrast: Contrast::Light,
            frost: 6,
            fade: 12.0,
        }),
        NodeData::Text(Text {
            origin: Point { x: 10.0, y: 20.0 },
            font: FontId(7),
            size: 14.67,
            color: [1.0; 4],
            skew: 0.0,
            embolden: false,
            glyphs: vec![
                Glyph {
                    id: 41,
                    offset: Point { x: 0.0, y: 0.0 },
                },
                Glyph {
                    id: 70_000,
                    offset: Point { x: 8.25, y: 0.0 },
                },
            ],
        }),
        NodeData::Text(Text {
            origin: Point { x: 12.0, y: 34.0 },
            font: FontId(7),
            size: 14.67,
            color: [1.0; 4],
            skew: 14.0,
            embolden: true,
            glyphs: vec![Glyph {
                id: 42,
                offset: Point { x: 0.0, y: 0.0 },
            }],
        }),
        NodeData::Icon(Icon {
            rect: RECT,
            names: vec!["view-pin-symbolic".to_owned(), "view-pin".to_owned()],
            palette: [[0.1; 4], [0.2; 4], [0.3; 4], [0.4; 4]],
        }),
        NodeData::Image(Image {
            rect: RECT,
            image: ImageId(3),
            source: Some(Rect {
                x: 0.0,
                y: 0.0,
                width: 64.0,
                height: 64.0,
            }),
            radii: [6.0; 4],
            blocks: 5,
            transform: Transform::Flipped90,
        }),
        NodeData::Path(Path {
            elements: vec![
                PathElement::Move(Point { x: 0.0, y: 0.0 }),
                PathElement::Line(Point { x: 1.0, y: 0.0 }),
                PathElement::Quadratic(Point { x: 2.0, y: 1.0 }, Point { x: 3.0, y: 0.0 }),
                PathElement::Cubic(
                    Point { x: 4.0, y: 1.0 },
                    Point { x: 5.0, y: -1.0 },
                    Point { x: 6.0, y: 0.0 },
                ),
                PathElement::Close,
            ],
            paint: Paint::Stroke(Stroke {
                width: 2.0,
                cap: Cap::Round,
                join: Join::Bevel,
                miter_limit: 4.0,
                dashes: vec![4.0, 2.0],
                dash_offset: 1.0,
                color: [0.9, 0.1, 0.1, 1.0],
            }),
        }),
        NodeData::Path(Path {
            elements: vec![PathElement::Move(Point::default())],
            paint: Paint::Fill {
                rule: FillRule::EvenOdd,
                color: [0.0, 0.0, 0.0, 1.0],
            },
        }),
        NodeData::Spinner(Spinner {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                width: 32.0,
                height: 32.0,
            },
            color: [1.0, 1.0, 1.0, 0.8],
        }),
    ];
    let mut edits = vec![
        Edit::Size {
            width: 1440,
            height: 900,
        },
        Edit::Root(Some(id(1))),
        Edit::Root(None),
    ];
    edits.extend(nodes.into_iter().enumerate().map(|(n, node)| Edit::Node {
        id: id(u32::try_from(n).expect("few") + 1),
        node,
    }));
    edits.push(Edit::Children {
        group: id(1),
        children: vec![id(2), id(3)],
    });
    edits.push(Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Translation,
        target: [5.0, -5.0, 0.0, 0.0],
        velocity: Some([100.0, 0.0, 0.0, 0.0]),
        curve: Curve::Spring { response: 0.4 },
        cookie: 9,
    }));
    edits.push(Edit::Animate(Animation {
        node: id(2),
        channel: Channel::Color,
        target: [0.5; 4],
        velocity: None,
        curve: Curve::Decay { rate: 4.0 },
        cookie: 0,
    }));
    edits.push(Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Translation,
        target: [5.0, -5.0, 0.0, 0.0],
        velocity: None,
        curve: Curve::Shake {
            swing: [-12.0, 0.0, 0.0, 0.0],
        },
        cookie: 4,
    }));
    edits.push(Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Translation,
        target: [5.0, -5.0, 0.0, 0.0],
        velocity: None,
        curve: Curve::Leap {
            height: [0.0, -19.0, 0.0, 0.0],
            period: 0.7,
            leaps: 3,
        },
        cookie: 0,
    }));
    edits.push(Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Translation,
        target: [0.0; 4],
        velocity: None,
        curve: Curve::Sweep {
            span: [-40.0, 0.0, 0.0, 0.0],
            travel: 1.3,
            wait: 2.0,
        },
        cookie: 0,
    }));
    edits.push(Edit::Animate(Animation {
        node: id(2),
        channel: Channel::Bounds,
        target: [1.0, 2.0, 4.0, 14.0],
        velocity: None,
        curve: Curve::Wave {
            swing: [0.0, -3.0, 0.0, 6.0],
            sines: [
                Sine {
                    frequency: 7.3,
                    amplitude: 0.5,
                    phase: 1.7,
                },
                Sine {
                    frequency: 11.1,
                    amplitude: 0.3,
                    phase: 0.9,
                },
                Sine {
                    frequency: 17.9,
                    amplitude: 0.2,
                    phase: 2.3,
                },
            ],
        },
        cookie: 0,
    }));
    edits.push(Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Turn,
        target: [6.0, 0.0, 0.0, 0.0],
        velocity: None,
        curve: Curve::Spring { response: 0.3 },
        cookie: 0,
    }));
    edits.push(Edit::Animate(Animation {
        node: id(1),
        channel: Channel::Translation,
        target: [0.0, -40.0, 0.0, 0.0],
        velocity: None,
        curve: Curve::Follow { ago: 0.004 },
        cookie: 0,
    }));
    edits.push(Edit::Destroy(id(9)));
    edits
}

#[test]
fn every_edit_reads_back_as_it_was_written() {
    let edits = every_kind();
    assert_eq!(decoded(&bytes(&edits)), Ok(edits));
}

#[test]
fn edits_split_anywhere_read_the_same_once_joined() {
    let all = bytes(&every_kind());
    for cut in 0..all.len() {
        let mut joined = all[..cut].to_vec();
        joined.extend_from_slice(&all[cut..]);
        assert_eq!(decoded(&joined), Ok(every_kind()));
    }
}

#[test]
fn every_cut_short_edit_is_malformed() {
    for edit in every_kind() {
        let whole = bytes(&[edit]);
        for end in 1..whole.len() {
            assert!(
                decoded(&whole[..end]).is_err(),
                "{end} of {} bytes",
                whole.len()
            );
        }
    }
}

fn within_limits(edits: &[Edit]) -> Vec<u8> {
    let mut out = Vec::new();
    for edit in edits {
        edit.write_within_limits(&mut out);
    }
    out
}

#[test]
fn edits_within_their_limits_are_written_within_them_as_they_are() {
    let edits = every_kind();
    assert_eq!(decoded(&within_limits(&edits)), Ok(edits));
}

#[expect(
    clippy::too_many_lines,
    reason = "one of every kind of edit, spelled out"
)]
fn past_their_limits() -> Vec<Edit> {
    let nan = f32::NAN;
    let rect = Rect {
        x: nan,
        y: f32::INFINITY,
        width: -3.0,
        height: limits::COORDINATE * 2.0,
    };
    let color = [1.5, -0.1, nan, 1.000_001];
    let sine = Sine {
        frequency: -1.0,
        amplitude: 3.0,
        phase: f32::INFINITY,
    };
    let nodes = [
        NodeData::Group(Group {
            translation: Point { x: nan, y: 0.0 },
            scale: Point { x: -1.0, y: 1.0e9 },
            turn: f32::NEG_INFINITY,
            pivot: Point { x: nan, y: 0.0 },
            opacity: 2.0,
            clip: Some(Clip {
                rect,
                radii: [-1.0; 4],
                fade: Point { x: nan, y: -1.0 },
            }),
            filter: Some(Filter {
                blur: 1.0e9,
                brightness: -1.0,
                saturation: nan,
            }),
            shadows: vec![
                DropShadow {
                    offset: Point::default(),
                    blur: -2.0,
                    color,
                };
                limits::SHADOWS + 3
            ],
            sticky: Some(Sticky {
                top: nan,
                until: 1.0e9,
            }),
        }),
        NodeData::Rectangle(Rectangle {
            rect,
            radii: [nan; 4],
            color,
            bottom: Some(color),
            border: Some(Border { width: -1.0, color }),
        }),
        NodeData::Shadow(Shadow {
            rect,
            radii: [-4.0; 4],
            offset: Point { x: nan, y: nan },
            blur: nan,
            spread: f32::NEG_INFINITY,
            color,
            inset: false,
        }),
        NodeData::Glass(Glass {
            rect,
            radii: [nan; 4],
            opacity: -1.0,
            contrast: Contrast::Dark,
            frost: 0,
            fade: nan,
        }),
        NodeData::Text(Text {
            origin: Point { x: nan, y: nan },
            font: FontId(1),
            size: 0.0,
            color,
            skew: nan,
            embolden: true,
            glyphs: vec![
                Glyph {
                    id: 1,
                    offset: Point { x: nan, y: 0.0 },
                };
                limits::GLYPHS + 1
            ],
        }),
        NodeData::Icon(Icon {
            rect,
            names: vec![String::new(), "Firefox Web Browser".to_owned()],
            palette: [color; 4],
        }),
        NodeData::Image(Image {
            rect,
            image: ImageId(1),
            source: Some(rect),
            radii: [-1.0; 4],
            blocks: limits::BLOCKS + 9,
            transform: Transform::_270,
        }),
        NodeData::Path(Path {
            elements: vec![PathElement::Line(Point { x: nan, y: 1.0e9 })],
            paint: Paint::Stroke(Stroke {
                width: -2.0,
                cap: Cap::Butt,
                join: Join::Miter,
                miter_limit: 0.0,
                dashes: vec![0.0; limits::DASHES + 1],
                dash_offset: nan,
                color,
            }),
        }),
        NodeData::Spinner(Spinner { rect, color }),
    ];
    let mut edits = vec![Edit::Size {
        width: u32::MAX,
        height: limits::SIZE + 1,
    }];
    edits.extend(nodes.into_iter().map(|node| Edit::Node { id: id(1), node }));
    edits.push(Edit::Children {
        group: id(1),
        children: vec![id(2); limits::CHILDREN + 1],
    });
    let animate = |channel, target, curve| {
        Edit::Animate(Animation {
            node: id(1),
            channel,
            target,
            velocity: Some([f32::INFINITY, nan, -1.0e9, 0.0]),
            curve,
            cookie: 0,
        })
    };
    edits.extend([
        animate(
            Channel::Opacity,
            [1.5, 0.0, 0.0, 0.0],
            Curve::Spring { response: nan },
        ),
        animate(
            Channel::Scale,
            [-1.0, nan, 0.0, 0.0],
            Curve::Decay { rate: 0.0 },
        ),
        animate(
            Channel::Turn,
            [limits::TURN * 2.0, 0.0, 0.0, 0.0],
            Curve::Spring { response: 0.3 },
        ),
        animate(
            Channel::Opacity,
            [0.8, 0.0, 0.0, 0.0],
            Curve::Shake {
                swing: [0.3, 0.0, 0.0, 0.0],
            },
        ),
        animate(
            Channel::Translation,
            [limits::COORDINATE, 0.0, 0.0, 0.0],
            Curve::Shake {
                swing: [1.0, nan, 0.0, 0.0],
            },
        ),
        animate(
            Channel::Bounds,
            [0.0, 0.0, 10.0, 0.3],
            Curve::Leap {
                height: [0.0, 0.0, -11.0, 0.1],
                period: -1.0,
                leaps: 1,
            },
        ),
        animate(
            Channel::Color,
            [0.7; 4],
            Curve::Sweep {
                span: [0.6, -0.9, nan, 0.1],
                travel: 0.0,
                wait: -1.0,
            },
        ),
        animate(
            Channel::Opacity,
            [0.1, 0.0, 0.0, 0.0],
            Curve::Wave {
                swing: [0.5, 0.0, 0.0, 0.0],
                sines: [sine; 3],
            },
        ),
        animate(
            Channel::Opacity,
            [0.5, 0.0, 0.0, 0.0],
            Curve::Wave {
                swing: [f32::INFINITY, 0.0, 0.0, 0.0],
                sines: [Sine {
                    amplitude: 0.0,
                    ..sine
                }; 3],
            },
        ),
    ]);
    edits
}

#[test]
#[expect(
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(clippy::float_cmp, reason = "values kept at their bounds exactly")]
fn edits_past_their_limits_are_written_within_them() {
    let edits = past_their_limits();
    for edit in &edits {
        assert!(
            decoded(&bytes(std::slice::from_ref(edit))).is_err(),
            "{edit:?}"
        );
    }
    let read = decoded(&within_limits(&edits)).expect("read within limits");
    assert_eq!(read.len(), edits.len());
    let Edit::Node {
        node: NodeData::Rectangle(rectangle),
        ..
    } = &read[2]
    else {
        panic!("a rectangle: {:?}", read[2]);
    };
    assert_eq!(rectangle.color, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(
        (rectangle.rect.x, rectangle.rect.width),
        (0.0, 0.0),
        "not a number to 0, less than none to none"
    );
    let Edit::Node {
        node: NodeData::Icon(icon),
        ..
    } = &read[6]
    else {
        panic!("an icon: {:?}", read[6]);
    };
    assert_eq!(icon.names, ["image-missing"]);
    let Edit::Children { children, .. } = &read[10] else {
        panic!("children: {:?}", read[10]);
    };
    assert_eq!(children.len(), limits::CHILDREN);
}

fn rectangle_with(index: usize, value: f32) -> Vec<u8> {
    let mut out = bytes(&[Edit::Node {
        id: id(1),
        node: rectangle(),
    }]);
    let at = 5 + 4 * index;
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    out
}

#[test]
fn values_out_of_their_bounds_are_malformed() {
    let cases = [
        (0, f32::NAN, "a value is not finite"),
        (1, f32::INFINITY, "a value is not finite"),
        (0, limits::COORDINATE * 2.0, "a coordinate is out of bounds"),
        (2, -1.0, "a length is out of bounds"),
        (4, -0.5, "a length is out of bounds"),
        (8, 1.5, "a share is not from 0 to 1"),
    ];
    for (index, value, what) in cases {
        let error = decoded(&rectangle_with(index, value)).expect_err(what);
        assert_eq!((error.offset, error.what), (0, what));
    }
}

#[test]
fn blocks_wider_than_the_limit_are_malformed() {
    let image = |blocks| {
        bytes(&[Edit::Node {
            id: id(1),
            node: NodeData::Image(Image {
                rect: RECT,
                image: ImageId(1),
                source: None,
                radii: [0.0; 4],
                blocks,
                transform: Transform::Normal,
            }),
        }])
    };
    assert!(decoded(&image(limits::BLOCKS)).is_ok());
    let error = decoded(&image(limits::BLOCKS + 1)).expect_err("too wide");
    assert_eq!(error.what, "blocks are too wide");
}

#[test]
fn image_transforms_round_trip_and_invalid_wire_byte_is_rejected() {
    let all = [
        Transform::Normal,
        Transform::_90,
        Transform::_180,
        Transform::_270,
        Transform::Flipped,
        Transform::Flipped90,
        Transform::Flipped180,
        Transform::Flipped270,
    ];
    for transform in all {
        let edit = Edit::Node {
            id: id(1),
            node: NodeData::Image(Image {
                rect: RECT,
                image: ImageId(1),
                source: None,
                radii: [0.0; 4],
                blocks: 0,
                transform,
            }),
        };
        let encoded = bytes(std::slice::from_ref(&edit));
        assert_eq!(decoded(&encoded).unwrap(), vec![edit]);
    }
    let mut bad = bytes(&[Edit::Node {
        id: id(1),
        node: NodeData::Image(Image {
            rect: RECT,
            image: ImageId(1),
            source: None,
            radii: [0.0; 4],
            blocks: 0,
            transform: Transform::Normal,
        }),
    }]);
    *bad.last_mut().expect("transform byte") = 8;
    let error = decoded(&bad).expect_err("invalid transform");
    assert_eq!(error.what, "no transform has this byte");
}

#[test]
fn a_leap_out_of_its_bounds_or_without_a_period_is_malformed() {
    let leap = |target, height, period| {
        bytes(&[Edit::Animate(Animation {
            node: id(1),
            channel: Channel::Opacity,
            target,
            velocity: None,
            curve: Curve::Leap {
                height,
                period,
                leaps: 0,
            },
            cookie: 0,
        })])
    };
    assert!(decoded(&leap([0.5, 0.0, 0.0, 0.0], [0.4, 0.0, 0.0, 0.0], 0.7)).is_ok());
    assert!(decoded(&leap([0.8, 0.0, 0.0, 0.0], [0.3, 0.0, 0.0, 0.0], 0.7)).is_err());
    assert!(decoded(&leap([0.5, 0.0, 0.0, 0.0], [0.4, 0.0, 0.0, 0.0], 0.0)).is_err());
}

#[test]
fn a_sweep_past_its_bounds_or_crossing_in_no_time_is_malformed() {
    let sweep = |target, span, travel, wait| {
        bytes(&[Edit::Animate(Animation {
            node: id(1),
            channel: Channel::Opacity,
            target,
            velocity: None,
            curve: Curve::Sweep { span, travel, wait },
            cookie: 0,
        })])
    };
    let (half, quarter) = ([0.5, 0.0, 0.0, 0.0], [0.25, 0.0, 0.0, 0.0]);
    assert!(decoded(&sweep(half, quarter, 1.0, 0.0)).is_ok());
    assert!(decoded(&sweep(half, [0.6, 0.0, 0.0, 0.0], 1.0, 0.0)).is_err());
    assert!(decoded(&sweep(half, quarter, 0.0, 1.0)).is_err());
    assert!(decoded(&sweep(half, quarter, 1.0, -1.0)).is_err());
}

#[test]
fn a_decay_too_slow_to_end_is_malformed_and_written_as_the_slowest() {
    let decay = |rate| {
        Edit::Animate(Animation {
            node: id(1),
            channel: Channel::Opacity,
            target: [0.5, 0.0, 0.0, 0.0],
            velocity: None,
            curve: Curve::Decay { rate },
            cookie: 0,
        })
    };
    let error = decoded(&bytes(&[decay(f32::MIN_POSITIVE)])).expect_err("a rate too slow");
    assert_eq!(error.what, "a rate is out of bounds");
    let read = decoded(&within_limits(&[decay(0.0)])).expect("read within limits");
    let [Edit::Animate(animation)] = read.as_slice() else {
        panic!("an animation: {read:?}");
    };
    assert_eq!(
        animation.curve,
        Curve::Decay {
            rate: limits::MIN_DECAY_RATE
        }
    );
    let now = Instant::now();
    let slowest = Motion::new(animation, [1.0, 0.0, 0.0, 0.0], [0.0; 4], now, 0.25);
    assert!(!slowest.done(now));
}

#[test]
fn a_wave_swinging_past_its_bounds_is_malformed() {
    let sine = |amplitude| Sine {
        frequency: 3.0,
        amplitude,
        phase: 0.0,
    };
    let wave = |swing, amplitudes: [f32; 3]| {
        bytes(&[Edit::Animate(Animation {
            node: id(1),
            channel: Channel::Opacity,
            target: [0.5, 0.0, 0.0, 0.0],
            velocity: None,
            curve: Curve::Wave {
                swing: [swing, 0.0, 0.0, 0.0],
                sines: amplitudes.map(sine),
            },
            cookie: 0,
        })])
    };
    assert!(decoded(&wave(0.5, [0.5, 0.3, 0.2])).is_ok());
    assert!(decoded(&wave(0.5, [0.5, -0.3, 0.3])).is_err());
    assert!(decoded(&wave(0.1, [1.5, 0.0, 0.0])).is_err());
}

#[test]
fn a_shake_swinging_its_target_out_of_its_bounds_either_way_is_malformed() {
    let shake = |channel, target, swing| {
        bytes(&[Edit::Animate(Animation {
            node: id(1),
            channel,
            target,
            velocity: None,
            curve: Curve::Shake { swing },
            cookie: 0,
        })])
    };
    let faded = shake(Channel::Opacity, [0.8, 0.0, 0.0, 0.0], [0.1, 0.0, 0.0, 0.0]);
    assert!(decoded(&faded).is_ok());
    for (channel, target, swing) in [
        (Channel::Opacity, [0.8, 0.0, 0.0, 0.0], [0.3, 0.0, 0.0, 0.0]),
        (
            Channel::Opacity,
            [0.8, 0.0, 0.0, 0.0],
            [-0.3, 0.0, 0.0, 0.0],
        ),
        (
            Channel::Bounds,
            [0.0, 0.0, 10.0, 10.0],
            [0.0, 0.0, 0.0, 11.0],
        ),
        (
            Channel::Translation,
            [limits::COORDINATE, 0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
        ),
    ] {
        let error = decoded(&shake(channel, target, swing)).expect_err("out of bounds");
        assert_eq!(error.what, "a shake swings out of bounds", "{channel:?}");
    }
}

#[test]
fn an_unknown_edit_or_a_node_id_of_0_is_malformed() {
    let error = decoded(&[200]).expect_err("an unknown byte");
    assert_eq!(error.what, "no edit has this byte");
    let mut destroy = bytes(&[Edit::Destroy(id(1))]);
    destroy[1..5].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(decoded(&destroy).expect_err("id 0").what, "a node id is 0");
}

#[test]
fn a_list_longer_than_its_bytes_could_hold_is_refused_before_it_is_read() {
    let mut out = vec![4];
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&4000u32.to_le_bytes());
    assert_eq!(decoded(&out).expect_err("too few bytes").what, "ends early");
    let mut text = bytes(&[Edit::Node {
        id: id(1),
        node: NodeData::Text(Text {
            origin: Point::default(),
            font: FontId(0),
            size: 10.0,
            color: [1.0; 4],
            skew: 0.0,
            embolden: false,
            glyphs: Vec::new(),
        }),
    }]);
    let count = text.len() - 4;
    text[count..].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        decoded(&text).expect_err("too long").what,
        "a list is too long"
    );
}

#[test]
fn an_icon_name_that_could_leave_the_theme_is_malformed() {
    for name in ["../../etc/passwd", "a/b", ".hidden", "", "naïve"] {
        let mut out = bytes(&[Edit::Node {
            id: id(1),
            node: NodeData::Icon(Icon {
                rect: RECT,
                names: vec!["x".to_owned()],
                palette: [[0.0; 4]; 4],
            }),
        }]);
        // Past the kind, the id, the rectangle and the count of names.
        let at = 1 + 4 + 16 + 4;
        out.splice(at..at + 5, {
            let mut name_bytes = u32::try_from(name.len())
                .expect("short")
                .to_le_bytes()
                .to_vec();
            name_bytes.extend_from_slice(name.as_bytes());
            name_bytes
        });
        assert!(decoded(&out).is_err(), "{name:?}");
    }
}

#[test]
fn an_icon_with_no_name_or_too_many_is_malformed() {
    let named = |count: usize| {
        bytes(&[Edit::Node {
            id: id(1),
            node: NodeData::Icon(Icon {
                rect: RECT,
                names: vec!["x".to_owned(); count],
                palette: [[0.0; 4]; 4],
            }),
        }])
    };
    assert!(decoded(&named(0)).is_err());
    assert!(decoded(&named(meridian_canvas::limits::ICON_NAMES)).is_ok());
    assert!(decoded(&named(meridian_canvas::limits::ICON_NAMES + 1)).is_err());
}

fn apply(tree: &mut Tree, edits: Vec<Edit>) -> Result<Vec<Effect>, Invalid> {
    let mut effects = Vec::new();
    for edit in edits {
        effects.clear();
        tree.apply(edit, &mut effects)?;
    }
    Ok(effects)
}

fn node(n: u32, node: NodeData) -> Edit {
    Edit::Node { id: id(n), node }
}

fn children(group: u32, of: &[u32]) -> Edit {
    Edit::Children {
        group: id(group),
        children: of.iter().map(|&n| id(n)).collect(),
    }
}

#[test]
fn a_tree_built_from_edits_holds_its_groups_children_in_order() {
    let mut tree = Tree::default();
    apply(
        &mut tree,
        vec![
            node(1, group()),
            node(2, rectangle()),
            node(3, group()),
            node(4, rectangle()),
            children(3, &[4]),
            children(1, &[3, 2]),
            Edit::Root(Some(id(1))),
        ],
    )
    .expect("a whole tree");
    assert_eq!(tree.root(), Some(id(1)));
    assert_eq!(tree.get(id(1)).expect("root").children(), [id(3), id(2)]);
    assert_eq!(tree.get(id(4)).expect("leaf").parent(), Some(id(3)));
}

#[test]
fn a_node_is_in_one_group_at_most_and_never_in_itself() {
    let mut tree = Tree::default();
    apply(
        &mut tree,
        vec![
            node(1, group()),
            node(2, group()),
            node(3, group()),
            node(4, rectangle()),
            children(1, &[2]),
            children(2, &[3, 4]),
        ],
    )
    .expect("a whole tree");
    assert_eq!(
        apply(&mut tree, vec![children(1, &[4])]),
        Err(Invalid::InAnother(4))
    );
    assert_eq!(
        apply(&mut tree, vec![children(3, &[1])]),
        Err(Invalid::InItself(1))
    );
    assert_eq!(
        apply(&mut tree, vec![children(3, &[3])]),
        Err(Invalid::InItself(3))
    );
    assert_eq!(
        apply(&mut tree, vec![children(1, &[2, 2])]),
        Err(Invalid::Twice(2))
    );
    assert_eq!(
        apply(&mut tree, vec![children(4, &[])]),
        Err(Invalid::NotGroup(4))
    );
    assert_eq!(
        apply(&mut tree, vec![children(1, &[5])]),
        Err(Invalid::Missing(5))
    );
    // Taken out of one group, a node may go into another.
    apply(&mut tree, vec![children(2, &[3]), children(1, &[2, 4])]).expect("moved");
    assert_eq!(tree.get(id(4)).expect("moved").parent(), Some(id(1)));
}

#[test]
fn the_root_is_in_no_group() {
    let mut tree = Tree::default();
    apply(
        &mut tree,
        vec![node(1, group()), node(2, group()), children(1, &[2])],
    )
    .expect("a group in a group");
    assert_eq!(
        apply(&mut tree, vec![Edit::Root(Some(id(2)))]),
        Err(Invalid::RootInGroup(2))
    );
    apply(&mut tree, vec![Edit::Root(Some(id(1)))]).expect("the top as root");
    apply(&mut tree, vec![node(3, group())]).expect("another group");
    assert_eq!(
        apply(&mut tree, vec![children(3, &[1])]),
        Err(Invalid::Root(1))
    );
}

#[test]
fn a_node_keeps_its_kind() {
    let mut tree = Tree::default();
    apply(&mut tree, vec![node(1, group())]).expect("a group");
    assert_eq!(
        apply(&mut tree, vec![node(1, rectangle())]),
        Err(Invalid::Kind(1))
    );
}

#[test]
fn a_destroyed_group_leaves_its_children_out_of_any_group() {
    let mut tree = Tree::default();
    apply(
        &mut tree,
        vec![
            node(1, group()),
            node(2, group()),
            node(3, rectangle()),
            children(1, &[2]),
            children(2, &[3]),
            Edit::Root(Some(id(1))),
        ],
    )
    .expect("a whole tree");
    let effects = apply(&mut tree, vec![Edit::Destroy(id(2))]).expect("destroyed");
    assert_eq!(effects, [Effect::Destroyed(id(2))]);
    assert_eq!(tree.get(id(1)).expect("root").children(), []);
    assert_eq!(tree.get(id(3)).expect("leaf").parent(), None);
    apply(&mut tree, vec![Edit::Destroy(id(1))]).expect("the root destroyed");
    assert_eq!(tree.root(), None);
    assert_eq!(
        apply(&mut tree, vec![Edit::Destroy(id(1))]),
        Err(Invalid::Missing(1))
    );
}

fn marked_by(tree: &mut Tree, edit: Edit) -> Vec<u32> {
    let changed = |tree: &Tree, n| tree.get(id(n)).ok().map(meridian_canvas::Node::changed);
    let before: Vec<_> = (1..=5).map(|n| changed(tree, n)).collect();
    apply(tree, vec![edit]).expect("applied");
    (1..=5)
        .filter(|&n| changed(tree, n).is_some_and(|now| Some(now) != before[n as usize - 1]))
        .collect()
}

#[test]
fn an_edit_marks_its_node_and_the_groups_it_is_in_as_changed() {
    let mut tree = Tree::default();
    apply(
        &mut tree,
        vec![
            node(1, group()),
            node(2, group()),
            node(3, rectangle()),
            node(4, group()),
            node(5, rectangle()),
            children(2, &[3]),
            children(4, &[5]),
            children(1, &[2, 4]),
            Edit::Root(Some(id(1))),
        ],
    )
    .expect("a whole tree");
    assert_eq!(marked_by(&mut tree, node(3, rectangle())), [1, 2, 3]);
    assert_eq!(marked_by(&mut tree, children(4, &[])), [1, 4]);
    assert_eq!(marked_by(&mut tree, Edit::Destroy(id(3))), [1, 2]);
    assert_eq!(
        marked_by(
            &mut tree,
            Edit::Size {
                width: 10,
                height: 10
            }
        ),
        [0_u32; 0]
    );
}

#[test]
fn groups_nested_too_deep_are_given_no_children() {
    let mut tree = Tree::default();
    // The group at the depth may be given children, the one under it not.
    let depth = u32::try_from(limits::DEPTH).expect("small");
    let mut edits: Vec<Edit> = (1..=depth + 2).map(|n| node(n, group())).collect();
    edits.extend((1..=depth).map(|n| children(n, &[n + 1])));
    apply(&mut tree, edits).expect("as deep as may be");
    assert_eq!(
        apply(&mut tree, vec![children(depth + 1, &[depth + 2])]),
        Err(Invalid::TooDeep(depth + 1))
    );
}

#[test]
fn an_animation_sets_the_target_and_starts_from_what_was_there() {
    let mut tree = Tree::default();
    apply(&mut tree, vec![node(1, group())]).expect("a group");
    let animation = Animation {
        node: id(1),
        channel: Channel::Opacity,
        target: [0.0; 4],
        velocity: None,
        curve: Curve::Spring { response: 0.3 },
        cookie: 1,
    };
    let effects = apply(&mut tree, vec![Edit::Animate(animation)]).expect("animated");
    assert_eq!(
        effects,
        [Effect::Animate {
            animation,
            from: [1.0, 0.0, 0.0, 0.0]
        }]
    );
    let NodeData::Group(animated) = &tree.get(id(1)).expect("the group").data else {
        unreachable!()
    };
    let same = Group {
        opacity: 0.0,
        ..Group::default()
    };
    assert_eq!(*animated, same);
    // Its values sent again as they now are leave the animation running.
    let effects = apply(&mut tree, vec![node(1, NodeData::Group(same))]).expect("the same");
    assert_eq!(effects, []);
    let effects = apply(&mut tree, vec![node(1, group())]).expect("set");
    assert_eq!(
        effects,
        [Effect::Set {
            node: id(1),
            channel: Channel::Opacity
        }]
    );
}

#[test]
fn a_node_is_animated_only_on_channels_it_has() {
    let mut tree = Tree::default();
    apply(&mut tree, vec![node(1, group())]).expect("a group");
    let animation = Animation {
        node: id(1),
        channel: Channel::Bounds,
        target: [0.0; 4],
        velocity: None,
        curve: Curve::Spring { response: 0.3 },
        cookie: 0,
    };
    assert_eq!(
        apply(&mut tree, vec![Edit::Animate(animation)]),
        Err(Invalid::Channel(1))
    );
}

#[test]
fn a_group_s_clip_is_animated_as_its_bounds() {
    let mut tree = Tree::default();
    let clipped = NodeData::Group(Group {
        clip: Some(Clip {
            rect: RECT,
            radii: [8.0; 4],
            fade: Point::default(),
        }),
        ..Group::default()
    });
    apply(&mut tree, vec![node(1, clipped)]).expect("a clipped group");
    let animation = Animation {
        node: id(1),
        channel: Channel::Bounds,
        target: [1.0, -2.5, 30.0, 10.0],
        velocity: None,
        curve: Curve::Spring { response: 0.3 },
        cookie: 0,
    };
    let effects = apply(&mut tree, vec![Edit::Animate(animation)]).expect("animated");
    assert_eq!(
        effects,
        [Effect::Animate {
            animation,
            from: [1.0, -2.5, 30.0, 40.0]
        }]
    );
    let NodeData::Group(animated) = &tree.get(id(1)).expect("the group").data else {
        unreachable!()
    };
    assert_eq!(animated.clip.map(|clip| clip.rect.height), Some(10.0));
}

#[test]
fn a_canvas_holds_as_many_nodes_as_it_may_and_no_more() {
    let mut tree = Tree::default();
    let most = u32::try_from(limits::NODES).expect("small");
    apply(&mut tree, (1..=most).map(|n| node(n, group())).collect()).expect("as many as may be");
    assert_eq!(
        apply(&mut tree, vec![node(most + 1, group())]),
        Err(Invalid::TooMany)
    );
}

struct Bytes(u64);

impl Bytes {
    fn next(&mut self) -> u8 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.to_le_bytes()[0]
    }
}

#[test]
fn any_bytes_are_read_and_applied_without_panicking() {
    let mut random = Bytes(0x9e37_79b9_7f4a_7c15);
    let valid = bytes(&every_kind());
    for round in 0..20_000 {
        let mut input = if round % 2 == 0 {
            valid.clone()
        } else {
            (0..random.next()).map(|_| random.next()).collect()
        };
        for _ in 0..usize::from(random.next() % 8) {
            if input.is_empty() {
                break;
            }
            let at = usize::from(random.next()) * input.len() / 256;
            input[at] = random.next();
        }
        let mut tree: Tree = Tree::default();
        let mut effects = Vec::new();
        for edit in Decoder::new(&input) {
            let Ok(edit) = edit else { break };
            let _ = tree.apply(edit, &mut effects);
        }
    }
}

#[test]
fn plain_text_keeps_opcode_20_and_synthesized_text_uses_opcode_25() {
    let plain = Edit::Node {
        id: id(1),
        node: NodeData::Text(Text {
            origin: Point { x: 4.0, y: 8.0 },
            font: FontId(2),
            size: 16.0,
            color: [1.0; 4],
            skew: 0.0,
            embolden: false,
            glyphs: vec![Glyph {
                id: 9,
                offset: Point { x: 0.0, y: 0.0 },
            }],
        }),
    };
    let plain_wire = bytes(std::slice::from_ref(&plain));
    assert_eq!(plain_wire[0], 20, "plain text must keep 0.1.1 opcode 20");
    assert_eq!(decoded(&plain_wire).expect("decoded legacy text"), [plain]);

    let slanted = Edit::Node {
        id: id(2),
        node: NodeData::Text(Text {
            origin: Point { x: 4.0, y: 8.0 },
            font: FontId(2),
            size: 16.0,
            color: [1.0; 4],
            skew: 14.0,
            embolden: false,
            glyphs: vec![Glyph {
                id: 9,
                offset: Point { x: 0.0, y: 0.0 },
            }],
        }),
    };
    let slanted_wire = bytes(std::slice::from_ref(&slanted));
    assert_eq!(slanted_wire[0], 25);
    assert_eq!(decoded(&slanted_wire).expect("decoded slanted"), [slanted]);

    let bad_skew = Edit::Node {
        id: id(3),
        node: NodeData::Text(Text {
            origin: Point::default(),
            font: FontId(1),
            size: 12.0,
            color: [1.0; 4],
            skew: 90.0,
            embolden: false,
            glyphs: Vec::new(),
        }),
    };
    assert_eq!(
        decoded(&bytes(std::slice::from_ref(&bad_skew)))
            .expect_err("skew out of bounds")
            .what,
        "a skew is out of bounds"
    );
    let mut clamped = Vec::new();
    bad_skew.write_within_limits(&mut clamped);
    let clamped_edits = decoded(&clamped).expect("clamped skew");
    let [
        Edit::Node {
            node: NodeData::Text(text),
            ..
        },
    ] = clamped_edits.as_slice()
    else {
        panic!("expected text edit");
    };
    assert!((text.skew - limits::SKEW).abs() < f32::EPSILON);
}
