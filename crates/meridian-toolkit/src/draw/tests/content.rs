use super::*;

#[test]
fn a_label_is_drawn_from_the_file_its_font_was_read_from() {
    let mut canvas = Canvas::new(label("Text").into());
    let edits = canvas.draw(None);
    let text = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Text(text),
            ..
        } => Some(text),
        _ => None,
    });
    let text = text.expect("a text node");
    assert_eq!(text.font, FontId(7));
    assert_eq!(text.glyphs.len(), 4);
    assert_ne!(canvas.fonts.0, []);
    assert!(
        canvas
            .fonts
            .0
            .iter()
            .all(|path| path.as_ref().is_some_and(|path| path.is_absolute()))
    );
}

#[test]
fn a_label_s_links_are_drawn_in_the_link_colour_underlined() {
    let more = 5..9;
    let mut canvas = Canvas::new(label("Read more").links(vec![more], |_| ()).into());
    let edits = canvas.draw(None);
    let nodes: Vec<&NodeData> = edits
        .iter()
        .filter_map(|edit| match edit {
            Edit::Node { node, .. } => Some(node),
            _ => None,
        })
        .collect();
    let texts: Vec<(usize, Color)> = nodes
        .iter()
        .filter_map(|node| match node {
            NodeData::Text(text) => Some((text.glyphs.len(), text.color)),
            _ => None,
        })
        .collect();
    let link = [0.0, 0.0, 1.0, 1.0];
    assert_eq!(texts, [(5, [0.0, 0.0, 0.0, 1.0]), (4, link)]);
    let underline = nodes.iter().find_map(|node| match node {
        NodeData::Rectangle(rectangle) if rectangle.color == link => Some(rectangle.rect),
        _ => None,
    });
    let underline = underline.expect("an underline");
    assert!(underline.x > 0.0 && underline.width > 0.0 && underline.height >= 1.0);
}

#[test]
fn a_label_keeps_its_text_to_the_side_it_is_aligned_to() {
    let across = |aligned| {
        let mut canvas = Canvas::new(
            label("Text")
                .min_size(100.0, 20.0)
                .align(aligned, Align::Start)
                .into(),
        );
        canvas
            .draw(None)
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Text(text),
                    ..
                } => Some(text.origin.x),
                _ => None,
            })
            .expect("a text node")
    };
    let (start, middle, end) = (
        across(Align::Start),
        across(Align::Center),
        across(Align::End),
    );
    assert_eq!(start, 0.0);
    assert!(
        middle > 0.0 && (end - 2.0 * middle).abs() <= 1.0,
        "{middle} {end}"
    );
}

#[test]
fn a_path_is_drawn_across_its_room_in_the_foreground_as_its_paint_says() {
    let segments = vec![
        Segment::Move(0.0, 1.0),
        Segment::Line(0.5, 0.25),
        Segment::Close,
    ];
    let mut canvas = Canvas::new(path(segments, Trace::Line(1.5, Paint::Foreground(0.5))).into());
    let edits = canvas.draw(None);
    let drawn = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Path(drawn),
            ..
        } => Some(drawn),
        _ => None,
    });
    let drawn = drawn.expect("a path");
    assert_eq!(
        drawn.elements,
        [
            PathElement::Move(Point { x: 0.0, y: 100.0 }),
            PathElement::Line(Point { x: 100.0, y: 25.0 }),
            PathElement::Close,
        ]
    );
    assert!(
        matches!(&drawn.paint, meridian_canvas::Paint::Stroke(stroke)
            if stroke.width == 1.5 && stroke.color == [0.0, 0.0, 0.0, 0.5]),
        "{:?}",
        drawn.paint
    );
}

