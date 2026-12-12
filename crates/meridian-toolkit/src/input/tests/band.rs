use super::{
    super::hover::resting_in, BAR_REST, Surface, TOOLTIP_WAIT, Told, UP, bar, clicked, down,
    down_pointer, knobs_held, list, moved, offset, pointer_to,
};
use crate::{
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook,
    seat::Input,
    tree::Shown,
    view::{
        Align, Axis, Band, Finger, Insets, Modifiers, ScrollSource, View, carousel, empty, label,
        lazy_grid, scroll,
    },
};

#[test]
fn a_band_drawn_from_between_a_grid_s_cells_tells_the_cells_it_covers() {
    let mut surface = Surface::new(
        scroll(
            Axis::Down,
            lazy_grid(4, 8, (40.0, 40.0), |at| {
                empty().on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
            })
            .spacing(10.0)
            .on_band(Told::Banded)
            .margin(Insets::all(10.0)),
        )
        .into(),
    );
    let pointer = |x, y| Input::Moved {
        by: Finger::Pointer,
        x,
        y,
    };
    let up = Input::Up {
        by: Finger::Pointer,
    };
    let banded = |cells: &[usize], ended| {
        Told::Banded(Band {
            cells: cells.to_vec(),
            keys: Modifiers::default(),
            ended,
        })
    };
    let band = |surface: &Surface| match &surface.root.children[0].shown {
        Shown::LazyGrid(lazy) => lazy.band,
        _ => unreachable!("a lazy grid"),
    };
    surface.take(&down_pointer(55.0, 55.0));
    assert_eq!(
        surface.take(&pointer(130.0, 70.0)),
        [banded(&[5, 6], false)]
    );
    assert!(band(&surface).is_some(), "drawn while held");
    assert_eq!(surface.take(&pointer(131.0, 71.0)), [], "the same cells");
    assert_eq!(
        surface.take(&pointer(180.0, 70.0)),
        [banded(&[5, 6, 7], false)]
    );
    assert_eq!(surface.take(&up), [banded(&[5, 6, 7], true)]);
    assert!(band(&surface).is_none());

    surface.take(&down_pointer(55.0, 55.0));
    assert_eq!(surface.take(&up), [banded(&[], true)], "a press on none");

    surface.take(&down_pointer(5.0, 5.0));
    assert_eq!(
        surface.take(&pointer(70.0, 70.0)),
        [banded(&[0, 1, 4, 5], false)],
        "from the scroll view around it"
    );
    surface.take(&up);

    surface.take(&down_pointer(20.0, 20.0));
    surface.take(&pointer(130.0, 70.0));
    assert!(
        !surface
            .take(&up)
            .iter()
            .any(|told| matches!(told, Told::Banded(_))),
        "a cell is pressed, not banded over"
    );
}

#[test]
fn a_grid_under_a_solid_shade_draws_no_band() {
    let grid = scroll(
        Axis::Down,
        lazy_grid(4, 8, (40.0, 40.0), |at| {
            empty().on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
        })
        .spacing(10.0)
        .on_band(Told::Banded)
        .margin(Insets::all(10.0)),
    );
    let mut surface = Surface::new(crate::overlay![grid, empty().expand().input_region()].into());
    let pointer = |x, y| Input::Moved {
        by: Finger::Pointer,
        x,
        y,
    };
    surface.take(&down_pointer(55.0, 55.0));
    let mut told = surface.take(&pointer(130.0, 70.0));
    told.extend(surface.take(&Input::Up {
        by: Finger::Pointer,
    }));
    assert_eq!(told, [], "nothing banded under the shade");
}

