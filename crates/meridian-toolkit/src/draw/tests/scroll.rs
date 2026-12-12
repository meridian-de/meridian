use super::*;

#[test]
fn a_gliding_scroll_view_glides_the_cut_of_what_it_scrolls() {
    let list = |keys: &[u32]| {
        crate::view::scroll(
            crate::view::Axis::Down,
            column(keys.iter().map(|&key| folding(key))),
        )
        .max_content_size(f32::INFINITY)
        .animate(Spring::SWIFT)
    };
    let mut canvas = Canvas::new(crate::column![list(&[1, 2, 3])].into());
    canvas.draw(None);
    let content = group_of(&canvas.root.children[0].children[0]);
    let edits = canvas.draw(Some(crate::column![list(&[1, 3])].into()));
    let cut: Vec<_> = animations(&edits)
        .into_iter()
        .filter(|animation| animation.node == content)
        .map(|animation| (animation.channel, animation.target))
        .collect();
    assert_eq!(
        cut,
        [(Channel::Bounds, [0.0, 0.0, 200.0, 20.0])],
        "{edits:?}"
    );
    assert_eq!(clip_and_opacity(&edits, content), None, "{edits:?}");
}

#[test]
fn a_scroll_view_a_finger_moves_is_sent_where_it_put_it_and_how_long_ago() {
    let mut canvas = Canvas::new(
        crate::view::scroll(
            crate::view::Axis::Down,
            column((0..50).map(|row: u32| empty().min_size(0.0, 20.0).key(row))),
        )
        .into(),
    );
    canvas.draw(None);
    let content = group_of(&canvas.root.children[0]);
    let bar = canvas.root.sent.bar.group.as_ref().map(|(id, _)| *id);
    let since = canvas.now;
    canvas.now += std::time::Duration::from_millis(5);
    if let Shown::Scroll(scrolled) = &mut canvas.root.shown {
        scrolled.glide = Some(crate::tree::Glide {
            from: 0.0,
            to: 40.0,
            velocity: None,
            carried: 0.0,
            pace: 1.0,
            curve: Curve::Follow { ago: 0.0 },
            since,
            cookie: None,
        });
        scrolled.offset = 40.0;
    }
    let edits = canvas.draw(None);
    let followed: Vec<_> = animations(&edits)
        .into_iter()
        .filter(|animation| animation.channel == Channel::Translation)
        .map(|animation| (animation.node, animation.target[1], animation.curve))
        .collect();
    let told = Curve::Follow { ago: 0.005 };
    assert!(followed.contains(&(content, -40.0, told)), "{followed:?}");
    let bar = bar.expect("a bar for content longer than the view");
    assert!(
        followed
            .iter()
            .any(|&(node, _, curve)| node == bar && curve == told),
        "its thumb follows too: {followed:?}"
    );
}

