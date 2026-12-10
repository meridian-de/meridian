use super::*;

#[test]
fn a_stack_draws_only_the_view_it_shows_and_keeps_the_others() {
    let pages = |shown| {
        stack(
            shown,
            [
                empty().key(1).background([1.0, 0.0, 0.0, 1.0]),
                empty().key(2).background([0.0, 0.0, 1.0, 1.0]),
            ],
        )
    };
    let mut canvas = Canvas::new(pages(2).into());
    let edits = canvas.draw(None);
    assert_eq!(root_children(&canvas, &edits), ["group"]);
    let second = canvas.root.children[1].sent.group.as_ref().unwrap().0;
    assert!(canvas.root.children[0].sent.group.is_none());
    let edits = canvas.draw(Some(pages(1).into()));
    assert!(
        !edits.iter().any(|edit| matches!(edit, Edit::Destroy(_))),
        "{edits:?}"
    );
    let first = canvas.root.children[0].sent.group.as_ref().unwrap().0;
    assert!(
        edits.iter().any(|edit| matches!(edit,
            Edit::Children { children, .. } if *children == [first])),
        "{edits:?}"
    );
    let edits = canvas.draw(Some(pages(2).into()));
    assert!(
        edits.iter().any(|edit| matches!(edit,
            Edit::Children { children, .. } if *children == [second])),
        "{edits:?}"
    );
    assert_eq!(edits.len(), 1, "{edits:?}");
}

#[test]
fn an_animated_view_taken_away_fades_out_before_it_goes() {
    let both = || {
        crate::column![
            empty()
                .key(1)
                .min_size(10.0, 10.0)
                .animate(Spring::SWIFT)
                .background([1.0; 4]),
            empty().key(2).min_size(10.0, 10.0).background([1.0; 4]),
        ]
    };
    let mut canvas = Canvas::new(both().into());
    canvas.draw(None);
    let (leaving, staying) = (
        group_of(&canvas.root.children[0]),
        group_of(&canvas.root.children[1]),
    );
    let edits = canvas.draw(Some(
        crate::column![empty().key(2).min_size(10.0, 10.0).background([1.0; 4])].into(),
    ));
    let faded = animations(&edits);
    assert!(
        matches!(&faded[..], [Animation { node, channel: Channel::Opacity, target: [0.0, ..], cookie, .. }]
            if *node == leaving && *cookie != 0),
        "{edits:?}"
    );
    assert!(
        !edits.iter().any(|edit| matches!(edit, Edit::Destroy(_))),
        "{edits:?}"
    );
    assert_eq!(canvas.root.sent.children, [leaving, staying]);
    assert_eq!(canvas.draw(None), []);
    canvas.settle(faded[0].cookie);
    let edits = canvas.draw(None);
    assert_eq!(
        edits
            .iter()
            .filter(|edit| matches!(edit, Edit::Destroy(_)))
            .count(),
        2
    );
    assert_eq!(canvas.root.sent.children, [staying]);
}

#[test]
fn what_is_in_a_transition_glides_to_its_new_place_each_time_it_is_another() {
    let laid = |transition: u32, left: f32| -> View<()> {
        View::from(crate::overlay![
            empty()
                .key(1)
                .background([1.0, 0.0, 0.0, 1.0])
                .margin(crate::view::Insets {
                    left,
                    ..crate::view::Insets::default()
                })
        ])
        .transition(Spring::QUICK, transition)
    };
    let mut canvas = Canvas::new(laid(0, 0.0));
    canvas.draw(None);
    let moved = group_of(&canvas.root.children[0]);
    let edits = canvas.draw(Some(laid(1, 50.0)));
    let glided: Vec<_> = animations(&edits)
        .into_iter()
        .filter(|animation| animation.node == moved)
        .map(|animation| (animation.channel, animation.target[0], animation.curve))
        .collect();
    assert_eq!(
        glided,
        [(Channel::Translation, 50.0, super::curve(Spring::QUICK))],
        "{edits:?}"
    );
    let edits = canvas.draw(Some(laid(1, 80.0)));
    let glided: Vec<_> = animations(&edits)
        .into_iter()
        .filter(|animation| animation.node == moved)
        .map(|animation| (animation.channel, animation.target[0]))
        .collect();
    assert_eq!(
        glided,
        [(Channel::Translation, 80.0)],
        "jumped while the transition still glides"
    );
    if let Some((_, began)) = &mut canvas.root.sent.transition {
        *began = began.and_then(|began| began.checked_sub(std::time::Duration::from_secs(1)));
    }
    let edits = canvas.draw(Some(laid(1, 100.0)));
    assert_eq!(
        animations(&edits),
        [],
        "glided in a transition that had settled"
    );
}