#[test]
fn a_table_tells_the_keys_a_row_was_pressed_with_and_the_rows_a_band_covers() {
    let table = crate::table([crate::TableColumn::new("Name")], 1, |_, _| empty())
        .on_press(|at, keys| {
            Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX) + u8::from(keys.control))
        })
        .each_row(|_, row| row.on_touch_press(Told::Held))
        .on_band(Told::Banded);
    let mut surface = Surface::new(table.into());
    let control = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    surface.take(&Input::Down {
        by: Finger::Pointer,
        x: 100.0,
        y: 50.0,
        keys: control,
    });
    let up = Input::Up {
        by: Finger::Pointer,
    };
    assert_eq!(surface.take(&up), [Told::Pressed(1)]);

    surface.take(&down(100.0, 50.0));
    assert_eq!(surface.take(&UP), [Told::Held], "as each row has it");

    surface.take(&down_pointer(100.0, 90.0));
    assert_eq!(
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 120.0,
            y: 60.0,
        }),
        [Told::Banded(Band {
            cells: vec![0],
            keys: Modifiers::default(),
            ended: false,
        })],
        "from under the rows"
    );
}

#[test]
fn a_table_s_rows_are_as_tall_as_it_is_told_and_never_shorter_than_its_header() {
    let pressed_at = |height: f32, y: f32| {
        let table = crate::table([crate::TableColumn::new("Name")], 3, |_, _| empty())
            .on_press(|at, _| Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
            .row_height(height);
        let mut surface = Surface::new(table.into());
        surface.take(&down_pointer(100.0, y));
        surface.take(&Input::Up {
            by: Finger::Pointer,
        })
    };
    assert_eq!(pressed_at(40.0, 76.0), [Told::Pressed(0)]);
    assert_eq!(pressed_at(40.0, 80.0), [Told::Pressed(1)]);
    assert_eq!(pressed_at(10.0, 76.0), [Told::Pressed(1)], "36 tall");
}

#[test]
fn a_band_at_the_edge_of_its_scroll_view_scrolls_it_on() {
    let mut surface = Surface::new(
        scroll(
            Axis::Down,
            lazy_grid(4, 40, (40.0, 40.0), |_| empty())
                .spacing(10.0)
                .on_band(Told::Banded),
        )
        .into(),
    );
    let pointer = |x, y| Input::Moved {
        by: Finger::Pointer,
        x,
        y,
    };
    let last_band = |told: Vec<Told>| {
        told.into_iter().rev().find_map(|told| match told {
            Told::Banded(band) => Some(band.cells),
            _ => None,
        })
    };
    surface.take(&down_pointer(45.0, 45.0));
    assert_eq!(
        last_band(surface.take(&pointer(60.0, 99.0))),
        Some(vec![5]),
        "in sight, only the second row"
    );
    surface.tick();
    let told = surface.wait(std::time::Duration::from_millis(500));
    let (scrolled, _) = offset(&surface);
    // 29 into the edge's 30, at 15 a second each, for half a second.
    assert!((scrolled - 217.5).abs() < 1.0, "{scrolled}");
    assert_eq!(last_band(told), Some(vec![5, 9, 13, 17, 21, 25]));
    surface.take(&pointer(60.0, 50.0));
    surface.tick();
    surface.wait(std::time::Duration::from_millis(500));
    assert!(
        (offset(&surface).0 - 217.5).abs() < 1.0,
        "away from the edge"
    );
}

#[test]
fn a_sliders_knob_is_held_while_a_finger_holds_the_slider_wherever_it_went() {
    let slider =
        crate::controls::slider(0.9, |value, _| Told::Turned(value, 0.0)).min_size(300.0, 0.0);
    let mut surface = Surface::new(crate::row![slider].into());
    let held = |surface: &Surface| {
        let mut held = Vec::new();
        knobs_held(&surface.root, &mut held);
        held
    };
    surface.fingers.mark(&mut surface.root);
    assert_eq!(held(&surface), [false]);
    // Far from the knob, which is at the other end.
    surface.take(&down(20.0, 17.0));
    surface.fingers.mark(&mut surface.root);
    assert_eq!(held(&surface), [true]);
    surface.take(&moved(150.0, 60.0));
    surface.fingers.mark(&mut surface.root);
    assert_eq!(held(&surface), [true], "held off the slider too");
    surface.take(&UP);
    surface.fingers.mark(&mut surface.root);
    assert_eq!(held(&surface), [false]);
}

#[test]
fn a_finger_moves_a_level_by_as_far_as_it_goes_and_the_pointer_sets_it_where_it_is() {
    let level = crate::controls::level_slider(
        (empty(), String::new()),
        None,
        (0.2, 1.0),
        40.0,
        |value, held| Told::Turned(value, f32::from(u8::from(held))),
    )
    .min_size(200.0, 0.0);
    let mut surface = Surface::new(crate::row![level].into());
    let set = |told: Vec<Told>| match told[..] {
        [Told::Turned(value, held)] => ((value * 100.0).round() / 100.0, held > 0.5),
        _ => panic!("{told:?}"),
    };
    assert_eq!(set(surface.take(&down(160.0, 20.0))), (0.2, true));
    assert_eq!(set(surface.take(&moved(180.0, 25.0))), (0.3, true));
    assert_eq!(set(surface.take(&moved(-400.0, 25.0))), (0.0, true));
    assert_eq!(set(surface.take(&moved(140.0, 25.0))), (0.1, true));
    assert_eq!(set(surface.take(&UP)), (0.1, false));
    let pointer = Input::Down {
        by: Finger::Pointer,
        x: 160.0,
        y: 20.0,
        keys: Modifiers::default(),
    };
    assert_eq!(set(surface.take(&pointer)), (0.8, true));
}

#[test]
fn what_a_shade_covers_is_not_marked_under_the_pointer() {
    let page = |shaded: bool| {
        let button = empty::<Told>()
            .min_size(50.0, 50.0)
            .on_press(Told::Pressed(1));
        let shade = shaded.then(|| empty().expand().input_region());
        crate::overlay![button, ..shade]
            .min_size(100.0, 100.0)
            .into()
    };
    for shaded in [false, true] {
        let mut surface = Surface::new(page(shaded));
        surface.take(&pointer_to(20.0, 20.0));
        surface.fingers.mark(&mut surface.root);
        assert_eq!(
            surface.root.children[0].touched.hovered, !shaded,
            "shaded: {shaded}"
        );
    }
}

#[test]
fn what_the_pointer_left_is_no_longer_marked_under_it() {
    let nested = |press: u8| {
        crate::row![empty().min_size(50.0, 50.0).on_press(Told::Pressed(press))]
            .min_size(100.0, 100.0)
    };
    let mut surface = Surface::new(crate::row![nested(1), nested(2)].into());
    let hovered = |surface: &Surface| -> Vec<bool> {
        let sides = &surface.root.children;
        [
            &sides[0],
            &sides[0].children[0],
            &sides[1],
            &sides[1].children[0],
        ]
        .iter()
        .map(|node| node.touched.hovered)
        .collect()
    };
    surface.take(&pointer_to(20.0, 20.0));
    surface.fingers.mark(&mut surface.root);
    assert_eq!(hovered(&surface), [true, true, false, false]);
    surface.take(&pointer_to(170.0, 80.0));
    surface.fingers.mark(&mut surface.root);
    assert_eq!(hovered(&surface), [false, false, true, false]);
    surface.take(&Input::Left);
    surface.fingers.mark(&mut surface.root);
    assert_eq!(hovered(&surface), [false; 4]);
}

#[test]
fn a_scroll_view_s_bar_shows_as_it_scrolls_and_under_the_pointer_and_stays_a_while_after() {
    let mut surface = Surface::new(list());
    assert_eq!(bar(&surface), crate::tree::Bar::default(), "hidden at rest");
    surface.take(&down(100.0, 80.0));
    surface.take(&moved(100.0, 60.0));
    surface.take(&moved(100.0, 20.0));
    assert!(offset(&surface).0 > 0.0, "scrolled by the finger");
    surface.take(&UP);
    surface.tick();
    assert_eq!(
        bar(&surface),
        crate::tree::Bar::default(),
        "none for a finger"
    );
    surface.take(&pointer_to(100.0, 50.0));
    surface.take(&Input::Scroll {
        dx: 0.0,
        dy: 30.0,
        notches: false,
        keys: Modifiers::default(),
        source: ScrollSource::Wheel,
    });
    let (_, next) = surface.tick();
    assert!(bar(&surface).until.is_some(), "shown as it scrolls");
    assert_eq!(next, Some(surface.now + BAR_REST));
    surface.wait(BAR_REST);
    assert_eq!(
        bar(&surface),
        crate::tree::Bar::default(),
        "gone a while after"
    );

    surface.take(&pointer_to(195.0, 50.0));
    surface.tick();
    assert!(
        bar(&surface).hovered,
        "wide under the pointer near its edge"
    );
    surface.take(&pointer_to(100.0, 50.0));
    surface.tick();
    let left = bar(&surface);
    assert!(!left.hovered && left.until.is_some(), "{left:?}");
    surface.wait(BAR_REST);
    assert_eq!(bar(&surface), crate::tree::Bar::default());
}

#[test]
fn the_pointer_drags_a_scroll_view_s_thumb_along_its_track_and_presses_beside_it() {
    let mut surface = Surface::new(list());
    // 100 rows of 20 in a view 100 tall: a thumb 32 long travels the track
    // inset from both ends at the default corner scale.
    surface.take(&pointer_to(196.0, 80.0));
    surface.tick();
    surface.take(&down_pointer(196.0, 80.0));
    let told = surface.take(&Input::Up {
        by: Finger::Pointer,
    });
    assert_eq!(told, [Told::Pressed(4)], "beside the thumb, the row");

    let inset = crate::tree::BAR_ROOM
        + crate::tree::BAR_ENDS * meridian_style::Choices::default().corner_scale;
    let travel = 100.0 - 2.0 * inset - 32.0;
    let start_y = inset + 5.0;
    let drag = travel / 2.0;
    surface.take(&pointer_to(196.0, start_y));
    surface.tick();
    surface.take(&down_pointer(196.0, start_y));
    assert!(bar(&surface).held);
    surface.take(&pointer_to(196.0, start_y + drag));
    let (offset, gliding) = offset(&surface);
    assert!((offset - 950.0).abs() < 0.01 && !gliding, "{offset}");
    let told = surface.take(&Input::Up {
        by: Finger::Pointer,
    });
    assert_eq!(told, [], "the thumb presses nothing");
    assert!(!bar(&surface).held && bar(&surface).until.is_some());
}

#[test]
fn a_press_tells_the_modifiers_held_as_it_came_down() {
    let mut surface = Surface::new(
        empty()
            .min_size(200.0, 100.0)
            .on_press_with(|keys| Told::Pressed(u8::from(keys.control))),
    );
    let control = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    for (keys, pressed) in [(control, 1), (Modifiers::default(), 0)] {
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 50.0,
            y: 50.0,
            keys,
        });
        let told = surface.take(&Input::Up {
            by: Finger::Pointer,
        });
        assert_eq!(told, [Told::Pressed(pressed)]);
    }
}