#[test]
fn a_scroll_view_s_thumb_fades_in_while_it_shows_glides_with_its_content_and_widens() {
    let rows = || {
        crate::view::scroll(
            crate::view::Axis::Down,
            column((0..50).map(|row: u32| empty().min_size(0.0, 20.0).key(row))),
        )
        .into()
    };
    let mut canvas = Canvas::new(rows());
    canvas.draw(None);
    let bar = canvas.root.sent.bar.group.as_ref().map(|(id, _)| *id);
    let bar = bar.expect("a bar for content longer than the view");
    let opacity = |canvas: &Canvas| match &canvas.root.sent.bar.group {
        Some((_, NodeData::Group(group))) => group.opacity,
        _ => unreachable!("a group"),
    };
    assert_eq!(opacity(&canvas), 0.0, "hidden at rest");

    let curve = Curve::Spring { response: 0.5 };
    if let Shown::Scroll(scrolled) = &mut canvas.root.shown {
        scrolled.bar.until = Some(std::time::Instant::now());
        scrolled.glide = Some(crate::tree::Glide {
            from: 0.0,
            to: 500.0,
            velocity: Some(1000.0),
            carried: 0.0,
            pace: 1.0,
            curve,
            since: std::time::Instant::now(),
            cookie: None,
        });
        scrolled.offset = 500.0;
    }
    let edits = canvas.draw(None);
    let moved: Vec<_> = animations(&edits)
        .into_iter()
        .filter(|animation| animation.node == bar)
        .collect();
    let fade = moved
        .iter()
        .find(|animation| animation.channel == Channel::Opacity)
        .expect("fades in");
    assert_eq!(fade.target[0], 1.0);
    // 50 rows of 20 in a view 100 tall: a thumb 32 long goes 26 for 900,
    // 21 in from the ends at the default 1.5x corner scale.
    let glide = moved
        .iter()
        .find(|animation| animation.channel == Channel::Translation)
        .expect("glides with the content");
    assert_eq!(glide.curve, curve);
    let inset = crate::tree::BAR_ROOM
        + crate::tree::BAR_ENDS * meridian_style::Choices::default().corner_scale;
    let travel = 100.0 - 2.0 * inset - 32.0;
    let start = inset + travel * 500.0 / 900.0;
    assert!((glide.target[1] - start).abs() < 0.01, "{glide:?}");
    assert_eq!(
        glide.target[0],
        200.0 - crate::tree::BAR_ROOM - crate::tree::BAR_WIDE
    );
    let speed = glide.velocity.expect("as fast as the content, scaled")[1];
    assert!((speed - 1000.0 * travel / 900.0).abs() < 0.01, "{speed}");

    let fill = canvas.root.sent.bar.fill.as_ref().map(|(id, _)| *id);
    let fill = fill.expect("a fill");
    if let Shown::Scroll(scrolled) = &mut canvas.root.shown {
        scrolled.bar.hovered = true;
    }
    let edits = canvas.draw(None);
    let widened = animations(&edits)
        .into_iter()
        .find(|animation| animation.node == fill && animation.channel == Channel::Bounds)
        .expect("widens under the pointer");
    assert_eq!(widened.target[2], crate::tree::BAR_WIDE);
}

#[test]
fn a_scroll_view_s_thumb_is_kept_short_and_clear_of_its_ends() {
    let mut canvas = Canvas::new(
        View::from(crate::view::scroll(
            crate::view::Axis::Across,
            empty().min_size(240.0, 0.0),
        ))
        .bar_ends(20.0, 10.0),
    );
    canvas.draw(None);
    let Some((_, NodeData::Group(group))) = &canvas.root.sent.bar.group else {
        unreachable!("a bar");
    };
    assert_eq!(group.translation.x, crate::tree::BAR_ROOM + 20.0);
    let Some((_, NodeData::Rectangle(fill))) = &canvas.root.sent.bar.fill else {
        unreachable!("a fill");
    };
    // A sixth of the content is hidden, but the thumb stays short.
    assert_eq!(fill.rect.width, 64.0);
}

#[test]
fn programmatic_scroll_glides_after_initial_layout() {
    let list = || -> View<()> {
        crate::scroll(
            crate::Axis::Down,
            crate::column![
                empty().key("top").min_size(100.0, 150.0),
                empty().key("bottom").min_size(100.0, 150.0),
            ],
        )
        .into()
    };
    let mut canvas = Canvas::new(list());
    let _ = canvas.draw(None);
    assert!(
        canvas
            .root
            .reveal_keyed(crate::view::Key::of("bottom"), false)
    );
    let _ = canvas.draw(None);
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        panic!("expected scroll node");
    };
    assert!(scrolled.offset > 0.0, "scroll moved to reveal bottom child");
    assert!(
        scrolled.glide.is_some(),
        "reveal after initial layout glides smoothly"
    );
}