#[test]
fn a_secret_field_shows_dots_unless_it_is_revealed() {
    let field = |revealed| {
        password_entry(&Secret::from("ab"))
            .show_password(revealed)
            .min_size(100.0, 20.0)
    };
    let glyphs = |edits: &[Edit]| {
        edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Text(text),
                    ..
                } => Some(text.glyphs.iter().map(|glyph| glyph.id).collect::<Vec<_>>()),
                _ => None,
            })
            .expect("a text node")
    };
    let mut canvas = Canvas::new(field(true).into());
    let shown = glyphs(&canvas.draw(None));
    assert!(shown.len() == 2 && shown[0] != shown[1], "{shown:?}");
    let dotted = glyphs(&canvas.draw(Some(field(false).into())));
    assert!(dotted.len() == 2 && dotted[0] == dotted[1], "{dotted:?}");
    assert_eq!(glyphs(&canvas.draw(Some(field(true).into()))), shown);
}

#[test]
fn a_picture_covers_its_place_cut_evenly_and_round() {
    let filter = Filter {
        blur: 4.0,
        brightness: 0.8,
        saturation: 1.0,
    };
    let view = crate::row![
        picture("/a.png")
            .min_size(50.0, 100.0)
            .radius(25.0)
            .scale(0.5)
            .filter(filter)
            .key(1)
    ];
    let mut canvas = Canvas::new(view.into());
    let edits = canvas.draw(None);
    let image = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Image(image),
            ..
        } => Some(image),
        _ => None,
    });
    let image = image.expect("an image node");
    assert_eq!(image.image, ImageId(5));
    assert_eq!(
        image.rect,
        Rect {
            x: 0.0,
            y: 0.0,
            width: 50.0,
            height: 100.0
        }
    );
    // 400 by 200 pixels at half their size: 100 by 200 of them shown.
    assert_eq!(
        image.source,
        Some(Rect {
            x: 150.0,
            y: 0.0,
            width: 100.0,
            height: 200.0
        })
    );
    assert_eq!(image.radii, [25.0; 4]);
    let pictured = &canvas.root.children[0];
    let drawn = pictured.sent.group.as_ref().map(|(id, _)| *id);
    let group = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            id,
            node: NodeData::Group(group),
        } if Some(*id) == drawn => Some(group),
        _ => None,
    });
    let group = group.expect("the picture's group");
    assert_eq!(group.filter, Some(filter));
    assert_eq!(group.scale, Point { x: 0.5, y: 0.5 });
    let x = pictured.place.x;
    assert_eq!(
        group.translation,
        Point {
            x: x + 12.5,
            y: 25.0
        }
    );
}

#[test]
fn a_spinner_takes_its_room_in_the_foreground_it_is_in() {
    let blue = [0.0, 0.0, 1.0, 1.0];
    let mut canvas = Canvas::new(crate::row![spinner().key(1)].foreground(blue).into());
    let edits = canvas.draw(None);
    let spinning = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Spinner(spinning),
            ..
        } => Some(spinning),
        _ => None,
    });
    let spinning = spinning.expect("a spinner node");
    assert_eq!(spinning.color, blue);
    assert_eq!((spinning.rect.width, spinning.rect.height), (16.0, 100.0));
}

#[test]
fn an_icon_is_centred_in_its_place_in_the_style_s_signals() {
    let mut canvas = Canvas::new(
        icon("go-next-symbolic", 16.0)
            .color([0.0, 0.0, 1.0, 1.0])
            .into(),
    );
    let edits = canvas.draw(None);
    let icon = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Icon(icon),
            ..
        } => Some(icon),
        _ => None,
    });
    let icon = icon.expect("an icon node");
    let rect = icon.rect;
    assert_eq!(
        (rect.x, rect.y, rect.width, rect.height),
        (92.0, 42.0, 16.0, 16.0)
    );
    let [foreground, signals @ ..] = icon.palette;
    assert_eq!((foreground, signals), ([0.0, 0.0, 1.0, 1.0], SIGNALS));
}

