use super::*;

#[test]
fn what_did_not_change_is_not_sent_again() {
    let mut canvas = Canvas::new(painted());
    assert_ne!(canvas.draw(None), []);
    assert_eq!(canvas.draw(None), []);
    assert_eq!(canvas.draw(Some(painted())), []);
}

#[test]
fn a_gradient_fills_from_its_top_colour_down_to_its_bottom_one() {
    let (top, bottom) = ([0.5, 0.7, 0.9, 1.0], [0.2, 0.5, 0.9, 1.0]);
    let mut canvas = Canvas::new(empty().background(Fill::Gradient { top, bottom }));
    let edits = canvas.draw(None);
    let filled = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Rectangle(rectangle),
            ..
        } => Some(rectangle),
        _ => None,
    });
    let filled = filled.expect("a rectangle");
    assert_eq!((filled.color, filled.bottom), (top, Some(bottom)));
}

#[test]
fn a_view_showing_the_focus_is_filled_as_it_says_then() {
    let pill = || {
        empty()
            .background([0.1, 0.1, 0.1, 1.0])
            .focus_background([0.2, 0.2, 0.2, 1.0])
    };
    let mut canvas = Canvas::new(pill());
    canvas.draw(None);
    canvas.root.touched.focused = true;
    let edits = canvas.draw(None);
    assert!(
        edits.iter().any(|edit| matches!(edit,
            Edit::Node { node: NodeData::Rectangle(filled), .. }
                if filled.color == [0.2, 0.2, 0.2, 1.0])),
        "{edits:?}"
    );
}

#[test]
fn items_show_the_focus_by_their_fill_and_one_on_glass_is_set_into_it_only_while_touched() {
    let style = meridian_style::Style::new(meridian_style::Choices {
        glass: true,
        ..meridian_style::Choices::default()
    });
    let set_in = |edits: &[Edit]| {
        edits.iter().any(|edit| {
            matches!(edit,
                Edit::Node { node: NodeData::Rectangle(rectangle), .. }
                    if rectangle.border.is_some() && rectangle.color != [0.0; 4])
        })
    };
    let ringed = |edits: &[Edit]| {
        edits.iter().any(|edit| {
            matches!(edit,
                Edit::Node { node: NodeData::Rectangle(rectangle), .. }
                    if rectangle.border.is_some() && rectangle.color == [0.0; 4])
        })
    };
    let item = || {
        empty()
            .min_size(100.0, 40.0)
            .item_control(true)
            .styled_in(&style)
    };
    let mut canvas = Canvas::new(item());
    assert!(!set_in(&canvas.draw(None)));
    canvas.root.touched.hovered = true;
    assert!(set_in(&canvas.draw(None)));
    let mut canvas = Canvas::new(item());
    canvas.draw(None);
    canvas.root.touched.focused = true;
    let edits = canvas.draw(None);
    assert!(set_in(&edits) && !ringed(&edits), "{edits:?}");
    for item in [
        empty()
            .min_size(100.0, 40.0)
            .list_item(false)
            .styled_in(&style),
        entry("").min_size(100.0, 40.0).no_focus_ring().into(),
    ] {
        let mut canvas = Canvas::new(item);
        canvas.draw(None);
        canvas.root.touched.focused = true;
        let edits = canvas.draw(None);
        assert!(!ringed(&edits), "{edits:?}");
    }
}

#[test]
fn a_shadow_goes_over_the_glass_it_is_cast_round_and_an_inset_one_over_the_fill() {
    let mut canvas = Canvas::new(looked(false));
    let edits = canvas.draw(None);
    assert_eq!(
        root_children(&canvas, &edits),
        ["glass", "shadow", "rectangle"]
    );
    let mut canvas = Canvas::new(looked(true));
    let edits = canvas.draw(None);
    assert_eq!(
        root_children(&canvas, &edits),
        ["glass", "rectangle", "shadow"]
    );
}

