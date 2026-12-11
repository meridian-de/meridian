use super::{
    super::{Frame, pressed_within},
    FINGER, LONG_PRESS, Surface, Told, UP, down, down_pointer, moved, two,
};
use crate::{
    WidgetInput, WidgetLayout, WidgetLook,
    seat::Input,
    view::{
        Align, Drag, DragPhase, Finger, Modifiers, Phase, Pinch, ScrollDelta, ScrollSource, Touch,
        empty, lazy_grid,
    },
};

#[test]
fn a_view_is_pressed_when_let_go_of_over_it() {
    let mut surface = Surface::new(two());
    assert_eq!(surface.take(&down(150.0, 50.0)), []);
    assert_eq!(surface.take(&moved(160.0, 60.0)), []);
    assert_eq!(surface.take(&UP), [Told::Pressed(2)]);
    surface.take(&down(150.0, 50.0));
    surface.take(&moved(50.0, 50.0));
    assert_eq!(surface.take(&UP), []);
}

#[test]
fn a_view_holding_presses_keeps_them_from_what_it_is_in() {
    let mut surface = Surface::new(
        crate::overlay![
            empty()
                .min_size(100.0, 100.0)
                .absorbs_presses()
                .align(Align::Start, Align::Start)
        ]
        .on_press(Told::Pressed(1))
        .into(),
    );
    surface.take(&down(50.0, 50.0));
    assert_eq!(surface.take(&UP), []);
    surface.take(&down(150.0, 50.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
}

#[test]
fn a_view_told_of_presses_within_hears_each_beside_what_takes_it() {
    let mut surface = Surface::new(
        crate::row![
            empty().min_size(100.0, 100.0).on_press(Told::Pressed(1)),
            empty().min_size(100.0, 100.0),
        ]
        .on_press_within(|x, y| Told::Pointed(Some((x, y))))
        .into(),
    );
    let mut told = Vec::new();
    for at in [(50.0, 50.0), (150.0, 20.0), (250.0, 20.0)] {
        pressed_within(&surface.root, Frame::SURFACE, at, &mut told);
    }
    assert_eq!(
        told,
        [
            Told::Pointed(Some((50.0, 50.0))),
            Told::Pointed(Some((150.0, 20.0)))
        ]
    );
    surface.take(&down(50.0, 50.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
}

#[test]
fn nothing_in_an_insensitive_view_is_pressed_or_touched() {
    let mut surface = Surface::new(
        crate::row![
            crate::row![empty().min_size(100.0, 100.0).on_press(Told::Pressed(1))].enabled(false),
            empty()
                .min_size(100.0, 100.0)
                .on_touch(|touch| Some(Told::Touched(touch)))
                .enabled(false),
        ]
        .into(),
    );
    surface.take(&down(50.0, 50.0));
    assert_eq!(surface.take(&UP), []);
    surface.take(&down(150.0, 50.0));
    assert_eq!(surface.take(&UP), []);
}

#[test]
fn a_view_held_still_is_held_long_and_not_pressed() {
    let held = || empty().on_press(Told::Pressed(1)).on_long_press(Told::Held);
    let mut surface = Surface::new(held());
    let long = {
        let mut told = Vec::new();
        surface.fingers.take(
            &mut surface.root,
            &down(10.0, 10.0),
            surface.now,
            surface.now,
            &mut told,
            &mut Vec::new(),
        )
    };
    assert_eq!(long, Some(surface.now + LONG_PRESS));
    assert_eq!(surface.wait(LONG_PRESS / 2), []);
    assert_eq!(surface.wait(LONG_PRESS / 2), [Told::Held]);
    assert_eq!(surface.wait(LONG_PRESS), []);
    assert_eq!(surface.take(&UP), []);
}

#[test]
fn a_press_held_long_on_a_view_is_held_long_on_what_it_is_in() {
    let mut surface = Surface::new(
        crate::overlay![empty().on_press(Told::Pressed(1))]
            .on_long_press(Told::Held)
            .into(),
    );
    surface.take(&down(10.0, 10.0));
    assert_eq!(surface.wait(LONG_PRESS), [Told::Held]);
    assert_eq!(surface.take(&UP), []);
    surface.take(&down(10.0, 10.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
}

#[test]
fn a_view_woken_before_it_is_held_long_is_woken_again_then() {
    let mut surface = Surface::new(empty().on_press(Told::Pressed(1)).on_long_press(Told::Held));
    surface.take(&down(10.0, 10.0));
    let due = surface.now + LONG_PRESS;
    surface.now = due
        .checked_sub(std::time::Duration::from_micros(1))
        .expect("a moment before");
    assert_eq!(surface.tick(), (Vec::new(), Some(due)));
    surface.now = due;
    assert_eq!(surface.tick(), (vec![Told::Held], None));
}

#[test]
fn a_view_held_long_by_fingers_alone_is_pressed_as_the_pointer_lets_go() {
    let mut surface = Surface::new(
        empty()
            .on_press(Told::Pressed(1))
            .on_touch_long_press(Told::Held),
    );
    let by = Finger::Pointer;
    surface.take(&Input::Down {
        by,
        x: 10.0,
        y: 10.0,
        keys: Modifiers::default(),
    });
    assert_eq!(surface.wait(LONG_PRESS), []);
    assert_eq!(surface.take(&Input::Up { by }), [Told::Pressed(1)]);
    surface.take(&down(10.0, 10.0));
    assert_eq!(surface.wait(LONG_PRESS), [Told::Held]);
    assert_eq!(surface.take(&UP), []);
}

#[test]
fn a_finger_held_long_opens_the_menu_the_secondary_button_opens_there() {
    let menu = || {
        empty()
            .on_press(Told::Pressed(1))
            .on_secondary_press(Told::Menu)
    };
    let mut surface = Surface::new(menu());
    surface.take(&down(10.0, 12.0));
    assert_eq!(surface.wait(LONG_PRESS), [Told::Menu(10.0, 12.0)]);
    assert_eq!(surface.take(&UP), [], "the menu opened in place of a press");
    let by = Finger::Pointer;
    surface.take(&Input::Down {
        by,
        x: 10.0,
        y: 12.0,
        keys: Modifiers::default(),
    });
    assert_eq!(surface.wait(LONG_PRESS), [], "the pointer has its button");
    assert_eq!(surface.take(&Input::Up { by }), [Told::Pressed(1)]);
}

#[test]
fn a_finger_held_long_opens_a_finger_s_own_menu_unless_the_view_holds_it_long() {
    let mut surface = Surface::new(
        empty()
            .on_press(Told::Pressed(1))
            .on_secondary_press(Told::Menu)
            .on_finger_menu(Told::FingerMenu),
    );
    surface.take(&down(10.0, 12.0));
    assert_eq!(surface.wait(LONG_PRESS), [Told::FingerMenu(10.0, 12.0)]);
    surface.take(&UP);
    let mut surface = Surface::new(
        empty()
            .on_press(Told::Pressed(1))
            .on_secondary_press(Told::Menu)
            .on_touch_long_press(Told::Held),
    );
    surface.take(&down(10.0, 12.0));
    assert_eq!(surface.wait(LONG_PRESS), [Told::Held]);
}

#[test]
fn a_touchpad_pinch_zooms_by_a_step_each_quarter_farther_or_nearer() {
    let mut surface = Surface::new(empty().on_zoom(Told::Zoomed));
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 10.0,
        y: 10.0,
    });
    assert_eq!(surface.take(&Input::Pinched { scale: 1.2 }), []);
    assert_eq!(
        surface.take(&Input::Pinched { scale: 1.3 }),
        [Told::Zoomed(1.0)]
    );
    assert_eq!(
        surface.take(&Input::Pinched { scale: 2.0 }),
        [Told::Zoomed(2.0)]
    );
    assert_eq!(
        surface.take(&Input::Pinched { scale: 1.0 }),
        [Told::Zoomed(-3.0)]
    );
    surface.take(&Input::PinchEnded);
    assert_eq!(
        surface.take(&Input::Pinched { scale: 0.7 }),
        [Told::Zoomed(-1.0)]
    );
}

#[test]
fn a_view_following_pinches_hears_a_touchpad_pinch_as_it_moves_and_ends() {
    let mut surface = Surface::new(
        empty()
            .on_zoom(Told::Zoomed)
            .on_pinch(Told::Pinched)
            .min_size(100.0, 100.0),
    );
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 10.0,
        y: 20.0,
    });
    let pinch = |phase, scale| {
        Told::Pinched(Pinch {
            phase,
            scale,
            x: 10.0,
            y: 20.0,
        })
    };
    assert_eq!(
        surface.take(&Input::Pinched { scale: 1.1 }),
        [pinch(Phase::Down, 1.1)],
        "no step of zoom"
    );
    assert_eq!(
        surface.take(&Input::Pinched { scale: 1.6 }),
        [pinch(Phase::Moved, 1.6)]
    );
    assert_eq!(surface.take(&Input::PinchEnded), [pinch(Phase::Up, 1.6)]);
    assert_eq!(
        surface.take(&Input::Pinched { scale: 0.9 }),
        [pinch(Phase::Down, 0.9)],
        "a new pinch"
    );
}

#[test]
fn two_fingers_pinching_a_view_following_pinches_tell_their_middle() {
    let mut surface = Surface::new(
        empty()
            .on_press(Told::Pressed(1))
            .on_pinch(Told::Pinched)
            .min_size(200.0, 100.0),
    );
    let second = Finger::Touch(4);
    surface.take(&down(40.0, 50.0));
    surface.take(&Input::Down {
        by: second,
        x: 60.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    let moved = surface.take(&Input::Moved {
        by: second,
        x: 80.0,
        y: 50.0,
    });
    assert_eq!(
        moved,
        [Told::Pinched(Pinch {
            phase: Phase::Down,
            scale: 2.0,
            x: 60.0,
            y: 50.0,
        })]
    );
    assert_eq!(
        surface.take(&UP),
        [Told::Pinched(Pinch {
            phase: Phase::Up,
            scale: 2.0,
            x: 60.0,
            y: 50.0,
        })],
        "the pinch ends as a finger lifts, pressing nothing"
    );
}

#[test]
fn a_view_taking_scrolls_hears_a_touchpad_by_pixels_and_keeps_ctrl_from_zooming() {
    let mut surface = Surface::new(
        empty()
            .on_zoom(Told::Zoomed)
            .on_wheel(Told::Turned)
            .on_scroll(Told::Scrolled)
            .min_size(100.0, 100.0),
    );
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 30.0,
        y: 40.0,
    });
    let control = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    assert_eq!(
        surface.take(&Input::Scroll {
            dx: 2.5,
            dy: -4.0,
            notches: false,
            keys: Modifiers::default(),
            source: ScrollSource::Wheel,
        }),
        [Told::Scrolled(ScrollDelta {
            dx: 2.5,
            dy: -4.0,
            notches: false,
            keys: Modifiers::default(),
            x: 30.0,
            y: 40.0,
            source: ScrollSource::Wheel,
        })],
        "less than a notch"
    );
    assert_eq!(
        surface.take(&Input::Scroll {
            dx: 0.0,
            dy: 1.0,
            notches: true,
            keys: control,
            source: ScrollSource::Wheel,
        }),
        [Told::Scrolled(ScrollDelta {
            dx: 0.0,
            dy: 1.0,
            notches: true,
            keys: control,
            x: 30.0,
            y: 40.0,
            source: ScrollSource::Wheel,
        })]
    );
}

#[test]
fn two_fingers_pinching_zoom_and_press_nothing() {
    let mut surface = Surface::new(
        empty()
            .on_press(Told::Pressed(1))
            .on_zoom(Told::Zoomed)
            .min_size(200.0, 100.0),
    );
    let second = Finger::Touch(4);
    surface.take(&down(40.0, 50.0));
    surface.take(&Input::Down {
        by: second,
        x: 60.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    assert_eq!(
        surface.take(&Input::Moved {
            by: second,
            x: 70.0,
            y: 50.0,
        }),
        [Told::Zoomed(1.0)],
        "half as far apart again"
    );
    assert_eq!(surface.take(&Input::Up { by: second }), []);
    assert_eq!(surface.take(&UP), [], "the first finger presses nothing");
    surface.take(&down(40.0, 50.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
}

#[test]
fn a_finger_moving_away_is_not_held_long() {
    let mut surface = Surface::new(empty().on_press(Told::Pressed(1)).on_long_press(Told::Held));
    surface.take(&down(10.0, 10.0));
    surface.take(&moved(30.0, 10.0));
    assert_eq!(surface.wait(LONG_PRESS), []);
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
}

#[test]
fn a_view_tells_its_tap_only_let_go_near_where_it_was_pressed() {
    let tapped = || Surface::new(empty().on_tap(Told::Pressed(1)));
    let mut surface = tapped();
    surface.take(&down(10.0, 10.0));
    surface.take(&moved(14.0, 12.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    let mut surface = tapped();
    surface.take(&down(10.0, 10.0));
    surface.take(&moved(10.0, 80.0));
    assert_eq!(surface.take(&UP), [], "a drag let go over it");
}

#[test]
fn a_finger_pressing_a_view_tells_its_finger_press_and_the_pointer_its_press() {
    let mut surface = Surface::new(
        empty()
            .on_press(Told::Pressed(1))
            .on_touch_press(Told::Pressed(2)),
    );
    surface.take(&down(10.0, 10.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(2)]);
    let by = Finger::Pointer;
    surface.take(&Input::Down {
        by,
        x: 10.0,
        y: 10.0,
        keys: Modifiers::default(),
    });
    assert_eq!(surface.take(&Input::Up { by }), [Told::Pressed(1)]);
}

fn after_a_tap(second: impl FnOnce(&mut Surface) -> Vec<Told>) -> Vec<Told> {
    let mut surface = Surface::new(empty().on_double_tap(Told::Pressed(1)));
    surface.take(&down(10.0, 10.0));
    assert_eq!(surface.take(&UP), []);
    second(&mut surface)
}

#[test]
fn a_second_tap_soon_and_close_by_is_a_double_tap() {
    let tapped = after_a_tap(|surface| {
        surface.now += std::time::Duration::from_millis(300);
        surface.take(&down(40.0, 30.0));
        let told = surface.take(&UP);
        surface.take(&down(40.0, 30.0));
        assert_eq!(surface.take(&UP), [], "a third tap made another");
        told
    });
    assert_eq!(tapped, [Told::Pressed(1)]);
}

#[test]
fn a_second_tap_late_far_held_or_moved_is_no_double_tap() {
    let late = after_a_tap(|surface| {
        surface.now += std::time::Duration::from_millis(500);
        surface.take(&down(10.0, 10.0));
        surface.take(&UP)
    });
    assert_eq!(late, []);
    let far = after_a_tap(|surface| {
        surface.take(&down(90.0, 10.0));
        surface.take(&UP)
    });
    assert_eq!(far, []);
    let held = after_a_tap(|surface| {
        surface.take(&down(10.0, 10.0));
        surface.now += LONG_PRESS;
        surface.take(&UP)
    });
    assert_eq!(held, []);
    let moved_on = after_a_tap(|surface| {
        surface.take(&down(10.0, 10.0));
        surface.take(&moved(30.0, 10.0));
        surface.take(&UP)
    });
    assert_eq!(moved_on, []);
}

#[test]
fn two_fingers_together_or_the_pointer_make_no_double_tap() {
    let mut surface = Surface::new(empty().on_double_tap(Told::Pressed(1)));
    let other = Finger::Touch(4);
    surface.take(&down(10.0, 10.0));
    surface.take(&Input::Down {
        by: other,
        x: 20.0,
        y: 10.0,
        keys: Modifiers::default(),
    });
    surface.take(&UP);
    assert_eq!(surface.take(&Input::Up { by: other }), []);
    let mut surface = Surface::new(empty().on_double_tap(Told::Pressed(1)));
    for _ in 0..2 {
        surface.take(&down_pointer(10.0, 10.0));
        assert_eq!(
            surface.take(&Input::Up {
                by: Finger::Pointer
            }),
            []
        );
    }
}

#[test]
fn a_raised_cell_drawn_past_its_room_takes_presses_over_the_cell_below() {
    // Each cell twice as tall as its room, over the cell under it.
    let pressed_at = |raised: Option<usize>| {
        let grid = lazy_grid(2, 4, (40.0, 40.0), |at| {
            crate::column![
                empty()
                    .min_size(40.0, 80.0)
                    .on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
            ]
            .visible_height(40.0)
            .input_overflow()
        })
        .raise(raised);
        let mut surface = Surface::new(grid.into());
        surface.take(&down_pointer(20.0, 60.0));
        surface.take(&Input::Up {
            by: Finger::Pointer,
        })
    };
    assert_eq!(
        pressed_at(None),
        [Told::Pressed(2)],
        "the later cell over it"
    );
    assert_eq!(pressed_at(Some(0)), [Told::Pressed(0)]);
}

#[test]
fn a_view_dragged_far_enough_is_dragged_and_not_pressed() {
    let mut surface = Surface::new(empty().on_press(Told::Pressed(1)).on_drag(Told::Dragged));
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    surface.take(&Input::Down {
        by: FINGER,
        x: 10.0,
        y: 10.0,
        keys: shift,
    });
    assert_eq!(surface.take(&moved(14.0, 10.0)), []);
    let drag = |phase, dx, dy| {
        Told::Dragged(Drag {
            finger: FINGER,
            phase,
            dx,
            dy,
            x: 10.0 + dx,
            y: 10.0 + dy,
            vx: 0.0,
            vy: 0.0,
            keys: shift,
        })
    };
    assert_eq!(
        surface.take(&moved(30.0, 10.0)),
        [drag(DragPhase::Began, 20.0, 0.0)]
    );
    assert_eq!(
        surface.take(&moved(30.0, 40.0)),
        [drag(DragPhase::Moved, 20.0, 30.0)]
    );
    assert_eq!(surface.take(&UP), [drag(DragPhase::Ended, 20.0, 30.0)]);
}

#[test]
fn a_view_taking_presses_drawn_over_one_reading_fingers_takes_them() {
    let read = empty().on_touch(|touch| Some(Told::Touched(touch)));
    let mut surface = Surface::new(
        crate::overlay![
            crate::overlay![read].on_press(Told::Pressed(2)),
            empty()
                .min_size(50.0, 50.0)
                .align(Align::Start, Align::Start)
                .on_press(Told::Pressed(1)),
        ]
        .into(),
    );
    surface.take(&down(10.0, 10.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    let touched = surface.take(&down(80.0, 80.0));
    assert!(
        matches!(
            touched[..],
            [Told::Touched(Touch {
                phase: Phase::Down,
                ..
            })]
        ),
        "{touched:?}"
    );
}

#[test]
fn a_view_reading_fingers_takes_them_ahead_of_what_is_in_it() {
    let read = crate::overlay![empty().min_size(50.0, 50.0).on_press(Told::Pressed(1))]
        .min_size(100.0, 100.0)
        .offset(50.0, 0.0)
        .on_touch(|touch| Some(Told::Touched(touch)));
    let mut surface = Surface::new(crate::row![read, empty()].into());
    let touch = |phase, x, y| {
        Told::Touched(Touch {
            finger: FINGER,
            phase,
            x,
            y,
            from_x: 10.0,
            from_y: 20.0,
            width: 100.0,
            height: 100.0,
            set_from: None,
            modifiers: Modifiers::default(),
            clicks: 1,
        })
    };
    assert_eq!(surface.take(&down(20.0, 20.0)), []);
    surface.take(&Input::Cancelled);
    assert_eq!(
        surface.take(&down(60.0, 20.0)),
        [touch(Phase::Down, 10.0, 20.0)]
    );
    assert_eq!(
        surface.take(&moved(190.0, 120.0)),
        [touch(Phase::Moved, 140.0, 120.0)]
    );
    assert_eq!(surface.take(&UP), [touch(Phase::Up, 140.0, 120.0)]);
    surface.take(&down(60.0, 20.0));
    assert_eq!(
        surface.take(&Input::Cancelled),
        [touch(Phase::Canceled, 10.0, 20.0)]
    );
}

#[test]
fn entry_inside_window_handle_keeps_pointer_clicks_drags_and_secondary_from_window() {
    use super::super::{WindowAsk, secondary};
    use crate::view::{WindowControl, entry};

    let bar = crate::row![
        entry("hello world").min_size(80.0, 40.0),
        entry("menu field")
            .min_size(60.0, 40.0)
            .on_secondary_press(Told::Menu),
        empty().min_size(60.0, 40.0),
    ]
    .min_size(200.0, 40.0)
    .window_handle()
    .into();
    let mut surface = Surface::new(bar);

    // Double-click on entry must not maximize the window.
    for _ in 0..2 {
        surface.take(&down_pointer(20.0, 20.0));
        surface.take(&Input::Up {
            by: Finger::Pointer,
        });
    }
    assert_eq!(
        surface.fingers.asks,
        [],
        "double-click on entry must not trigger WindowControl::Maximize"
    );

    // Dragging past NEAR across entry must not start a window move.
    surface.take(&down_pointer(15.0, 20.0));
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 65.0,
        y: 20.0,
    });
    surface.take(&Input::Up {
        by: Finger::Pointer,
    });
    assert_eq!(
        surface.fingers.asks,
        [],
        "pointer drag on entry must not trigger WindowAsk::Move"
    );

    // Secondary click on plain entry must not open the window menu.
    surface
        .fingers
        .secondary_on_window(&surface.root, (20.0, 20.0));
    assert_eq!(
        surface.fingers.asks,
        [],
        "secondary click on entry must not trigger WindowAsk::Menu"
    );

    // Explicit secondary handler on an entry still fires without opening the window menu.
    assert!(matches!(
        secondary(&surface.root, 100.0, 20.0),
        Some(super::super::Secondary::Tell(Told::Menu(100.0, 20.0)))
    ));
    surface
        .fingers
        .secondary_on_window(&surface.root, (100.0, 20.0));
    assert_eq!(surface.fingers.asks, []);

    // Adjacent empty toolbar space still maximizes, moves, and opens the window menu.
    for _ in 0..2 {
        surface.take(&down_pointer(170.0, 20.0));
        surface.take(&Input::Up {
            by: Finger::Pointer,
        });
    }
    assert_eq!(
        std::mem::take(&mut surface.fingers.asks),
        [WindowAsk::Control(WindowControl::Maximize)]
    );

    surface.take(&down_pointer(170.0, 20.0));
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 195.0,
        y: 20.0,
    });
    surface.take(&Input::Up {
        by: Finger::Pointer,
    });
    assert_eq!(std::mem::take(&mut surface.fingers.asks), [WindowAsk::Move]);

    surface
        .fingers
        .secondary_on_window(&surface.root, (170.0, 20.0));
    assert_eq!(
        std::mem::take(&mut surface.fingers.asks),
        [WindowAsk::Menu(170.0, 20.0)]
    );
}

#[test]
fn selectable_label_inside_window_handle_keeps_pointer_and_links_working() {
    use super::super::WindowAsk;
    use crate::{
        tree::Shown,
        view::{WindowControl, label},
    };

    let address = 5..24;
    let bar = crate::row![
        label("Read https://example.org")
            .selectable()
            .links(vec![address], |link| Told::Pressed(10 + link as u8))
            .min_size(140.0, 40.0),
        empty().min_size(60.0, 40.0),
    ]
    .min_size(200.0, 40.0)
    .window_handle()
    .into();
    let mut surface = Surface::new(bar);
    let (word, link) = {
        let node = &surface.root.children[0];
        let Shown::Label(text) = &node.shown else {
            unreachable!("selectable label");
        };
        let (ox, oy) = text
            .origin(node.place.width, node.place.height, node.layout.align[0])
            .expect("label origin");
        let spots = &text.shown().expect("laid out text").spots;
        let mid = |spot: &meridian_text::Spot| {
            (
                node.place.x + ox + spot.left.midpoint(spot.right),
                node.place.y + oy + spot.top.midpoint(spot.bottom),
            )
        };
        (mid(&spots[1]), mid(&spots[10]))
    };

    // Clicking the link still activates it without emitting WindowAsk.
    surface.take(&down_pointer(link.0, link.1));
    assert_eq!(
        surface.take(&Input::Up {
            by: Finger::Pointer
        }),
        [Told::Pressed(10)]
    );
    assert_eq!(surface.fingers.asks, []);

    // Double-click on non-link selectable text must not maximize the window.
    for _ in 0..2 {
        surface.take(&down_pointer(word.0, word.1));
        surface.take(&Input::Up {
            by: Finger::Pointer,
        });
    }
    assert_eq!(
        surface.fingers.asks,
        [],
        "double-click on selectable label must not trigger WindowControl::Maximize"
    );

    // Dragging across selectable text must not start a window move.
    surface.take(&down_pointer(word.0, word.1));
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: word.0 + 40.0,
        y: word.1,
    });
    surface.take(&Input::Up {
        by: Finger::Pointer,
    });
    assert_eq!(
        surface.fingers.asks,
        [],
        "pointer drag on selectable label must not trigger WindowAsk::Move"
    );

    // Secondary click on selectable text must not open the window menu.
    surface
        .fingers
        .secondary_on_window(&surface.root, (word.0, word.1));
    assert_eq!(
        surface.fingers.asks,
        [],
        "secondary click on selectable label must not trigger WindowAsk::Menu"
    );

    // Empty window-handle area next to the selectable label still maximizes.
    for _ in 0..2 {
        surface.take(&down_pointer(180.0, 20.0));
        surface.take(&Input::Up {
            by: Finger::Pointer,
        });
    }
    assert_eq!(
        surface.fingers.asks,
        [WindowAsk::Control(WindowControl::Maximize)]
    );
}