#[test]
fn an_icon_draws_only_names_an_icon_theme_can_have() {
    let names = |view: View<()>| -> Vec<Vec<String>> {
        Canvas::new(view)
            .draw(None)
            .into_iter()
            .filter_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Icon(icon),
                    ..
                } => Some(icon.names),
                _ => None,
            })
            .collect()
    };
    assert_eq!(names(icon("", 16.0).into()), [] as [Vec<String>; 0]);
    assert_eq!(
        names(icon("Firefox Web Browser", 16.0).into()),
        [] as [Vec<String>; 0]
    );
    let names = names(
        themed_icon(
            [
                "/usr/share/pixmaps/app.png".to_owned(),
                ".hidden".to_owned(),
                "app-generic".to_owned(),
            ],
            16.0,
        )
        .into(),
    );
    assert_eq!(names, [["app-generic"]]);
}

#[test]
fn what_says_no_colour_of_its_own_is_drawn_in_the_foreground_it_is_in() {
    let red = [1.0, 0.0, 0.0, 1.0];
    let blue = [0.0, 0.0, 1.0, 1.0];
    let view = crate::row![
        icon("go-next-symbolic", 16.0),
        empty()
            .background(Paint::Foreground(0.1))
            .pressed_background(Paint::Foreground(0.2))
            .border(1.0, Paint::Foreground(0.5)),
        crate::column![icon("go-up-symbolic", 16.0)].foreground(blue),
        icon("go-down-symbolic", 16.0).color(blue),
    ]
    .foreground(red);
    let mut canvas = Canvas::new(view.into());
    let edits = canvas.draw(None);
    let icons: Vec<_> = edits
        .iter()
        .filter_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Icon(icon),
                ..
            } => Some((icon.names[0].as_str(), icon.palette[0])),
            _ => None,
        })
        .collect();
    assert_eq!(
        icons,
        [
            ("go-next-symbolic", red),
            ("go-up-symbolic", blue),
            ("go-down-symbolic", blue)
        ]
    );
    let filled = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Rectangle(rectangle),
            ..
        } => Some(rectangle),
        _ => None,
    });
    let filled = filled.expect("a rectangle");
    assert_eq!(filled.color, [1.0, 0.0, 0.0, 0.1]);
    assert_eq!(
        filled.border.map(|border| border.color),
        Some([1.0, 0.0, 0.0, 0.5])
    );
}

#[test]
fn a_line_wider_than_its_marquee_slides_to_its_end_and_back_and_one_that_fits_stays() {
    let line =
        |width| marquee(empty().min_size(width, 10.0), 120.0).align(Align::Start, Align::Start);
    let mut canvas = Canvas::new(line(300.0));
    let edits = canvas.draw(None);
    let (cut, slid) = (group_of(&canvas.root), group_of(&canvas.root.children[0]));
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Node { id, node: NodeData::Group(group) }
                if *id == cut && group.clip.is_some_and(|clip| {
                    clip.rect.width == 120.0 && clip.fade == Point { x: 12.0, y: 0.0 }
                })
        )),
        "{edits:?}"
    );
    let sliding = animations(&edits);
    assert!(
        matches!(
            &sliding[..],
            [Animation {
                node,
                channel: Channel::Translation,
                target: [0.0, 0.0, 0.0, 0.0],
                curve: Curve::Sweep {
                    span: [-180.0, 0.0, 0.0, 0.0],
                    travel: 6.0,
                    wait: 2.0,
                },
                ..
            }] if *node == slid
        ),
        "{sliding:?}"
    );
    assert_eq!(animations(&canvas.draw(Some(line(300.0)))), []);
    let still = animations(&canvas.draw(Some(line(100.0))));
    assert!(
        matches!(&still[..], [Animation { node, curve: Curve::Spring { .. }, .. }] if *node == slid),
        "{still:?}"
    );
    assert_eq!(animations(&canvas.draw(Some(line(100.0)))), []);
}