#[test]
fn a_view_cut_to_its_room_casts_its_shadow_outside_what_it_cuts() {
    let cut: View<()> = crate::column![label("Cut").key(1)]
        .radius(8.0)
        .clip()
        .box_shadow(BoxShadow {
            offset: Point { x: 0.0, y: 1.0 },
            blur: 3.0,
            spread: 1.0,
            color: [0.0, 0.0, 0.0, 0.1],
            inset: false,
        })
        .background([1.0; 4])
        .into();
    let mut canvas = Canvas::new(cut);
    let edits = canvas.draw(None);
    assert_eq!(
        root_children(&canvas, &edits),
        ["shadow", "rectangle", "group"]
    );
    let clip_of = |of: NodeId| {
        edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    id,
                    node: NodeData::Group(group),
                } if *id == of => Some(group.clip),
                _ => None,
            })
            .expect("a group")
    };
    let root = canvas.root.sent.group.as_ref().expect("drawn").0;
    assert!(clip_of(root).is_none(), "the shadow cut away");
    let inner = canvas.root.sent.cut.as_ref().expect("cut").0;
    let scaled = 8.0 * meridian_style::Choices::default().corner_scale;
    assert!(clip_of(inner).is_some_and(|clip| clip.radii == [scaled; 4]));
    assert_eq!(
        canvas.root.sent.cut_children,
        [group_of(&canvas.root.children[0])]
    );
}

#[test]
fn a_view_pressed_is_passed_through_its_pressed_filter() {
    let darker = Filter {
        blur: 0.0,
        brightness: 0.7,
        saturation: 1.0,
    };
    let mut canvas = Canvas::new(empty().min_size(10.0, 10.0).pressed_filter(darker));
    let filter = |canvas: &Canvas, edits: &[Edit]| {
        let drawn = group_of(&canvas.root);
        edits.iter().find_map(|edit| match edit {
            Edit::Node {
                id,
                node: NodeData::Group(group),
            } if *id == drawn => Some(group.filter),
            _ => None,
        })
    };
    let edits = canvas.draw(None);
    assert_eq!(filter(&canvas, &edits), Some(None));
    canvas.root.touched.pressed = true;
    let edits = canvas.draw(Some(empty().min_size(10.0, 10.0).pressed_filter(darker)));
    assert_eq!(filter(&canvas, &edits), Some(Some(darker)));
}

#[test]
fn a_new_fill_sends_only_the_rectangle() {
    let mut canvas = Canvas::new(painted());
    canvas.draw(None);
    let edits = canvas.draw(Some(
        crate::column![
            label("Kept").key(1).background([0.0, 1.0, 0.0, 1.0]),
            empty().key(2).background([0.0, 0.0, 1.0, 1.0]),
        ]
        .into(),
    ));
    assert!(
        matches!(&edits[..], [Edit::Node { node: NodeData::Rectangle(rectangle), .. }]
            if rectangle.color == [0.0, 1.0, 0.0, 1.0]),
        "{edits:?}"
    );
}

