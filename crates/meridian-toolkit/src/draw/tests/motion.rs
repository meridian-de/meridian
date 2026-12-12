use super::*;

#[test]
fn a_view_that_sinks_glides_smaller_while_pressed_and_moves_elsewhere_at_once() {
    let button = |x: f32| -> View<()> {
        crate::overlay![
            empty()
                .min_size(20.0, 20.0)
                .press_scale()
                .margin(Insets {
                    left: x,
                    ..Insets::default()
                })
                .align(Align::Start, Align::Start)
        ]
        .into()
    };
    let mut canvas = Canvas::new(button(0.0));
    canvas.draw(None);
    canvas.root.children[0].touched.pressed = true;
    canvas.root.sent.subtree_clean = false;
    let edits = canvas.draw(Some(button(0.0)));
    let sunk = animations(&edits);
    assert!(
        sunk.iter()
            .any(|animation| animation.channel == Channel::Scale && animation.target[0] == 0.95),
        "{edits:?}"
    );
    // A tenth of the width shrunk away, half of it on each side.
    assert!(
        sunk.iter()
            .any(|animation| animation.channel == Channel::Translation
                && (animation.target[0] - 0.5).abs() < 1e-4),
        "{edits:?}"
    );
    canvas.root.children[0].touched.pressed = false;
    canvas.root.sent.subtree_clean = false;
    assert!(
        !animations(&canvas.draw(Some(button(0.0)))).is_empty(),
        "back up"
    );
    let edits = canvas.draw(Some(button(30.0)));
    assert_eq!(animations(&edits), [], "moved at once");
}

#[test]
fn a_view_drawn_at_a_point_stays_there_laid_out_elsewhere_and_glides_back_from_there() {
    let tile = |left: f32, at: Option<(f32, f32)>| -> View<()> {
        let tile = empty()
            .min_size(20.0, 20.0)
            .margin(Insets {
                left,
                ..Insets::default()
            })
            .align(Align::Start, Align::Start);
        crate::overlay![match at {
            Some((x, y)) => tile.position(x, y),
            None => tile.animate(Spring::QUICK),
        }]
        .into()
    };
    let translation = |canvas: &Canvas| {
        canvas.root.children[0]
            .sent
            .group
            .as_ref()
            .and_then(|(_, group)| group.channel(Channel::Translation))
    };
    let mut canvas = Canvas::new(tile(0.0, Some((30.0, 40.0))));
    canvas.draw(None);
    assert_eq!(translation(&canvas), Some([30.0, 40.0, 0.0, 0.0]));
    canvas.draw(Some(tile(50.0, Some((35.0, 40.0)))));
    assert_eq!(translation(&canvas), Some([35.0, 40.0, 0.0, 0.0]));
    let edits = canvas.draw(Some(tile(50.0, None)));
    assert!(
        animations(&edits)
            .iter()
            .any(|animation| animation.channel == Channel::Translation
                && animation.target == [50.0, 0.0, 0.0, 0.0]),
        "{edits:?}"
    );
}

#[test]
fn a_pulsing_view_fades_down_and_up_on_and_on_and_back_once_it_stops() {
    let symbol = |pulsing| empty().min_size(10.0, 10.0).opacity(0.5).pulses(pulsing);
    let mut canvas = Canvas::new(symbol(true));
    let edits = animations(&canvas.draw(None));
    assert!(
        matches!(
            &edits[..],
            [Animation {
                channel: Channel::Opacity,
                target: [0.5, 0.0, 0.0, 0.0],
                curve: Curve::Sweep { span, .. },
                ..
            }] if (span[0] + 0.35).abs() < 1e-6
        ),
        "{edits:?}"
    );
    assert_eq!(canvas.draw(Some(symbol(true))), []);
    let edits = animations(&canvas.draw(Some(symbol(false))));
    assert!(
        matches!(
            &edits[..],
            [Animation {
                channel: Channel::Opacity,
                curve: Curve::Spring { .. },
                ..
            }]
        ),
        "{edits:?}"
    );
}

#[test]
fn an_animated_view_glides_to_its_new_fill() {
    let tinted = |color| empty().animate(Spring::QUICK).background(color);
    let mut canvas = Canvas::new(tinted([1.0, 0.0, 0.0, 1.0]));
    assert_eq!(animations(&canvas.draw(None)), []);
    let edits = canvas.draw(Some(tinted([0.0, 1.0, 0.0, 1.0])));
    assert!(
        matches!(
            &edits[..],
            [Edit::Animate(Animation {
                channel: Channel::Color,
                target: [0.0, 1.0, 0.0, 1.0],
                cookie: 0,
                ..
            })]
        ),
        "{edits:?}"
    );
    assert_eq!(canvas.draw(None), []);
}