#[test]
fn a_caret_blinks_shown_from_each_move_and_stays_once_left_a_while() {
    let mut canvas = Canvas::new(entry("ab").into());
    canvas.root.touched.typing = true;
    let blinks = |edits: &[Edit]| {
        animations(edits)
            .iter()
            .filter(|animation| {
                animation.channel == Channel::Color
                    && matches!(animation.curve, Curve::Sweep { .. })
            })
            .count()
    };
    assert_eq!(blinks(&canvas.draw(None)), 1, "it blinks as it shows");
    assert_eq!(canvas.draw(None), [], "drawn again, it blinks on");
    canvas.now += Duration::from_secs(5);
    let Shown::Entry(field) = &mut canvas.root.shown else {
        unreachable!("an entry shows a field");
    };
    field.point(0.0, 0.0, false, &mut canvas.typesetter);
    let moved = canvas.draw(None);
    assert_eq!(blinks(&moved), 1, "moved, it blinks from its start");
    assert!(moved.iter().any(|edit| matches!(edit, Edit::Destroy(_))));
    canvas.now += Duration::from_secs(9);
    assert_eq!(canvas.draw(None), [], "it blinks for a while after moving");
    canvas.now += Duration::from_secs(2);
    let still = animations(&canvas.draw(None));
    assert!(
        matches!(
            &still[..],
            [Animation {
                channel: Channel::Color,
                curve: Curve::Spring { .. },
                ..
            }]
        ),
        "{still:?}"
    );
    assert_eq!(canvas.draw(None), [], "then it stays shown");
}

#[test]
fn label_text_spans_draw_colored_runs_and_underlines() {
    let accent = [0.1, 0.4, 0.9, 1.0];
    let view: View<()> = label("Hello Meridian world")
        .spans(vec![
            crate::TextSpan::new(6..14).bold().underline().color(accent),
        ])
        .into();
    let edits = super::drawn_edits::<()>(view, 300.0, 60.0);
    let has_accent_text = edits.iter().any(|edit| {
        matches!(
            edit,
            Edit::Node {
                node: NodeData::Text(text),
                ..
            } if text.color == accent
        )
    });
    let has_underline = edits.iter().any(|edit| {
        matches!(
            edit,
            Edit::Node {
                node: NodeData::Rectangle(rect),
                ..
            } if rect.color == accent && rect.rect.width > 10.0 && rect.rect.height <= 4.0
        )
    });
    assert!(has_accent_text, "expected colored span text node");
    assert!(has_underline, "expected underline rectangle for span");
}

#[test]
fn multiline_entry_draws_line_numbers_find_highlights_and_clips_to_viewport() {
    let text: String = (1..=200)
        .map(|n| format!("line {n} needle"))
        .collect::<Vec<_>>()
        .join("\n");
    let view: View<()> = entry(&text)
        .multiline()
        .line_numbers()
        .find("needle", Some(0))
        .min_size(300.0, 80.0)
        .into();
    let edits = super::drawn_edits::<()>(view, 300.0, 80.0);
    let text_glyphs: usize = edits
        .iter()
        .filter_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Text(t),
                ..
            } => Some(t.glyphs.len()),
            _ => None,
        })
        .sum();
    // 200 lines * ~15 chars would be ~3000 glyphs without viewport clipping.
    assert!(
        text_glyphs < 600,
        "viewport clipping keeps glyph count bounded, got {text_glyphs}"
    );
    let rects = edits
        .iter()
        .filter(|edit| {
            matches!(
                edit,
                Edit::Node {
                    node: NodeData::Rectangle(_),
                    ..
                }
            )
        })
        .count();
    // At least the gutter divider + visible highlight strips.
    assert!(
        rects >= 2,
        "expected gutter rule and highlight strips, got {rects}"
    );
}

#[test]
fn lazy_grid_band_draws_selection_rectangle() {
    let mut canvas = Canvas::new(
        crate::lazy_grid(2, 6, (80.0, 40.0), |_| empty())
            .on_band(|_| ())
            .into(),
    );
    let _ = canvas.draw(None);
    if let Shown::LazyGrid(lazy) = &mut canvas.root.shown {
        lazy.band = Some(Rect {
            x: 10.0,
            y: 10.0,
            width: 90.0,
            height: 50.0,
        });
    }
    let edits = canvas.draw(None);
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Node {
                node: NodeData::Rectangle(rect),
                ..
            } if (rect.rect.width - 90.0).abs() < 0.01 && (rect.rect.height - 50.0).abs() < 0.01
        )),
        "expected band selection rectangle edit"
    );
}