#[test]
fn a_crossfading_stack_fades_out_a_view_taken_off_it_as_another_fades_in() {
    let shown = |key: u32| stack(key, [empty().key(key)]).crossfade(Spring::SWIFT);
    let mut canvas = Canvas::new(shown(1).into());
    canvas.draw(None);
    let first = group_of(&canvas.root.children[0]);
    let edits = canvas.draw(Some(shown(2).into()));
    let second = group_of(&canvas.root.children[0]);
    let faded = animations(&edits);
    let out = faded
        .iter()
        .find(|fade| fade.node == first)
        .expect("the first fading out");
    assert!(
        faded
            .iter()
            .any(|fade| fade.node == second && fade.target[0] == 1.0),
        "{faded:?}"
    );
    assert_eq!(out.target[0], 0.0);
    assert_eq!(canvas.root.sent.children, [first, second]);
    canvas.settle(out.cookie);
    canvas.draw(None);
    assert_eq!(canvas.root.sent.children, [second]);
}

#[test]
fn a_crossfading_stack_fades_one_view_in_as_the_other_fades_out() {
    let pages = |shown| {
        stack(
            shown,
            [
                empty().key(1).background([1.0, 0.0, 0.0, 1.0]),
                empty().key(2).background([0.0, 0.0, 1.0, 1.0]).opacity(0.5),
            ],
        )
        .crossfade(Spring::SWIFT)
    };
    let mut canvas = Canvas::new(pages(1).into());
    assert_eq!(animations(&canvas.draw(None)), []);
    let edits = canvas.draw(Some(pages(2).into()));
    let (first, second) = (
        group_of(&canvas.root.children[0]),
        group_of(&canvas.root.children[1]),
    );
    let created = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            id,
            node: NodeData::Group(group),
        } if *id == second => Some(group.opacity),
        _ => None,
    });
    assert_eq!(created, Some(0.0));
    let faded = animations(&edits);
    let out = faded
        .iter()
        .find(|fade| fade.node == first)
        .expect("the first fading out");
    let into = faded
        .iter()
        .find(|fade| fade.node == second)
        .expect("the second fading in");
    assert_eq!((out.target[0], into.target[0], into.cookie), (0.0, 0.5, 0));
    assert_eq!(canvas.root.sent.children, [first, second]);
    canvas.settle(out.cookie);
    let edits = canvas.draw(None);
    assert!(
        !edits.iter().any(|edit| matches!(edit, Edit::Destroy(_))),
        "{edits:?}"
    );
    assert_eq!(canvas.root.sent.children, [second]);
    let edits = canvas.draw(Some(pages(1).into()));
    let back = animations(&edits);
    assert!(
        back.iter()
            .any(|fade| fade.node == first && fade.target[0] == 1.0),
        "{edits:?}"
    );
}