#[test]
fn a_fill_recoloured_glides_to_its_colour_and_takes_its_size_at_once() {
    let tint = |width, color| {
        empty()
            .min_size(width, 10.0)
            .background(color)
            .color_transition(Spring::SMOOTH)
            .align(Align::Start, Align::Start)
    };
    let mut canvas = Canvas::new(tint(20.0, [1.0, 0.0, 0.0, 1.0]));
    canvas.draw(None);
    let edits = canvas.draw(Some(tint(30.0, [0.0, 0.0, 1.0, 1.0])));
    assert!(
        matches!(
            &animations(&edits)[..],
            [Animation {
                channel: Channel::Color,
                target: [0.0, 0.0, 1.0, 1.0],
                curve: Curve::Spring { .. },
                ..
            }]
        ),
        "{edits:?}"
    );
    assert!(
        edits.iter().any(|edit| matches!(
            edit,
            Edit::Node { node: NodeData::Rectangle(rectangle), .. }
                if rectangle.rect.width == 30.0
        )),
        "{edits:?}"
    );
}

#[test]
fn a_waving_fill_goes_about_its_middle_until_it_stops_and_glides_back() {
    let sines = [Sine {
        frequency: 7.0,
        amplitude: 0.25,
        phase: 1.0,
    }; 3];
    let bar = |height, waving| {
        let bar = empty()
            .min_size(4.0, height)
            .background([1.0; 4])
            .align(Align::Start, Align::Start);
        if waving { bar.waving(6.0, sines) } else { bar }
    };
    let waved = |edits: &[Edit]| {
        matches!(
            &animations(edits)[..],
            [Animation {
                channel: Channel::Bounds,
                curve: Curve::Wave {
                    swing: [0.0, -3.0, 0.0, 6.0],
                    ..
                },
                ..
            }]
        )
    };
    let mut canvas = Canvas::new(bar(14.0, true));
    let edits = canvas.draw(None);
    assert!(waved(&edits), "{edits:?}");
    assert_eq!(animations(&canvas.draw(Some(bar(14.0, true)))), []);
    // Laid out anew, it waves about where it is now.
    let taller = canvas.draw(Some(bar(18.0, true)));
    assert!(waved(&taller), "{taller:?}");
    let back = animations(&canvas.draw(Some(bar(18.0, false))));
    assert!(
        matches!(
            &back[..],
            [Animation {
                channel: Channel::Bounds,
                target: [0.0, 0.0, 4.0, 18.0],
                curve: Curve::Spring { .. },
                ..
            }]
        ),
        "{back:?}"
    );
}

#[test]
fn a_view_leaps_from_where_it_rests_until_it_lands_or_comes_down() {
    let icon = |leaps: Option<u32>| {
        let view = empty().min_size(10.0, 10.0).offset(3.0, 4.0);
        match leaps {
            Some(leaps) => view.bounce(19.0, 0.7, leaps),
            None => view,
        }
    };
    let leap = |leaps| Curve::Leap {
        height: [0.0, -19.0, 0.0, 0.0],
        period: 0.7,
        leaps,
    };
    let mut canvas = Canvas::new(icon(Some(0)));
    let edits = animations(&canvas.draw(None));
    let leaping = group_of(&canvas.root);
    assert!(
        matches!(
            &edits[..],
            [Animation {
                node,
                channel: Channel::Translation,
                target: [3.0, 4.0, 0.0, 0.0],
                curve,
                ..
            }] if *node == leaping && *curve == leap(0)
        ),
        "{edits:?}"
    );
    assert_eq!(canvas.draw(Some(icon(Some(0)))), []);
    let landing = animations(&canvas.draw(Some(icon(Some(3)))));
    assert!(
        matches!(&landing[..], [Animation { curve, .. }] if *curve == leap(3)),
        "{landing:?}"
    );
    // Landing on its own, it is let finish.
    assert_eq!(canvas.draw(Some(icon(None))), []);
    canvas.draw(Some(icon(Some(0))));
    let down = animations(&canvas.draw(Some(icon(None))));
    assert!(
        matches!(
            &down[..],
            [Animation {
                target: [3.0, 4.0, 0.0, 0.0],
                curve: Curve::Spring { .. },
                ..
            }]
        ),
        "{down:?}"
    );
}