#[test]
fn unfocused_single_line_entry_rests_at_start_until_focused() {
    let long = "local/share/prefixes/default/drive_c/Program Files/Example/Game.exe";
    let mut canvas = Canvas::new(crate::entry(long).into());
    canvas.width = 120.0;
    let edits = canvas.draw(None);
    let text = edits
        .iter()
        .find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Text(text),
                ..
            } => Some(text),
            _ => None,
        })
        .expect("entry text node");
    assert!(
        text.origin.x.abs() < 0.5,
        "unfocused entry should start at x=0, got {}",
        text.origin.x
    );

    canvas.root.touched.typing = true;
    let edits = canvas.draw(None);
    let text = edits
        .iter()
        .find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Text(text),
                ..
            } => Some(text),
            _ => None,
        })
        .expect("focused entry text node");
    assert!(
        text.origin.x < -10.0,
        "focused entry with caret at end should scroll left, got {}",
        text.origin.x
    );

    canvas.root.touched.typing = false;
    let edits = canvas.draw(None);
    let text = edits
        .iter()
        .find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Text(text),
                ..
            } => Some(text),
            _ => None,
        })
        .expect("blurred entry text node");
    assert!(
        text.origin.x.abs() < 0.5,
        "blurred entry should rest back at x=0, got {}",
        text.origin.x
    );
}

#[test]
fn fitted_picture_bytes_preserves_aspect_ratio_inside_room() {
    let bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(&b"image-bytes"[..]);
    let edits = super::drawn_edits::<()>(crate::fitted_picture_bytes(bytes), 200.0, 200.0);
    let image = edits
        .iter()
        .find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Image(image),
                ..
            } => Some(image),
            _ => None,
        })
        .expect("fitted bytes image node");
    // Framed mock returns 400x200 -> centered 200x100 inside 200x200.
    assert_eq!(image.rect.width, 200.0);
    assert_eq!(image.rect.height, 100.0);
    assert_eq!(image.rect.x, 0.0);
    assert_eq!(image.rect.y, 50.0);
}

#[test]
fn dimmed_label_folds_opacity_into_text_color() {
    let mut canvas = Canvas::new(label("Secondary").opacity(meridian_style::DIM).into());
    let edits = canvas.draw(None);
    let group = edits
        .iter()
        .find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Group(group),
                ..
            } => Some(group),
            _ => None,
        })
        .expect("label group");
    let text = edits
        .iter()
        .find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Text(text),
                ..
            } => Some(text),
            _ => None,
        })
        .expect("label text");
    assert!((group.opacity - 1.0).abs() < f32::EPSILON);
    assert!((text.color[3] - meridian_style::DIM).abs() < 1e-4);
}

#[test]
fn picture_bytes_aspect_fit_measures_intrinsic_ratio_within_bounds() {
    let make_png = |w: u32, h: u32| -> std::sync::Arc<[u8]> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&w.to_be_bytes());
        bytes.extend_from_slice(&h.to_be_bytes());
        std::sync::Arc::from(bytes)
    };

    // Landscape 1600x800 in 280x320 -> 280x140.
    let wide = super::drawn::<()>(
        crate::fitted_picture_bytes(make_png(1600, 800))
            .aspect_fit(280.0, 320.0)
            .align(Align::Start, Align::Start),
        500.0,
        500.0,
    );
    assert_eq!((wide.place.width, wide.place.height), (280.0, 140.0));

    // Portrait 800x1600 in 280x320 -> 160x320.
    let tall = super::drawn::<()>(
        crate::fitted_picture_bytes(make_png(800, 1600))
            .aspect_fit(280.0, 320.0)
            .align(Align::Start, Align::Start),
        500.0,
        500.0,
    );
    assert_eq!((tall.place.width, tall.place.height), (160.0, 320.0));

    // Narrower parent (200 px) shrinks landscape 1600x800 proportionally to 200x100.
    let narrow = super::drawn::<()>(
        crate::fitted_picture_bytes(make_png(1600, 800))
            .aspect_fit(280.0, 320.0)
            .align(Align::Start, Align::Start),
        200.0,
        500.0,
    );
    assert_eq!((narrow.place.width, narrow.place.height), (200.0, 100.0));

    // Small 120x80 image does not upscale inside 280x320.
    let small = super::drawn::<()>(
        crate::fitted_picture_bytes(make_png(120, 80))
            .aspect_fit(280.0, 320.0)
            .align(Align::Start, Align::Start),
        500.0,
        500.0,
    );
    assert_eq!((small.place.width, small.place.height), (120.0, 80.0));
}