#[test]
fn a_view_drawn_past_one_that_spills_takes_presses_and_past_one_that_does_not_none() {
    let beside = || {
        empty()
            .min_size(50.0, 100.0)
            .align(Align::Start, Align::Start)
            .offset(100.0, 0.0)
            .on_press(Told::Pressed(1))
    };
    let mut kept = Surface::new(
        crate::row![
            crate::overlay![beside()].min_size(50.0, 100.0),
            empty().min_size(150.0, 100.0),
        ]
        .into(),
    );
    assert_eq!(clicked(&mut kept, 120.0, 50.0), []);
    let mut spilling = Surface::new(
        crate::row![
            crate::overlay![beside()]
                .min_size(50.0, 100.0)
                .input_overflow(),
            empty().min_size(150.0, 100.0),
        ]
        .into(),
    );
    assert_eq!(clicked(&mut spilling, 120.0, 50.0), [Told::Pressed(1)]);
}

#[test]
fn a_tooltip_goes_as_the_wheel_turns_its_view_away_from_a_pointer_at_rest() {
    let tile = || {
        empty()
            .min_size(100.0, 100.0)
            .on_press(Told::Pressed(1))
            .tooltip("tile")
    };
    let mut surface = Surface::new(carousel(Axis::Across, [tile(), tile()]).into());
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 50.0,
    });
    surface.wait(TOOLTIP_WAIT);
    let first = &surface.root.children[0].children[0];
    assert_eq!(first.rest, Some(crate::tree::Rest::Long));
    surface.take(&Input::Scroll {
        dx: 0.0,
        dy: 1.0,
        notches: true,
        keys: Modifiers::default(),
        source: ScrollSource::Wheel,
    });
    let first = &surface.root.children[0].children[0];
    assert_eq!(first.rest, None);
    // The next is at rest under it from there, its tooltip not at once.
    let second = &surface.root.children[0].children[1];
    assert!(matches!(second.rest, Some(crate::tree::Rest::Since(_))));
}