#[test]
fn a_view_refused_again_shakes_about_where_it_is_and_not_as_it_first_shows() {
    let field = |refusals| {
        empty()
            .min_size(10.0, 10.0)
            .offset(3.0, 4.0)
            .refused(refusals)
    };
    let mut canvas = Canvas::new(field(2));
    assert_eq!(animations(&canvas.draw(None)), []);
    let edits = canvas.draw(Some(field(3)));
    let shaken = group_of(&canvas.root);
    assert!(
        matches!(
            &edits[..],
            [Edit::Animate(Animation {
                node,
                channel: Channel::Translation,
                target: [3.0, 4.0, 0.0, 0.0],
                curve: Curve::Shake { swing: [-12.0, 0.0, 0.0, 0.0] },
                ..
            })] if *node == shaken
        ),
        "{edits:?}"
    );
    assert_eq!(canvas.draw(Some(field(3))), []);
    // Fading in as it first shows, it does not shake.
    let pages =
        |shown| stack(shown, [empty().key(1), empty().key(2).refused(1)]).crossfade(Spring::SWIFT);
    let mut canvas = Canvas::new(pages(1).into());
    canvas.draw(None);
    let faded = animations(&canvas.draw(Some(pages(2).into())));
    assert!(
        faded
            .iter()
            .all(|animation| animation.channel == Channel::Opacity),
        "{faded:?}"
    );
}

#[test]
fn a_view_arriving_scaled_shrinks_about_its_middle_to_its_size() {
    let icon = |arrival| empty().min_size(10.0, 10.0).enter_scaled(2.0, arrival);
    let mut canvas = Canvas::new(icon(1));
    let edits = canvas.draw(None);
    let grown = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            node: NodeData::Group(group),
            ..
        } => Some((group.translation, group.scale)),
        _ => None,
    });
    assert_eq!(
        grown,
        // Twice the canvas's 200 by 100 about its middle.
        Some((
            Point {
                x: -100.0,
                y: -50.0
            },
            Point { x: 2.0, y: 2.0 }
        )),
        "{edits:?}"
    );
    let channels: Vec<_> = animations(&edits)
        .into_iter()
        .map(|animation| (animation.channel, animation.target))
        .collect();
    assert_eq!(
        channels,
        [
            (Channel::Translation, [0.0; 4]),
            (Channel::Scale, [1.0, 1.0, 0.0, 0.0])
        ]
    );
    assert_eq!(animations(&canvas.draw(Some(icon(1)))), []);
}

#[test]
fn a_view_arrives_from_a_point_each_time_its_arrival_changes() {
    let tile = |arrival| {
        empty()
            .min_size(10.0, 10.0)
            .offset(3.0, 4.0)
            .animate(Spring::SWIFT)
            .enter_from(40.0, -20.0, arrival)
    };
    let moved_from = |edits: &[Edit], node| {
        edits.iter().find_map(|edit| match edit {
            Edit::Node {
                id,
                node: NodeData::Group(group),
            } if *id == node => Some((group.translation.x, group.translation.y)),
            _ => None,
        })
    };
    let gliding = |edits: &[Edit]| {
        animations(edits)
            .iter()
            .filter(|animation| animation.channel == Channel::Translation)
            .map(|animation| animation.target)
            .collect::<Vec<_>>()
    };
    let mut canvas = Canvas::new(tile(1));
    let edits = canvas.draw(None);
    let group = group_of(&canvas.root);
    assert_eq!(moved_from(&edits, group), Some((43.0, -16.0)));
    assert_eq!(gliding(&edits), [[3.0, 4.0, 0.0, 0.0]]);
    assert_eq!(canvas.draw(Some(tile(1))), []);
    let edits = canvas.draw(Some(tile(2)));
    assert_eq!(moved_from(&edits, group), Some((43.0, -16.0)));
    assert_eq!(gliding(&edits), [[3.0, 4.0, 0.0, 0.0]]);
}