#[test]
fn frame_sink_aspect_fit_updates_layout_when_frames_arrive_and_resize() {
    let sink = crate::image::FrameSink::headless();
    let make = || {
        crate::column![
            crate::frame_sink(&sink)
                .aspect_fit(320.0, 240.0)
                .align(Align::Start, Align::Start)
                .key("video"),
            crate::frame_sink(&sink)
                .aspect_fit(320.0, 240.0)
                .key("video-fill"),
        ]
        .into()
    };
    let mut node = Node::<()>::new(make());
    let mut typesetter = Typesetter::default();
    let room = Place {
        x: 0.0,
        y: 0.0,
        width: 500.0,
        height: 500.0,
    };
    node.allocate_root(room, &mut typesetter);
    assert_eq!(
        (node.children[0].place.width, node.children[0].place.height),
        (0.0, 0.0)
    );
    assert_eq!(
        (node.children[1].place.width, node.children[1].place.height),
        (320.0, 0.0)
    );

    // First frame arrives without rebuilding the view tree (as under FramePusher).
    assert!(sink.update_pixels(160, 80, 160 * 4, &vec![0xFF; 160 * 80 * 4]));
    node.allocate_root(room, &mut typesetter);
    assert_eq!(
        (node.children[0].place.width, node.children[0].place.height),
        (160.0, 80.0)
    );
    assert_eq!(
        (node.children[1].place.width, node.children[1].place.height),
        (320.0, 80.0)
    );

    // Resolution changes and view tree rebuilds with the same FrameSink.
    assert!(sink.update_pixels(640, 320, 640 * 4, &vec![0xFF; 640 * 320 * 4]));
    let mut gone = Vec::new();
    assert!(
        node.update(make(), &mut gone),
        "rebuilding with resized FrameSink must invalidate layout"
    );
    node.allocate_root(room, &mut typesetter);
    assert_eq!(
        (node.children[0].place.width, node.children[0].place.height),
        (320.0, 160.0)
    );
    assert_eq!(
        (node.children[1].place.width, node.children[1].place.height),
        (320.0, 160.0)
    );
}

#[test]
fn entry_and_text_area_draw_colored_and_underlined_spans() {
    let red = [1.0, 0.0, 0.0, 1.0];
    let text = "plain line\nerror here";
    let start = "plain line\n".len();
    let span = crate::TextSpan::new(start..(start + 5))
        .color(red)
        .bold()
        .underline();
    let edits = super::drawn_edits::<()>(crate::text_area(text).spans([span]), 300.0, 160.0);
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Node {
                node: NodeData::Text(t),
                ..
            } if t.color == red
        )),
        "TextArea spans must draw colored text runs"
    );
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Node {
                node: NodeData::Rectangle(r),
                ..
            } if r.color == red && r.rect.height <= 3.0
        )),
        "TextArea spans with underline must draw underline rectangles"
    );
}