#[test]
fn fade_scaled_and_slide_fade_animate_on_mount_and_unmount() {
    let with = |shown: bool| -> View<()> {
        let mut items: Vec<View<()>> = vec![label("Base").key("base").into()];
        if shown {
            items.push(
                empty()
                    .key("sheet")
                    .min_size(80.0, 40.0)
                    .background([1.0; 4])
                    .fade_scaled(Spring::SWIFT, 0.94),
            );
            items.push(
                empty()
                    .key("toast")
                    .min_size(80.0, 24.0)
                    .background([0.5; 4])
                    .slide_fade_transition(Spring::SWIFT, 0.0, 16.0),
            );
        }
        overlay(items).into()
    };
    let mut canvas = Canvas::new(with(false));
    let _ = canvas.draw(None);

    let mounted = canvas.draw(Some(with(true)));
    let opacity_in = mounted
        .iter()
        .filter(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Opacity && a.target[0] == 1.0))
        .count();
    let scale_in = mounted.iter().any(
        |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && a.target[0] == 1.0),
    );
    let slide_in = mounted
        .iter()
        .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Translation));
    assert_eq!(opacity_in, 2, "both sheet and toast fade in on mount");
    assert!(scale_in, "fade_scaled scales in to 1.0");
    assert!(slide_in, "slide_fade_transition slides in to place");

    let unmounted = canvas.draw(Some(with(false)));
    let cookies: Vec<u32> = unmounted
        .iter()
        .filter_map(|e| match e {
            Edit::Animate(a)
                if a.channel == Channel::Opacity && a.target[0] == 0.0 && a.cookie != 0 =>
            {
                Some(a.cookie)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        cookies.len(),
        2,
        "both departing nodes fade out with cookies"
    );
    assert!(
        unmounted
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && (a.target[0] - 0.94).abs() < 1e-4)),
        "fade_scaled shrinks back to 0.94 on unmount"
    );
    for cookie in cookies {
        canvas.settle(cookie);
    }
    let cleaned = canvas.draw(None);
    assert!(
        cleaned.iter().any(|e| matches!(e, Edit::Destroy(_))),
        "departing nodes are destroyed once settled"
    );
}

#[test]
fn dialog_with_scrim_fades_and_scales_on_mount_and_unmount() {
    let host = |open: bool| -> View<()> {
        let mut items: Vec<View<()>> = vec![label("Base").key("base").into()];
        if open {
            items.push(
                crate::dialog("Properties", (), label("Body"))
                    .key("dlg")
                    .into(),
            );
        }
        overlay(items).into()
    };
    let mut canvas = Canvas::new(host(false));
    canvas.width = 640.0;
    let _ = canvas.draw(None);

    let opened = canvas.draw(Some(host(true)));
    assert!(
        opened.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Opacity && a.target[0] == 1.0)
        ),
        "dialog wrapper fades in on mount"
    );
    assert!(
        opened.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && a.target[0] == 1.0)
        ),
        "dialog sheet scales in from 0.94 to 1.0 on mount"
    );

    let closed = canvas.draw(Some(host(false)));
    let cookie = closed.iter().find_map(|e| match e {
        Edit::Animate(a)
            if a.channel == Channel::Opacity && a.target[0] == 0.0 && a.cookie != 0 =>
        {
            Some(a.cookie)
        }
        _ => None,
    });
    assert!(
        cookie.is_some(),
        "dialog wrapper fades out with settle cookie"
    );
    assert!(
        closed.iter().any(|e| matches!(
            e,
            Edit::Animate(a) if a.channel == Channel::Scale && (a.target[0] - 0.94).abs() < 1e-4
        )),
        "dialog sheet scales back to 0.94 on unmount"
    );

    let mut narrow = Canvas::new(host(false));
    narrow.width = 360.0;
    let _ = narrow.draw(None);
    let narrow_open = narrow.draw(Some(host(true)));
    assert!(
        narrow_open
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Translation)),
        "narrow bottom sheet slides up on mount"
    );
    let narrow_close = narrow.draw(Some(host(false)));
    assert!(
        narrow_close
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Translation)),
        "narrow bottom sheet slides down on unmount"
    );
}