#[test]
fn a_turned_view_turns_about_its_middle_and_arrives_unturned() {
    let tile = |turn: f32, arrival| {
        empty()
            .min_size(40.0, 20.0)
            .turn(turn)
            .animate(Spring::SWIFT)
            .enter_from(30.0, 0.0, arrival)
    };
    let sent = |edits: &[Edit], node| {
        edits.iter().find_map(|edit| match edit {
            Edit::Node {
                id,
                node: NodeData::Group(group),
            } if *id == node => Some((group.turn, group.pivot.x, group.pivot.y)),
            _ => None,
        })
    };
    let turning = |edits: &[Edit]| {
        animations(edits)
            .iter()
            .filter(|animation| animation.channel == Channel::Turn)
            .map(|animation| animation.target[0])
            .collect::<Vec<_>>()
    };
    let mut canvas = Canvas::new(tile(6.0, 1));
    let edits = canvas.draw(None);
    let (group, place) = (group_of(&canvas.root), canvas.root.place);
    let middle = (place.width / 2.0, place.height / 2.0);
    assert_eq!(
        sent(&edits, group),
        Some((0.0, middle.0, middle.1)),
        "unturned"
    );
    assert_eq!(turning(&edits), [6.0]);
    let edits = canvas.draw(Some(tile(-3.0, 1)));
    assert_eq!(turning(&edits), [-3.0], "glides to another turn");
}

#[test]
fn turn_keeps_centre_pivot_when_returning_to_zero() {
    let chevron = |angle: f32| -> View<()> {
        empty()
            .min_size(16.0, 16.0)
            .turn(angle)
            .animate(Spring::QUICK)
    };
    let mut canvas = Canvas::new(chevron(90.0));
    let _ = canvas.draw(None);
    let edits = canvas.draw(Some(chevron(0.0)));
    assert!(
        edits.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 0.0)
        ),
        "turn animates back to 0 degrees"
    );
    let snapped_pivot = edits.iter().any(|e| {
        matches!(
            e,
            Edit::Node {
                node: NodeData::Group(group),
                ..
            } if group.pivot == Point::default()
        )
    });
    assert!(
        !snapped_pivot,
        "pivot must stay at centre while rotating back to 0"
    );
}

#[test]
fn held_scale_glides_on_quick_spring() {
    let view: View<()> = empty().min_size(20.0, 20.0).held_scale(1.3);
    let mut canvas = Canvas::new(view);
    let _ = canvas.draw(None);

    canvas.root.touched.held = true;
    let grown = canvas.draw(None);
    assert!(
        grown.iter().any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && (a.target[0] - 1.3).abs() < 1e-4)),
        "held_scale animates scale up to 1.3"
    );

    canvas.root.touched.held = false;
    let shrunk = canvas.draw(None);
    assert!(
        shrunk.iter().any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && (a.target[0] - 1.0).abs() < 1e-4)),
        "held_scale animates scale back to 1.0"
    );
}

#[test]
fn phased_pulse_uses_sine_wave_and_springs_back_when_stopped() {
    let dot = |on: bool| -> View<()> { empty().min_size(6.0, 6.0).pulses_phased(on, 2.0) };
    let mut canvas = Canvas::new(dot(true));
    let edits = animations(&canvas.draw(None));
    assert!(
        matches!(
            &edits[..],
            [Animation {
                channel: Channel::Opacity,
                curve: Curve::Wave { sines, .. },
                ..
            }] if (sines[0].phase - 2.0).abs() < 1e-6
        ),
        "{edits:?}"
    );
    assert_eq!(canvas.draw(Some(dot(true))), []);

    let stopped = animations(&canvas.draw(Some(dot(false))));
    assert!(
        matches!(
            &stopped[..],
            [Animation {
                channel: Channel::Opacity,
                target,
                curve: Curve::Spring { .. },
                ..
            }] if (target[0] - 1.0).abs() < 1e-6
        ),
        "{stopped:?}"
    );
}

#[test]
fn attention_pulses_accent_overlay_on_counter_change_and_cleans_up_on_settle() {
    let view = |count: u32| -> View<()> { empty().min_size(40.0, 20.0).attention(count) };
    let mut canvas = Canvas::new(view(1));
    assert!(
        animations(&canvas.draw(None)).is_empty(),
        "first draw does not fire attention pulse"
    );

    let pulsed = canvas.draw(Some(view(2)));
    let cookie = animations(&pulsed)
        .into_iter()
        .find_map(|a| {
            (a.channel == Channel::Color && matches!(a.curve, Curve::Leap { leaps: 1, .. }))
                .then_some(a.cookie)
        })
        .expect("attention emits one-shot Color leap animation");
    assert!(cookie != 0);
    let overlay_id = canvas
        .root
        .sent
        .attention_node
        .as_ref()
        .expect("attention overlay node created")
        .0;

    canvas.settle(cookie);
    let settled = canvas.draw(None);
    assert!(
        settled.contains(&Edit::Destroy(overlay_id)),
        "settled attention overlay is destroyed"
    );
    assert!(canvas.root.sent.attention_node.is_none());

    // Resetting attention back to 0 must not trigger a second pulse.
    let cleared = canvas.draw(Some(view(0)));
    assert!(
        animations(&cleared).is_empty(),
        "resetting attention to 0 must not pulse: {cleared:?}"
    );
    assert!(canvas.root.sent.attention_node.is_none());

    // Setting a fresh non-zero counter after 0 triggers again.
    let retriggered = canvas.draw(Some(view(3)));
    assert!(
        animations(&retriggered)
            .iter()
            .any(|a| a.channel == Channel::Color
                && matches!(a.curve, Curve::Leap { leaps: 1, .. })),
        "re-triggering attention after reset pulses again: {retriggered:?}"
    );
}