#[test]
fn scroll_to_glides_while_jump_to_and_preserve_anchor_snap_on_canvas() {
    let make = |items: &[&str], target: Option<(f32, u32, bool)>| -> View<()> {
        let rows: Vec<View<()>> = items
            .iter()
            .map(|&id| empty().key(id).min_size(100.0, 80.0))
            .collect();
        let view = crate::scroll(crate::Axis::Down, crate::column(rows)).preserve_anchor();
        match target {
            Some((offset, generation, true)) => view.scroll_to(offset, generation).into(),
            Some((offset, generation, false)) => view.jump_to(offset, generation).into(),
            None => view.into(),
        }
    };

    let mut canvas = Canvas::new(make(&["m10", "m11", "m12"], None));
    let _ = canvas.draw(None);

    let glided = canvas.draw(Some(make(&["m10", "m11", "m12"], Some((40.0, 1, true)))));
    assert!(
        glided.iter().any(
            |edit| matches!(edit, Edit::Animate(anim) if anim.channel == Channel::Translation)
        ),
        "scroll_to after initial layout animates translation"
    );

    let jumped = canvas.draw(Some(make(&["m10", "m11", "m12"], Some((20.0, 2, false)))));
    assert!(
        !jumped.iter().any(
            |edit| matches!(edit, Edit::Animate(anim) if anim.channel == Channel::Translation)
        ),
        "jump_to snaps without animating translation"
    );

    let prepended = canvas.draw(Some(make(
        &["m8", "m9", "m10", "m11", "m12"],
        Some((20.0, 2, false)),
    )));
    assert!(
        !prepended.iter().any(
            |edit| matches!(edit, Edit::Animate(anim) if anim.channel == Channel::Translation)
        ),
        "preserve_anchor snaps without animating translation"
    );
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        panic!("expected scroll node");
    };
    assert_eq!(scrolled.offset, 180.0);
}

#[test]
fn scroll_to_repeated_same_target_preserves_glide_and_jump_to_same_target_snaps_canvas() {
    let make = |target: Option<(f32, u32, bool)>| -> View<()> {
        let view = crate::scroll(crate::Axis::Down, empty().min_size(100.0, 400.0));
        match target {
            Some((offset, generation, true)) => view.scroll_to(offset, generation).into(),
            Some((offset, generation, false)) => view.jump_to(offset, generation).into(),
            None => view.into(),
        }
    };

    let mut tree: meridian_canvas::Tree = meridian_canvas::Tree::default();
    let mut effects = Vec::new();
    let mut canvas = Canvas::new(make(None));
    for edit in canvas.draw(None) {
        tree.apply(edit, &mut effects).unwrap();
    }
    let content_id = group_of(&canvas.root.children[0]);

    effects.clear();
    for edit in canvas.draw(Some(make(Some((40.0, 1, true))))) {
        tree.apply(edit, &mut effects).unwrap();
    }
    assert!(effects.iter().any(|effect| matches!(
        effect,
        meridian_canvas::Effect::Animate { animation, .. }
            if animation.node == content_id && animation.channel == Channel::Translation
    )));

    // Repeated scroll_to with the same clamped target preserves the active glide.
    let _ = canvas.draw(Some(make(Some((40.0, 2, true)))));
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        panic!("expected scroll node");
    };
    assert!(
        scrolled.glide.is_some(),
        "repeated scroll_to to identical offset preserves active glide"
    );

    // jump_to to the same target offset cancels the in-flight compositor motion.
    effects.clear();
    for edit in canvas.draw(Some(make(Some((40.0, 3, false))))) {
        tree.apply(edit, &mut effects).unwrap();
    }
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        panic!("expected scroll node");
    };
    assert!(scrolled.glide.is_none());
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            meridian_canvas::Effect::Set { node, channel }
                if *node == content_id && *channel == Channel::Translation
        )),
        "jump_to to active glide target emits Effect::Set to stop compositor motion: {effects:?}"
    );
    assert_eq!(
        tree.get(content_id)
            .unwrap()
            .data
            .channel(Channel::Translation),
        Some([0.0, -40.0, 0.0, 0.0])
    );
}

#[test]
fn carousel_pop_keeps_popped_page_until_slide_back_settles() {
    let pages = |two: bool| -> View<()> {
        let mut list: Vec<View<()>> = vec![empty().background([1.0, 0.0, 0.0, 1.0]).key("p0")];
        if two {
            list.push(empty().background([0.0, 0.0, 1.0, 1.0]).key("p1"));
        }
        crate::carousel(crate::Axis::Across, list)
            .page(usize::from(two))
            .into()
    };
    let mut canvas = Canvas::new(pages(true));
    let _ = canvas.draw(None);
    let popped_id = canvas.root.children[0].children[1]
        .sent
        .group
        .as_ref()
        .expect("page 1 drawn")
        .0;

    let popping = canvas.draw(Some(pages(false)));
    assert!(
        !popping
            .iter()
            .any(|e| matches!(e, Edit::Destroy(id) if *id == popped_id)),
        "popped page stays alive while carousel glides back"
    );
    let glide_cookie = popping
        .iter()
        .find_map(|e| match e {
            Edit::Animate(a) if a.channel == Channel::Translation && a.cookie != 0 => {
                Some(a.cookie)
            }
            _ => None,
        })
        .expect("carousel glides back with settle cookie");

    canvas.settle(glide_cookie);
    let settled = canvas.draw(None);
    assert!(
        settled
            .iter()
            .any(|e| matches!(e, Edit::Destroy(id) if *id == popped_id)),
        "popped page is destroyed once carousel glide settles"
    );
}