#[test]
fn nested_fade_scaled_propagates_through_intermediate_wrappers() {
    let host = |open: bool| -> View<()> {
        let modal = open.then(|| {
            crate::overlay![crate::column![
                empty()
                    .min_size(80.0, 60.0)
                    .fade_scaled(Spring::SWIFT, 0.94)
                    .key("sheet"),
            ]]
            .fade_transition(Spring::SWIFT)
            .key("modal")
        });
        crate::overlay![empty().min_size(200.0, 100.0), ..modal].into()
    };
    let mut canvas = Canvas::new(host(false));
    let _ = canvas.draw(None);

    let open = canvas.draw(Some(host(true)));
    assert!(
        open.iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale)),
        "nested fade_scaled animates scale on mount through wrapper column"
    );

    let close = canvas.draw(Some(host(false)));
    assert!(
        close
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale)),
        "nested fade_scaled animates scale on unmount through wrapper column"
    );
}

#[test]
fn dialog_scrim_and_sheet_fade_individually_without_outer_opacity_animation() {
    let host = |open: bool| -> View<()> {
        let dlg = open.then(|| View::from(crate::dialog("Info", (), label("Body"))).key("dlg"));
        crate::overlay![empty().min_size(600.0, 400.0), ..dlg].into()
    };
    let mut canvas = Canvas::new(host(false));
    canvas.width = 600.0;
    let _ = canvas.draw(None);

    let open = canvas.draw(Some(host(true)));
    let outer_id = canvas.root.children[1]
        .sent
        .group
        .as_ref()
        .expect("dialog wrapper drawn")
        .0;
    let scrim_id = canvas.root.children[1].children[0]
        .sent
        .group
        .as_ref()
        .expect("scrim drawn")
        .0;
    let sheet_id = canvas.root.children[1].children[1]
        .sent
        .group
        .as_ref()
        .expect("sheet drawn")
        .0;
    assert!(
        !open.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.node == outer_id && a.channel == Channel::Opacity)
        ),
        "outer dialog wrapper stays at opacity 1.0 instead of allocating a full-window layer"
    );
    assert!(
        open.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.node == scrim_id && a.channel == Channel::Opacity)
        ),
        "scrim fades directly"
    );
    assert!(
        open.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.node == sheet_id && a.channel == Channel::Opacity)
        ),
        "sheet fades opacity"
    );
    assert!(
        open.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.node == sheet_id && a.channel == Channel::Scale)
        ),
        "sheet animates scale"
    );

    let close = canvas.draw(Some(host(false)));
    assert!(
        !close.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.node == outer_id && a.channel == Channel::Opacity)
        ),
        "closing dialog does not animate outer wrapper opacity"
    );
    let settle_cookie = close
        .iter()
        .find_map(|e| match e {
            Edit::Animate(a)
                if (a.node == scrim_id || a.node == sheet_id)
                    && a.channel == Channel::Opacity
                    && a.cookie != 0 =>
            {
                Some(a.cookie)
            }
            _ => None,
        })
        .expect("closing child carries settle cookie");
    assert!(
        close.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.node == sheet_id && a.channel == Channel::Scale)
        ),
        "closing sheet animates scale"
    );

    canvas.settle(settle_cookie);
    let settled = canvas.draw(None);
    assert!(
        settled
            .iter()
            .any(|e| matches!(e, Edit::Destroy(id) if *id == outer_id)),
        "dialog wrapper is destroyed once its child fade settles"
    );
}

#[test]
fn settled_transition_marks_subtree_clean_and_skips_redraw() {
    let view = |key: u32| -> View<()> {
        View::from(crate::column![label("Alpha"), label("Beta")]).transition(Spring::QUICK, key)
    };
    let mut canvas = Canvas::new(view(1));
    let _ = canvas.draw(None);
    assert!(canvas.root.sent.subtree_clean);

    let _ = canvas.draw(Some(view(2)));
    assert!(
        !canvas.root.sent.subtree_clean,
        "active transition keeps subtree dirty until settled"
    );

    canvas.now += Duration::from_millis(Spring::QUICK.settled_millis() + 10);
    let edits = canvas.draw(None);
    assert!(edits.is_empty());
    assert!(
        canvas.root.sent.subtree_clean,
        "settled transition marks subtree clean"
    );
    assert!(canvas.draw(None).is_empty());
}