#[test]
fn refused_reset_to_zero_does_not_shake() {
    let view = |count: u32| -> View<()> { empty().min_size(80.0, 32.0).refused(count) };
    let mut canvas = Canvas::new(view(0));
    assert_eq!(animations(&canvas.draw(None)), []);

    let first = animations(&canvas.draw(Some(view(1))));
    assert!(
        first
            .iter()
            .any(|a| a.channel == Channel::Translation && matches!(a.curve, Curve::Shake { .. })),
        "incrementing refused shakes: {first:?}"
    );

    let cleared = animations(&canvas.draw(Some(view(0))));
    assert!(
        cleared.is_empty(),
        "resetting refused back to 0 must not shake: {cleared:?}"
    );

    let second = animations(&canvas.draw(Some(view(2))));
    assert!(
        second
            .iter()
            .any(|a| a.channel == Channel::Translation && matches!(a.curve, Curve::Shake { .. })),
        "subsequent non-zero refusal shakes again: {second:?}"
    );
}

#[test]
fn enabled_toggle_glides_opacity_on_quick_spring() {
    use crate::view::WidgetInput;

    let view = |enabled: bool| -> View<()> {
        empty()
            .min_size(60.0, 24.0)
            .background([0.2, 0.4, 0.8, 1.0])
            .enabled(enabled)
    };
    let mut canvas = Canvas::new(view(true));
    let _ = canvas.draw(None);

    let disabled = animations(&canvas.draw(Some(view(false))));
    assert!(
        disabled.iter().any(|a| {
            a.channel == Channel::Opacity
                && matches!(a.curve, Curve::Spring { .. })
                && (a.target[0] - meridian_style::DISABLED).abs() < 1e-4
        }),
        "disabling glides opacity to DISABLED: {disabled:?}"
    );

    let reenabled = animations(&canvas.draw(Some(view(true))));
    assert!(
        reenabled.iter().any(|a| {
            a.channel == Channel::Opacity
                && matches!(a.curve, Curve::Spring { .. })
                && (a.target[0] - 1.0).abs() < 1e-4
        }),
        "re-enabling glides opacity back to 1.0: {reenabled:?}"
    );
}

#[test]
fn toggle_group_slides_thumb_between_selected_choices() {
    let group = |chosen: usize| -> View<()> {
        crate::toggle_group(
            [
                crate::Toggle::text("Create", ()),
                crate::Toggle::text("Restore", ()),
            ],
            Some(chosen),
        )
    };
    // Verify toggle_group does not claim spare space in an expanding column or row.
    let mut boxed = Canvas::new(
        crate::column![group(0).key("tg"), empty().expand()]
            .expand()
            .into(),
    );
    boxed.width = 400.0;
    let _ = boxed.draw(None);
    let tg = &boxed.root.children[0];
    assert!(
        tg.place.height < 48.0,
        "toggle_group keeps compact natural height in expanding column, got {}",
        tg.place.height
    );

    let mut canvas = Canvas::new(group(0));
    canvas.width = 240.0;
    let _ = canvas.draw(None);
    let track = &canvas.root.children[0];
    let thumb_h = track.children[0].place.height;
    assert!(
        thumb_h >= 24.0,
        "toggle_group thumb fills segment height without expand(), got {thumb_h}"
    );

    let switched = canvas.draw(Some(group(1)));
    assert!(
        animations(&switched)
            .iter()
            .any(|a| a.channel == Channel::Translation && a.target[0] > 10.0),
        "switching toggle_group slides thumb horizontally: {:?}",
        animations(&switched)
    );
}