#[test]
fn label_links_keep_contrast_inside_chosen_and_accent_containers() {
    use crate::view::WidgetMaterial;
    use meridian_style::{Choices, Style};

    let style = Style::new(Choices::default());
    let draw_styled = |view: crate::View<()>| {
        let mut node = Node::new(view.styled_in(&style));
        let mut typesetter = Typesetter::default();
        let mut ids = Ids::default();
        node.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 200.0,
            },
            &mut typesetter,
        );
        let mut edits = Vec::new();
        Drawing {
            typesetter: &mut typesetter,
            fonts: &mut super::Unnamed,
            pictures: &mut super::Framed,
            ids: &mut ids,
            edits: &mut edits,
            signals: [style.success.color, style.warning.color, style.error.color],
            foreground: style.card.foreground,
            focus_ring: style.focus_ring(),
            selection: style.selection(),
            link: style.accent.color,
            default_link: style.accent.color,
            transition: None,
            recolor: None,
            parent_fade: None,
            held: false,
            hover_revealed: false,
            afresh: false,
            leaving: Leaving::Allowed,
            scale: 1.0,
            now: Instant::now(),
            blinks_until: None,
            surface: None,
        }
        .root(&mut node, None);
        edits
    };

    let link_colors = |edits: &[Edit]| -> Vec<Color> {
        edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Rectangle(r),
                    ..
                } if r.rect.height <= 3.0 => Some(r.color),
                _ => None,
            })
            .collect()
    };

    let link = 4..23;

    // Plain card keeps default accent link color.
    let plain = crate::overlay![label("see https://example.com").links(vec![link.clone()], |_| ())]
        .background(crate::paint::CARD)
        .foreground(crate::paint::ON_CARD)
        .into();
    assert_eq!(link_colors(&draw_styled(plain)), vec![style.accent.color]);

    // Inside `.chosen(false)` (accent bubble), link switches to on_accent foreground.
    let chosen =
        crate::overlay![label("see https://example.com").links(vec![link.clone()], |_| ())]
            .chosen(false)
            .into();
    assert_eq!(
        link_colors(&draw_styled(chosen)),
        vec![style.accent.foreground]
    );

    // Nested card inside `.chosen(false)` restores default accent link color.
    let nested = crate::overlay![
        crate::overlay![label("see https://example.com").links(vec![link.clone()], |_| ())]
            .background(crate::paint::CARD)
            .foreground(crate::paint::ON_CARD)
    ]
    .chosen(false)
    .into();
    assert_eq!(link_colors(&draw_styled(nested)), vec![style.accent.color]);

    // Explicit span color overrides link color while keeping the underline.
    let yellow = [1.0, 1.0, 0.0, 1.0];
    let overridden = crate::overlay![
        label("see https://example.com")
            .links(vec![link.clone()], |_| ())
            .spans(vec![crate::TextSpan::new(link).color(yellow)])
    ]
    .chosen(false)
    .into();
    assert_eq!(link_colors(&draw_styled(overridden)), vec![yellow]);
}

#[test]
fn picture_fade_on_load_fades_in_async_arrival_and_skips_first_frame_ready() {
    struct TogglePictures(bool);
    impl super::Pictures for TogglePictures {
        fn picture(
            &mut self,
            _: &std::path::Path,
            _: (f32, f32),
            _: bool,
        ) -> Option<(ImageId, (u32, u32))> {
            self.0.then_some((ImageId(5), (400, 200)))
        }
    }

    let view = || -> View<()> {
        crate::view::picture("/tmp/sample.png")
            .min_size(80.0, 40.0)
            .fade_on_load(Spring::QUICK)
    };
    let mut pics = TogglePictures(false);
    let mut canvas = Canvas::new(view());

    let first = canvas.draw_with_pictures(None, &mut pics);
    assert!(animations(&first).is_empty(), "loading state does not fade");

    pics.0 = true;
    let arrived = canvas.draw_with_pictures(None, &mut pics);
    assert!(
        animations(&arrived).iter().any(|a| {
            a.channel == Channel::Opacity
                && matches!(a.curve, Curve::Spring { .. })
                && (a.target[0] - 1.0).abs() < 1e-4
        }),
        "async image arrival fades opacity in: {arrived:?}"
    );

    let mut ready_canvas = Canvas::new(view());
    let ready_first = ready_canvas.draw_with_pictures(None, &mut pics);
    assert!(
        animations(&ready_first).is_empty(),
        "image already ready on first draw does not fade: {ready_first:?}"
    );
}