#[test]
fn a_view_taken_away_takes_all_it_drew_with_it() {
    let mut canvas = Canvas::new(painted());
    let first = canvas.draw(None);
    let made: Vec<NodeId> = first
        .iter()
        .filter_map(|edit| match edit {
            Edit::Node { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    let edits = canvas.draw(Some(
        crate::column![empty().key(2).background([0.0, 0.0, 1.0, 1.0])].into(),
    ));
    let destroyed: Vec<NodeId> = edits
        .iter()
        .filter_map(|edit| match edit {
            Edit::Destroy(id) => Some(*id),
            _ => None,
        })
        .collect();
    // The label's group, rectangle and text; the view under it moves
    // up, the same nodes.
    assert_eq!(destroyed.len(), 3, "{edits:?}");
    assert!(destroyed.iter().all(|id| made.contains(id)));
    assert!(
        edits
            .iter()
            .any(|edit| matches!(edit, Edit::Children { children, .. } if children.len() == 1)),
        "{edits:?}"
    );
    assert!(
        edits.iter().any(|edit| matches!(edit,
            Edit::Node { id, node: NodeData::Group(group) }
                if made.contains(id) && group.translation.y == 0.0)),
        "{edits:?}"
    );
    assert_eq!(edits.len(), 5, "{edits:?}");
}

#[test]
fn views_past_the_nodes_a_canvas_takes_are_left_out() {
    let rows = (0..70).map(|_| overlay((0..1000).map(|_| empty())));
    let mut canvas = Canvas::new(column(rows).into());
    let mut tree = Tree::<()>::default();
    for edit in canvas.draw(None) {
        tree.apply(edit, &mut Vec::new()).unwrap();
    }
}

#[test]
fn nodes_made_again_in_place_of_others_stay_in_their_group() {
    // A field's caret giving way to a selection lets go of its text and
    // caret and draws a strip and the text in their places.
    let mut canvas = Canvas::new(entry("ab").into());
    canvas.root.touched.typing = true;
    let mut tree = Tree::<()>::default();
    let mut apply = |edits: Vec<Edit>| {
        for edit in edits {
            tree.apply(edit, &mut Vec::new()).unwrap();
        }
    };
    apply(canvas.draw(None));
    let Shown::Entry(field) = &mut canvas.root.shown else {
        unreachable!("an entry shows a field");
    };
    field.point(0.0, 0.0, true, &mut canvas.typesetter);
    apply(canvas.draw(None));
    let group = canvas.root.sent.group.as_ref().unwrap().0;
    assert_eq!(
        tree.get(group).unwrap().children(),
        canvas.root.sent.children
    );
}

#[test]
fn a_clipped_view_keeps_what_it_holds_as_its_shadow_comes_and_goes() {
    // Cut and casting a shadow, it holds what it cuts in a group of its
    // own; without the shadow, in its own group.
    let card = |shadowed: bool| -> View<()> {
        let card = crate::overlay![label("Held").key("held")]
            .radius(15.0)
            .clip();
        if shadowed {
            card.dialog().into()
        } else {
            card.background([1.0; 4]).into()
        }
    };
    let mut canvas = Canvas::new(card(true));
    let mut tree = Tree::<()>::default();
    for shadowed in [true, false, true, false] {
        for edit in canvas.draw(Some(card(shadowed))) {
            tree.apply(edit, &mut Vec::new()).unwrap();
        }
    }
}

#[test]
fn a_view_taking_another_shape_on_a_narrow_surface_stays_whole_on_the_canvas() {
    let sheet = || -> View<()> {
        let answers = crate::view::responsive(300.0, label("Narrow"), label("Wide"));
        crate::overlay![crate::column![
            label("Asked").key("asked"),
            answers.key("answers")
        ]]
        .radius(15.0)
        .clip()
        .background([1.0, 1.0, 1.0, 1.0])
        .below_width(300.0, empty().radius(20.0).clip().dialog())
        .into()
    };
    let mut canvas = Canvas::new(sheet());
    let mut tree = Tree::<()>::default();
    let mut apply = |edits: Vec<Edit>| {
        for edit in edits {
            tree.apply(edit, &mut Vec::new()).unwrap();
        }
    };
    for width in [200.0, 400.0, 200.0, 400.0] {
        canvas.width = width;
        apply(canvas.draw(Some(sheet())));
        apply(canvas.draw(None));
    }
}

#[test]
fn color_transition_glides_transparent_fills_and_child_foreground() {
    let hovered_fill = [1.0, 1.0, 1.0, 0.1];
    let view = || -> View<()> {
        overlay([label("Item")])
            .min_size(80.0, 32.0)
            .foreground([0.8, 0.8, 0.8, 1.0])
            .hover_foreground([1.0, 1.0, 1.0, 1.0])
            .hover_background(hovered_fill)
            .color_transition(Spring::QUICK)
            .into()
    };
    let mut canvas = Canvas::new(view());
    let first = canvas.draw(None);
    assert!(
        !first.iter().any(|e| matches!(
            e,
            Edit::Node {
                node: NodeData::Rectangle(_),
                ..
            }
        )),
        "untouched view allocates no background rectangle at rest"
    );

    canvas.root.touched.hovered = true;
    let entered = canvas.draw(None);
    let fill_anim = entered
        .iter()
        .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Color && a.target == hovered_fill));
    let text_anim = entered.iter().any(
        |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Color && a.target == [1.0; 4]),
    );
    assert!(fill_anim, "None -> Some fill glides in from transparent");
    assert!(text_anim, "child label colour glides with parent recolor");

    canvas.root.touched.hovered = false;
    let left = canvas.draw(None);
    assert!(
        left.iter().any(|e| matches!(
            e,
            Edit::Animate(a) if a.channel == Channel::Color && a.target == [1.0, 1.0, 1.0, 0.0]
        )),
        "Some -> None fill glides back to transparent"
    );
}