#[test]
fn offset_velocity_and_on_settled_carry_velocity_and_deliver_cookie_message() {
    let mut canvas = Canvas::new(empty().min_size(100.0, 40.0).key(1).animate(Spring::SWIFT));
    let _ = canvas.draw(None);

    let dismissed = empty()
        .min_size(100.0, 40.0)
        .key(1)
        .animate(Spring::SWIFT)
        .offset(392.0, 0.0)
        .offset_velocity(850.0, 0.0)
        .opacity(0.0)
        .on_settled(());
    let edits = canvas.draw(Some(dismissed));
    let mut cookies = Vec::new();
    let mut trans_vel = None;
    for edit in &edits {
        if let Edit::Animate(anim) = edit {
            if anim.channel == Channel::Translation {
                trans_vel = anim.velocity;
            }
            cookies.push((anim.channel, anim.cookie));
        }
    }
    assert_eq!(trans_vel, Some([850.0, 0.0, 0.0, 0.0]));
    assert_eq!(cookies.len(), 2, "both translation and opacity animate");
    let trans_cookie = cookies
        .iter()
        .find_map(|&(ch, c)| (ch == Channel::Translation).then_some(c))
        .expect("translation cookie");
    let opacity_cookie = cookies
        .iter()
        .find_map(|&(ch, c)| (ch == Channel::Opacity).then_some(c))
        .expect("opacity cookie");
    assert_ne!(trans_cookie, 0);
    assert_ne!(opacity_cookie, 0);
    assert_ne!(trans_cookie, opacity_cookie);

    // Settling translation alone (e.g. under reduced motion) must not fire
    // on_settled while opacity is still fading.
    assert_eq!(canvas.settle(trans_cookie), []);
    assert_eq!(canvas.settle(opacity_cookie), [()]);
    // Settling again with the same cookies does not fire a second time.
    assert_eq!(canvas.settle(opacity_cookie), []);
    assert_eq!(canvas.tell_settled(), []);

    // Arming on_settled on a node drawn for the first time (no transition
    // starts) must report settled once without leaking the callback.
    let mut never_drawn = Canvas::new(
        empty()
            .min_size(100.0, 40.0)
            .key(2)
            .animate(Spring::SWIFT)
            .offset(392.0, 0.0)
            .opacity(0.0)
            .on_settled(()),
    );
    let _ = never_drawn.draw(None);
    assert_eq!(never_drawn.tell_settled(), [()]);
    // Subsequent redraws with on_settled still attached do not re-fire.
    let _ = never_drawn.draw(None);
    assert_eq!(never_drawn.tell_settled(), []);
}

#[test]
fn tell_settled_skips_clean_trees_and_preserves_preorder_and_deferred_delivery() {
    let mut plain = Canvas::new(
        crate::column![
            empty().min_size(40.0, 20.0).key(1),
            empty().min_size(40.0, 20.0).key(2),
        ]
        .into(),
    );
    let _ = plain.draw(None);
    assert!(
        !plain.root.sent.subtree_settled_now,
        "views without on_settled leave subtree_settled_now clear"
    );
    assert_eq!(plain.tell_settled(), []);

    let tree: View<u8> = crate::column![
        crate::column![empty().min_size(20.0, 20.0).key(10).on_settled(2_u8)]
            .key(1)
            .on_settled(1_u8),
        empty().min_size(20.0, 20.0).key(20).on_settled(3_u8),
    ]
    .into();
    let mut root = crate::draw::drawn(tree, 200.0, 100.0);
    assert!(root.sent.subtree_settled_now);
    let mut told = Vec::new();
    root.tell_settled(&mut told);
    assert_eq!(told, [1, 2, 3]);
    assert!(!root.sent.subtree_settled_now);
    assert!(!root.children[0].sent.subtree_settled_now);
    assert!(!root.children[1].sent.subtree_settled_now);

    // Drawing again before tell_settled runs (e.g. hidden surface) preserves
    // pending delivery even when the second draw hits the subtree_clean path.
    let mut deferred =
        Canvas::new(crate::column![empty().min_size(20.0, 20.0).key(30).on_settled(())].into());
    let _ = deferred.draw(None);
    let _ = deferred.draw(None);
    assert!(deferred.root.sent.subtree_settled_now);
    assert_eq!(deferred.tell_settled(), [()]);
    assert!(!deferred.root.sent.subtree_settled_now);
    let _ = deferred.draw(None);
    assert!(!deferred.root.sent.subtree_settled_now);
    assert_eq!(deferred.tell_settled(), []);
}