#[test]
fn removing_tooltip_clears_rest_and_shown_tooltip_before_pointer_leaves() {
    let view = |tipped: bool| -> View<Told> {
        let first = empty().min_size(100.0, 100.0);
        let first = if tipped { first.tooltip("tile") } else { first };
        crate::row![first, empty().min_size(100.0, 100.0)].into()
    };
    let mut surface = Surface::new(view(true));
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 50.0,
    });
    surface.wait(TOOLTIP_WAIT);
    surface.root.children[0].tooltip = Some(crate::tree::Popover::tooltip(label("tile").into()));
    surface.root.sum();
    assert_eq!(surface.root.children[0].rest, Some(crate::tree::Rest::Long));
    assert!(surface.root.children[0].sent.drawn_from.is_some());
    assert!(surface.root.children[0].sent.subtree_clean);

    surface.root.update(view(false), &mut Vec::new());
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 150.0,
        y: 50.0,
    });
    surface.take(&Input::Left);

    let first = &surface.root.children[0];
    assert_eq!(first.rest, None, "removing a tooltip must clear rest state");
    assert!(
        first.tooltip.is_none(),
        "removing a tooltip must clear an active tooltip popover"
    );
    assert!(
        first.sent.drawn_from.is_none(),
        "clearing a shown tooltip must invalidate draw cache"
    );
    assert!(
        !first.sent.subtree_clean,
        "clearing a shown tooltip must mark subtree dirty"
    );
    assert!(!resting_in(&surface.root));
}