#[test]
fn color_transition_destroys_faded_out_background_and_snaps_clear_rgb() {
    let accent = [0.2, 0.5, 1.0, 1.0];
    let view = |fill: Option<Color>, border: bool| -> View<()> {
        let mut v = empty().min_size(40.0, 40.0).color_transition(Spring::QUICK);
        if let Some(c) = fill {
            v = v.background(c);
        }
        if border {
            v = v.border(1.0, [0.5, 0.5, 0.5, 1.0]);
        }
        v
    };
    let mut canvas = Canvas::new(view(None, true));
    let _ = canvas.draw(None);

    let filled = canvas.draw(Some(view(Some(accent), false)));
    let snapped = filled.iter().any(|e| {
        matches!(
            e,
            Edit::Node {
                node: NodeData::Rectangle(r),
                ..
            } if r.color == [accent[0], accent[1], accent[2], 0.0]
        )
    });
    assert!(
        snapped,
        "clear border-only fill snaps RGB before fading alpha in"
    );
    assert!(
        filled.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Color && a.target == accent)
        ),
        "fill animates to accent"
    );

    let fading_out = canvas.draw(Some(view(None, false)));
    let (rect_id, cookie) = fading_out
        .iter()
        .find_map(|e| match e {
            Edit::Animate(a) if a.channel == Channel::Color && a.target[3] == 0.0 => {
                Some((a.node, a.cookie))
            }
            _ => None,
        })
        .expect("background animates to alpha 0");
    assert_ne!(cookie, 0, "fade-out animation carries a settle cookie");

    canvas.settle(cookie);
    let cleaned = canvas.draw(None);
    assert!(
        cleaned
            .iter()
            .any(|e| matches!(e, Edit::Destroy(id) if *id == rect_id)),
        "settled transparent background rectangle is destroyed"
    );
}

#[test]
fn focus_ring_fades_in_and_out_lazily() {
    let view: View<()> = empty().min_size(60.0, 32.0);
    let mut canvas = Canvas::new(view);
    let initial = canvas.draw(None);
    assert!(
        !initial.iter().any(|e| matches!(
            e,
            Edit::Node {
                node: NodeData::Rectangle(r),
                ..
            } if r.border.is_some()
        )),
        "unfocused view allocates no focus ring"
    );

    canvas.root.touched.focused = true;
    let gained = canvas.draw(None);
    assert!(
        gained.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Opacity && a.target[0] == 1.0)
        ),
        "focus ring fades in on focus"
    );

    canvas.root.touched.focused = false;
    let lost = canvas.draw(None);
    assert!(
        lost.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Opacity && a.target[0] == 0.0)
        ),
        "focus ring fades out on blur"
    );
}

#[test]
fn forget_destroys_focused_entry_caret() {
    let mut tree = Tree::<()>::default();
    let mut canvas = Canvas::new(crate::column![entry("Hello")].into());
    canvas.root.children[0].touched.typing = true;
    for edit in canvas.draw(None) {
        tree.apply(edit, &mut Vec::new()).expect("valid edit");
    }
    let caret_id = canvas.root.children[0]
        .sent
        .caret
        .as_ref()
        .expect("typing entry has a caret")
        .0;
    assert!(tree.get(caret_id).is_ok());

    let edits = canvas.draw(Some(empty()));
    for edit in &edits {
        tree.apply(edit.clone(), &mut Vec::new())
            .expect("valid edit");
    }
    assert!(
        edits.contains(&Edit::Destroy(caret_id)),
        "removing a focused entry must destroy its caret node"
    );
    assert!(
        tree.get(caret_id).is_err(),
        "caret node must not remain in canvas tree"
    );
    assert_eq!(
        tree.len(),
        1,
        "only the empty root group should remain in canvas tree"
    );
}