#[test]
fn repeated_scroll_target_does_not_abort_active_programmatic_glide() {
    let view = |gen_scroll: Option<u64>| -> View<()> {
        let mut list = crate::lazy_list(30, 20.0, |_| empty().min_size(0.0, 20.0));
        if let Some(g) = gen_scroll {
            list = list.scroll_to(10, g);
        }
        crate::scroll(crate::Axis::Down, list).into()
    };
    let mut canvas = Canvas::new(view(None));
    let _ = canvas.draw(None);

    let _ = canvas.draw(Some(view(Some(1))));
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        panic!("scroll node");
    };
    assert!(
        scrolled.glide.is_some(),
        "programmatic scroll starts a glide"
    );

    // Re-requesting the same target offset before glide settles keeps the glide alive.
    let _ = canvas.draw(Some(view(Some(2))));
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        panic!("scroll node");
    };
    assert!(
        scrolled.glide.is_some(),
        "re-emitting identical scroll target preserves active glide"
    );
}

#[test]
fn scroll_insets_clips_both_top_and_bottom_and_reveal_centered_centers_in_visible_band() {
    let view = || -> View<()> {
        let rows = (0..10).map(|i| empty().min_size(100.0, 20.0).key(("row", i)));
        crate::scroll(crate::Axis::Down, crate::column(rows))
            .scroll_insets(10.0, 20.0)
            .radius(12.0)
            .into()
    };
    let mut canvas = Canvas::new(view());
    let edits = canvas.draw(None);
    let cut_clip = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Group(group),
            ..
        } => group.clip.filter(|clip| clip.fade.y > 0.0),
        _ => None,
    });
    let clip = cut_clip.expect("scroll cut group has vertical fade clip");
    assert_eq!(clip.rect.y, 10.0);
    assert_eq!(clip.rect.height, 70.0);
    assert_eq!(clip.radii, [0.0; 4]);

    // Row 5 spans y = 10 (top inset) + 100..120 -> center = 120.
    // Visible band is [10..80], visible center = 45 -> target offset = 75.
    assert!(
        canvas
            .root
            .reveal_keyed(crate::view::Key::of(("row", 5)), true)
    );
    let _ = canvas.draw(None);
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        unreachable!("root is scroll");
    };
    assert!(
        (scrolled.offset - 75.0).abs() < 1.0,
        "expected centered offset ~75, got {}",
        scrolled.offset
    );
}

#[test]
fn pinned_search_bar_glides_scroll_cut_and_content_on_open_and_close() {
    let view = |open: bool| -> View<()> {
        let rows = (0..6).map(|i| empty().min_size(120.0, 40.0).key(("row", i)));
        crate::scroll(crate::Axis::Down, crate::column(rows))
            .scroll_insets(32.0, 0.0)
            .pinned_header(crate::search_bar(
                open,
                crate::search_entry("", "Find", |_| ()),
            ))
            .into()
    };
    let mut canvas = Canvas::new(view(false));
    let _ = canvas.draw(None);
    let cut_id = canvas.root.sent.cut.as_ref().expect("scroll cut").0;
    let content_id = group_of(&canvas.root.children[0]);

    let opened = animations(&canvas.draw(Some(view(true))));
    assert!(
        opened
            .iter()
            .any(|a| a.node == cut_id && a.channel == Channel::Bounds),
        "opening pinned search_bar glides scroll cut clip bounds: {opened:?}"
    );
    assert!(
        opened
            .iter()
            .any(|a| a.node == content_id && a.channel == Channel::Translation),
        "opening pinned search_bar glides scrolled content down: {opened:?}"
    );
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        unreachable!("root is scroll");
    };
    assert!(
        scrolled.covered > 32.0,
        "pinned search_bar expands top covered inset above base_covered"
    );

    canvas.now += Duration::from_millis(Spring::SWIFT.settled_millis() + 10);
    let _ = canvas.draw(None);

    let closed = animations(&canvas.draw(Some(view(false))));
    assert!(
        closed
            .iter()
            .any(|a| a.node == cut_id && a.channel == Channel::Bounds),
        "closing pinned search_bar glides scroll cut clip bounds back: {closed:?}"
    );
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        unreachable!("root is scroll");
    };
    assert_eq!(scrolled.covered, 32.0);
}