#[test]
fn pages_held_by_the_pointer_come_to_rest_when_it_is_taken_away() {
    let mut surface = Surface::new(
        carousel(
            Axis::Across,
            [
                empty().min_size(100.0, 100.0),
                empty().min_size(100.0, 100.0),
            ],
        )
        .into(),
    );
    surface.take(&down_pointer(180.0, 50.0));
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 150.0,
        y: 50.0,
    });
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 100.0,
        y: 50.0,
    });
    surface.take(&Input::Left);
    let (offset, gliding) = offset(&surface);
    assert!(gliding, "left where the pointer had them");
    assert!(
        offset.rem_euclid(200.0).abs() < 0.5,
        "between pages: {offset}"
    );
}

#[test]
fn a_view_reading_fingers_drawn_past_one_that_spills_reads_them() {
    let mut surface = Surface::new(
        crate::row![
            crate::overlay![
                empty()
                    .min_size(50.0, 100.0)
                    .align(Align::Start, Align::Start)
                    .offset(100.0, 0.0)
                    .on_touch(|touch| Some(Told::Touched(touch)))
            ]
            .min_size(50.0, 100.0)
            .input_overflow(),
            empty().min_size(150.0, 100.0),
        ]
        .into(),
    );
    let told = surface.take(&Input::Down {
        by: Finger::Touch(1),
        x: 120.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    assert_eq!(told.len(), 1, "{told:?}");
}