#[test]
fn forget_destroys_lazy_grid_band_and_dropped_cells() {
    let mut tree = Tree::<()>::default();
    let mut canvas = Canvas::new(
        crate::column![
            crate::scroll(
                crate::Axis::Down,
                crate::lazy_grid(2, 100, (80.0, 40.0), |_| empty().background([1.0; 4]))
                    .on_band(|_| ()),
            )
            .expand()
        ]
        .into(),
    );
    for edit in canvas.draw(None) {
        tree.apply(edit, &mut Vec::new()).expect("valid edit");
    }
    if let Shown::LazyGrid(lazy) = &mut canvas.root.children[0].children[0].shown {
        lazy.band = Some(Rect {
            x: 10.0,
            y: 10.0,
            width: 90.0,
            height: 50.0,
        });
    }
    for edit in canvas.draw(None) {
        tree.apply(edit, &mut Vec::new()).expect("valid edit");
    }
    let band_id = canvas.root.children[0].children[0]
        .sent
        .band
        .as_ref()
        .expect("active band node")
        .0;
    if let Shown::Scroll(scrolled) = &mut canvas.root.children[0].shown {
        scrolled.offset = 1000.0;
    }
    canvas
        .root
        .allocate_root(canvas.root.place, &mut canvas.typesetter);
    let dropped_ids: Vec<NodeId> = canvas.root.children[0].children[0]
        .dropped
        .iter()
        .filter_map(|cell| cell.sent.group.as_ref().map(|(id, _)| *id))
        .collect();
    assert!(!dropped_ids.is_empty(), "scrolling moves cells to dropped");

    let edits = canvas.draw(Some(empty()));
    for edit in &edits {
        tree.apply(edit.clone(), &mut Vec::new())
            .expect("valid edit");
    }
    assert!(
        edits.contains(&Edit::Destroy(band_id)),
        "removing a lazy grid must destroy its band node"
    );
    for id in dropped_ids {
        assert!(
            edits.contains(&Edit::Destroy(id)),
            "removing a lazy grid must destroy pending dropped cells"
        );
    }
    assert_eq!(
        tree.len(),
        1,
        "only the empty root group should remain in canvas tree"
    );
}

fn drop_target_canvas(style: &meridian_style::Style) -> Canvas {
    use crate::{WidgetInput, view::DragData};

    const IDLE_BG: [f32; 4] = [0.1, 0.1, 0.1, 1.0];
    const HOVER_BG: [f32; 4] = [0.2, 0.2, 0.2, 1.0];
    const DROP_BG: [f32; 4] = [0.0, 0.4, 0.8, 1.0];
    const IDLE_BORDER: [f32; 4] = [0.3, 0.3, 0.3, 1.0];
    const DROP_BORDER: [f32; 4] = [0.0, 0.6, 1.0, 1.0];

    let view: View<()> = crate::row![
        empty()
            .min_size(100.0, 100.0)
            .background(IDLE_BG)
            .hover_background(HOVER_BG)
            .border(1.0, IDLE_BORDER)
            .drop_background(DROP_BG)
            .drop_border(2.0, DROP_BORDER)
            .radius(8.0)
            .on_drop(|event| (event.carried == DragData::Files).then_some(())),
        empty()
            .min_size(100.0, 100.0)
            .drop_background(crate::paint::ACCENT_SOFT)
            .drop_border(2.0, crate::paint::ACCENT)
            .on_drop(|event| matches!(event.carried, DragData::Text(_)).then_some(())),
    ]
    .into();
    let mut canvas = Canvas::new(view.styled_in(style));
    let _ = canvas.draw(None);
    canvas
}

fn carry_step(
    canvas: &mut Canvas,
    fingers: &mut crate::input::Fingers,
    now: Instant,
    x: f32,
    carried: crate::view::DragData,
    phase: crate::view::DropPhase,
) -> Vec<Edit> {
    let over = crate::view::Carry {
        carried,
        phase,
        action: crate::view::DropAction::Copy,
        x,
        y: 50.0,
    };
    let _ = fingers.carried(&canvas.root, &over, now, &mut Vec::new());
    fingers.mark(&mut canvas.root);
    canvas.draw(None)
}

fn background_rect(node: &Node<()>) -> Option<meridian_canvas::Rectangle> {
    match &node.sent.background {
        Some((_, NodeData::Rectangle(rect))) => Some(*rect),
        _ => None,
    }
}