#[test]
fn stack_slide_glides_entering_and_leaving_children_in_index_direction() {
    let view = |shown: usize| -> View<()> {
        crate::stack(
            shown,
            [
                empty().min_size(80.0, 40.0).key(0_usize),
                empty().min_size(80.0, 40.0).key(1_usize),
            ],
        )
        .slide(Spring::SWIFT, crate::Axis::Across)
        .into()
    };
    let mut canvas = Canvas::new(view(0));
    let _ = canvas.draw(None);

    let forward = canvas.draw(Some(view(1)));
    let fwd_translations: Vec<_> = animations(&forward)
        .into_iter()
        .filter(|a| a.channel == Channel::Translation)
        .collect();
    assert!(
        fwd_translations.iter().any(|a| a.target[0] < -1.0),
        "leaving child slides left on forward switch: {fwd_translations:?}"
    );
    assert!(
        fwd_translations.iter().any(|a| a.target[0].abs() < 1e-4),
        "entering child slides into origin on forward switch: {fwd_translations:?}"
    );

    canvas.now += Duration::from_millis(Spring::SWIFT.settled_millis() + 10);
    let _ = canvas.draw(None);

    let backward = canvas.draw(Some(view(0)));
    let back_translations: Vec<_> = animations(&backward)
        .into_iter()
        .filter(|a| a.channel == Channel::Translation)
        .collect();
    assert!(
        back_translations.iter().any(|a| a.target[0] > 1.0),
        "leaving child slides right on backward switch: {back_translations:?}"
    );
    assert!(
        back_translations.iter().any(|a| a.target[0].abs() < 1e-4),
        "entering child slides into origin on backward switch: {back_translations:?}"
    );
}

#[test]
fn lightbox_fades_scrim_scales_stage_slides_chrome_and_dismisses_on_escape_and_scrim() {
    let with_lightbox = |open: bool| -> View<()> {
        let mut layers: Vec<View<()>> = vec![empty().expand()];
        if open {
            layers.push(
                crate::lightbox(empty().min_size(80.0, 60.0), ())
                    .top(empty().min_size(80.0, 32.0))
                    .bottom(empty().min_size(80.0, 32.0))
                    .into(),
            );
        }
        crate::overlay(layers).into()
    };
    let mut canvas = Canvas::new(with_lightbox(false));
    canvas.width = 400.0;
    let _ = canvas.draw(None);

    // Opening the lightbox runs coordinated opacity, scale, and chrome slide animations.
    let opening = animations(&canvas.draw(Some(with_lightbox(true))));
    assert!(opening.iter().any(|a| a.channel == Channel::Opacity));
    assert!(opening.iter().any(|a| a.channel == Channel::Scale));
    assert!(opening.iter().any(|a| a.channel == Channel::Translation));

    // Escape shortcut dismisses the lightbox.
    let mut focus = crate::focus::Focus::default();
    focus.keyboard(true);
    let escape = crate::Keystroke {
        keysym: crate::view::Keysym::Escape,
        plain: crate::view::Keysym::Escape,
        text: String::new(),
        modifiers: crate::view::Modifiers::default(),
        pressed: true,
        repeat: false,
        keycode: 0,
        latin_keysym: None,
    };
    let mut told = Vec::new();
    focus.key(&mut canvas.root, &escape, &mut canvas.typesetter, &mut told);
    assert_eq!(told, vec![()]);

    // Clicking empty scrim space also dismisses the lightbox.
    let mut fingers = crate::input::Fingers::default();
    let mut clicked = Vec::new();
    for input in [
        crate::seat::Input::Down {
            by: crate::Finger::Pointer,
            x: 5.0,
            y: 5.0,
            keys: crate::view::Modifiers::default(),
        },
        crate::seat::Input::Up {
            by: crate::Finger::Pointer,
        },
    ] {
        fingers.take(
            &mut canvas.root,
            &input,
            canvas.now,
            canvas.now,
            &mut clicked,
            &mut Vec::new(),
        );
    }
    assert_eq!(clicked, vec![()]);

    // Removing the lightbox runs coordinated opacity, scale, and translation departures.
    let closing = animations(&canvas.draw(Some(with_lightbox(false))));
    assert!(closing.iter().any(|a| a.channel == Channel::Opacity));
    assert!(closing.iter().any(|a| a.channel == Channel::Scale));
    assert!(closing.iter().any(|a| a.channel == Channel::Translation));
}