#[test]
fn touch_overscroll_damps_past_bounds_and_springs_back_on_release() {
    let rows = (0..10).map(|i| empty().min_size(120.0, 30.0).key(("row", i)));
    let view: View<()> = crate::scroll(crate::Axis::Down, crate::column(rows)).into();
    let mut canvas = Canvas::new(view);
    let _ = canvas.draw(None);

    let mut fingers = crate::input::Fingers::default();
    let touch = crate::Finger::Touch(1);
    let mut told = Vec::new();
    let mut changed = Vec::new();
    let t0 = canvas.now;
    for (dt_ms, input) in [
        (
            0,
            crate::seat::Input::Down {
                by: touch,
                x: 50.0,
                y: 20.0,
                keys: crate::view::Modifiers::default(),
            },
        ),
        (
            16,
            crate::seat::Input::Moved {
                by: touch,
                x: 50.0,
                y: 40.0,
            },
        ),
        (
            32,
            crate::seat::Input::Moved {
                by: touch,
                x: 50.0,
                y: 120.0,
            },
        ),
    ] {
        let at = t0 + Duration::from_millis(dt_ms);
        fingers.take(&mut canvas.root, &input, at, at, &mut told, &mut changed);
    }

    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        unreachable!("root is scroll");
    };
    assert_eq!(scrolled.offset, 0.0, "logical scroll offset stays clamped");
    assert!(
        scrolled.overscroll < -10.0 && scrolled.overscroll > -96.0,
        "overscroll is damped negative displacement, got {}",
        scrolled.overscroll
    );

    let _ = canvas.draw(None);
    let t_up = t0 + Duration::from_millis(48);
    fingers.take(
        &mut canvas.root,
        &crate::seat::Input::Up { by: touch },
        t_up,
        t_up,
        &mut told,
        &mut changed,
    );
    let Shown::Scroll(scrolled) = &canvas.root.shown else {
        unreachable!("root is scroll");
    };
    assert_eq!(scrolled.overscroll, 0.0);
    assert!(
        matches!(
            scrolled.glide,
            Some(crate::tree::Glide {
                curve: Curve::Spring { .. },
                to,
                ..
            }) if to == 0.0
        ),
        "releasing overscroll starts spring back to clamped offset"
    );
}

#[test]
fn unclipped_rounded_children_inside_scroll_keep_square_window_clip() {
    let view: View<()> = crate::scroll(
        crate::Axis::Down,
        crate::column![
            empty()
                .min_size(120.0, 60.0)
                .radius(18.0)
                .key("unclipped-row"),
            empty()
                .min_size(120.0, 60.0)
                .radius(18.0)
                .clip()
                .key("clipped-row"),
        ],
    )
    .into();
    let mut canvas = Canvas::new(view);
    let _ = canvas.draw(None);

    let column = &canvas.root.children[0];
    let unclipped = &column.children[0];
    let clipped = &column.children[1];

    let Some((_, NodeData::Group(unclipped_group))) = &unclipped.sent.group else {
        panic!("expected group for unclipped row");
    };
    let unclipped_clip = unclipped_group
        .clip
        .as_ref()
        .expect("scroll window reports bounds for fade tracking");
    assert_eq!(unclipped_clip.radii, [0.0; 4]);

    let Some((_, NodeData::Group(clipped_group))) = &clipped.sent.group else {
        panic!("expected group for clipped row");
    };
    let clipped_clip = clipped_group
        .clip
        .as_ref()
        .expect("explicit clip stays present");
    let expected = (18.0 * meridian_style::Choices::default().corner_scale)
        .min(60.0 / (2.0 * meridian_style::CONTINUOUS));
    assert_eq!(clipped_clip.radii, [expected; 4]);
}