#[test]
fn drop_target_hover_visuals_activate_only_for_accepted_drags() {
    use crate::{
        input::Fingers,
        view::{DragData, DropPhase},
    };

    const IDLE_BG: [f32; 4] = [0.1, 0.1, 0.1, 1.0];
    const DROP_BG: [f32; 4] = [0.0, 0.4, 0.8, 1.0];
    const IDLE_BORDER: [f32; 4] = [0.3, 0.3, 0.3, 1.0];
    const DROP_BORDER: [f32; 4] = [0.0, 0.6, 1.0, 1.0];

    let style = meridian_style::Style::new(meridian_style::Choices::default());
    let mut canvas = drop_target_canvas(&style);
    let mut fingers = Fingers::default();
    let now = Instant::now();

    let idle0 = background_rect(&canvas.root.children[0]).expect("target 0 idle background");
    assert_eq!(idle0.color, IDLE_BG);
    assert_eq!(
        idle0.border.map(|b| (b.width, b.color)),
        Some((1.0, IDLE_BORDER))
    );
    assert!(background_rect(&canvas.root.children[1]).is_none());

    let edits = carry_step(
        &mut canvas,
        &mut fingers,
        now,
        20.0,
        DragData::Files,
        DropPhase::Over,
    );
    assert!(
        edits.iter().any(|edit| matches!(edit, Edit::Node { .. })),
        "entering an accepted drop target must emit draw edits without rebuilding view()"
    );
    let active0 = background_rect(&canvas.root.children[0]).expect("target 0 drop background");
    assert_eq!(
        active0.color, DROP_BG,
        "drop_background overrides idle and hover fill"
    );
    assert_eq!(
        active0.border.map(|b| (b.width, b.color)),
        Some((2.0, DROP_BORDER)),
        "drop_border overrides idle border"
    );
    assert!(background_rect(&canvas.root.children[1]).is_none());

    let _ = carry_step(
        &mut canvas,
        &mut fingers,
        now,
        20.0,
        DragData::Text(None),
        DropPhase::Over,
    );
    let rejected0 = background_rect(&canvas.root.children[0]).expect("target 0 restored idle");
    assert_eq!(rejected0.color, IDLE_BG);
    assert_eq!(
        rejected0.border.map(|b| (b.width, b.color)),
        Some((1.0, IDLE_BORDER))
    );
}

#[test]
fn drop_target_hover_visuals_clear_on_leave_drop_switch_and_cancel() {
    use crate::{
        input::Fingers,
        seat::Input,
        view::{DragData, DropData, DropPhase},
    };

    const IDLE_BG: [f32; 4] = [0.1, 0.1, 0.1, 1.0];
    const DROP_BG: [f32; 4] = [0.0, 0.4, 0.8, 1.0];
    const IDLE_BORDER: [f32; 4] = [0.3, 0.3, 0.3, 1.0];

    let style = meridian_style::Style::new(meridian_style::Choices::default());
    let mut canvas = drop_target_canvas(&style);
    let mut fingers = Fingers::default();
    let now = Instant::now();

    let _ = carry_step(
        &mut canvas,
        &mut fingers,
        now,
        150.0,
        DragData::Text(None),
        DropPhase::Over,
    );
    let active1 = background_rect(&canvas.root.children[1]).expect("target 1 drop background");
    assert_eq!(active1.color, style.accent.soft);
    assert_eq!(
        active1.border.map(|b| (b.width, b.color)),
        Some((2.0, style.accent.background))
    );

    let _ = carry_step(
        &mut canvas,
        &mut fingers,
        now,
        150.0,
        DragData::Text(None),
        DropPhase::Left,
    );
    assert!(
        background_rect(&canvas.root.children[1]).is_none(),
        "DropPhase::Left must clear drop styling"
    );

    let _ = carry_step(
        &mut canvas,
        &mut fingers,
        now,
        150.0,
        DragData::Text(None),
        DropPhase::Over,
    );
    assert!(background_rect(&canvas.root.children[1]).is_some());
    let _ = carry_step(
        &mut canvas,
        &mut fingers,
        now,
        150.0,
        DragData::Text(None),
        DropPhase::Dropped(DropData::Text("hi".to_owned())),
    );
    assert!(
        background_rect(&canvas.root.children[1]).is_none(),
        "DropPhase::Dropped must clear drop styling"
    );

    let _ = carry_step(
        &mut canvas,
        &mut fingers,
        now,
        20.0,
        DragData::Files,
        DropPhase::Over,
    );
    assert_eq!(
        background_rect(&canvas.root.children[0])
            .expect("active0")
            .color,
        DROP_BG
    );
    fingers.take(
        &mut canvas.root,
        &Input::Cancelled,
        now,
        now,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    fingers.mark(&mut canvas.root);
    let _ = canvas.draw(None);
    let cancelled0 = background_rect(&canvas.root.children[0]).expect("cancelled0");
    assert_eq!(
        cancelled0.color, IDLE_BG,
        "Input::Cancelled must clear drop styling"
    );
    assert_eq!(
        cancelled0.border.map(|b| (b.width, b.color)),
        Some((1.0, IDLE_BORDER))
    );
}