#[test]
fn cancel_transitions_detaches_leaving_stack_child_with_edit_children() {
    let view = |shown: usize| -> View<()> {
        crate::stack(
            shown,
            [
                empty().min_size(80.0, 40.0).key(0_usize),
                empty().min_size(80.0, 40.0).key(1_usize),
            ],
        )
        .crossfade(Spring::SWIFT)
        .into()
    };
    let mut canvas = Canvas::new(view(0));
    let _ = canvas.draw(None);
    let _ = canvas.draw(Some(view(1)));

    let root_group = group_of(&canvas.root);
    let leaving_id = group_of(&canvas.root.children[0]);
    let active_id = group_of(&canvas.root.children[1]);
    assert_eq!(canvas.root.sent.children, [leaving_id, active_id]);
    assert!(canvas.root.children[0].leaving.is_some());

    let edits = draw_scheme_switch(&mut canvas);
    let sent_children = edits.iter().rev().find_map(|edit| match edit {
        Edit::Children { group, children } if *group == root_group => Some(children.clone()),
        _ => None,
    });
    assert_eq!(
        sent_children,
        Some(vec![active_id]),
        "scheme switch must emit Edit::Children detaching the leaving stack child: {edits:?}"
    );
    assert_eq!(canvas.root.sent.children, [active_id]);
    assert!(canvas.root.children[0].leaving.is_none());
}

#[test]
fn cancel_transitions_detaches_leaving_child_of_clipped_stack() {
    let view = |shown: usize| -> View<()> {
        crate::stack(
            shown,
            [
                empty().min_size(80.0, 40.0).key(0_usize),
                empty().min_size(80.0, 40.0).key(1_usize),
            ],
        )
        .clip()
        .box_shadow(BoxShadow {
            offset: Point { x: 0.0, y: 2.0 },
            blur: 8.0,
            spread: 0.0,
            color: [0.0, 0.0, 0.0, 0.3],
            inset: false,
        })
        .slide(Spring::SWIFT, crate::Axis::Across)
        .into()
    };
    let mut canvas = Canvas::new(view(0));
    let _ = canvas.draw(None);
    let _ = canvas.draw(Some(view(1)));

    let cut_group = canvas.root.sent.cut.as_ref().expect("clipped cut group").0;
    let leaving_id = group_of(&canvas.root.children[0]);
    let active_id = group_of(&canvas.root.children[1]);
    assert_eq!(canvas.root.sent.cut_children, [leaving_id, active_id]);
    assert!(canvas.root.children[0].leaving.is_some());

    let edits = draw_scheme_switch(&mut canvas);
    let sent_children = edits.iter().rev().find_map(|edit| match edit {
        Edit::Children { group, children } if *group == cut_group => Some(children.clone()),
        _ => None,
    });
    assert_eq!(
        sent_children,
        Some(vec![active_id]),
        "scheme switch must emit Edit::Children on the clipped cut group: {edits:?}"
    );
    assert_eq!(canvas.root.sent.cut_children, [active_id]);
    assert!(canvas.root.children[0].leaving.is_none());
}
