use meridian_motion::SPRING_LOADING;

use super::{FINGER, Surface, Told, UP, clicked, down, down_pointer, list, moved, offset};
use crate::{
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    seat::Input,
    tree::{Node, Shown},
    view::{
        Align, Axis, Carry, Cursor, DragData, DropAction, DropPhase, Fellow, Finger, Modifiers,
        Phase, Placed, ScrollSource, Touch, carousel, empty, label, lazy_grid, row, scroll,
    },
};

#[test]
fn what_is_inert_lets_a_press_through_to_what_is_under_it() {
    let mut surface = Surface::new(
        crate::overlay![
            empty().min_size(100.0, 100.0).on_press(Told::Pressed(1)),
            empty()
                .min_size(100.0, 100.0)
                .on_press(Told::Pressed(2))
                .inert(),
        ]
        .into(),
    );
    assert_eq!(clicked(&mut surface, 50.0, 50.0), [Told::Pressed(1)]);
}

#[test]
fn pages_with_no_other_to_turn_to_leave_a_click_that_slips_to_what_it_is_on() {
    let mut surface = Surface::new(
        carousel(
            Axis::Across,
            [empty().min_size(100.0, 100.0).on_press(Told::Pressed(1))],
        )
        .into(),
    );
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 20.0,
        y: 50.0,
    });
    surface.take(&Input::Down {
        by: Finger::Pointer,
        x: 20.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 60.0,
        y: 50.0,
    });
    let told = surface.take(&Input::Up {
        by: Finger::Pointer,
    });
    assert_eq!(told, [Told::Pressed(1)]);
}

#[test]
fn the_pointer_looks_as_the_view_under_it_says_and_keeps_that_while_held() {
    let mut surface = Surface::new(
        crate::row![
            empty().min_size(50.0, 100.0).cursor(Cursor::Crosshair),
            empty()
                .min_size(50.0, 100.0)
                .cursor(Cursor::Move)
                .on_drag(Told::Dragged),
            empty().min_size(50.0, 100.0),
        ]
        .cursor(Cursor::Pointer)
        .into(),
    );
    let pointer = |x| Input::Moved {
        by: Finger::Pointer,
        x,
        y: 50.0,
    };
    assert_eq!(surface.fingers.cursor(&surface.root), None);
    let at = |surface: &mut Surface, x| {
        surface.take(&pointer(x));
        surface.fingers.cursor(&surface.root)
    };
    assert_eq!(at(&mut surface, 10.0), Some(Cursor::Crosshair));
    assert_eq!(at(&mut surface, 60.0), Some(Cursor::Move));
    // Saying nothing, as the row it is in says.
    assert_eq!(at(&mut surface, 120.0), Some(Cursor::Pointer));
    at(&mut surface, 60.0);
    surface.take(&Input::Down {
        by: Finger::Pointer,
        x: 60.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    assert_eq!(
        at(&mut surface, 10.0),
        Some(Cursor::Move),
        "as where it was pressed"
    );
}

#[test]
fn a_press_on_a_solid_view_goes_to_nothing_drawn_under_it() {
    let mut surface = Surface::new(
        crate::overlay![
            empty().expand().on_press(Told::Pressed(1)),
            crate::overlay![
                empty()
                    .min_size(20.0, 20.0)
                    .on_press(Told::Pressed(2))
                    .align(Align::Start, Align::Start)
            ]
            .min_size(100.0, 100.0)
            .input_region()
            .align(Align::Start, Align::Start),
        ]
        .into(),
    );
    surface.take(&down(10.0, 10.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(2)], "what is in it");
    surface.take(&down(50.0, 50.0));
    assert_eq!(surface.take(&UP), [], "what is under it");
    surface.take(&down(150.0, 50.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)], "beside it");
}

#[test]
fn a_spilling_solid_sibling_does_not_block_presses_outside_its_bounds() {
    let mut surface = Surface::new(
        crate::row![
            empty().min_size(40.0, 34.0).on_press(Told::Pressed(1)),
            empty()
                .min_size(20.0, 34.0)
                .on_press(Told::Pressed(2))
                .input_overflow()
                .input_region(),
        ]
        .spacing(8.0)
        .align(Align::Start, Align::Start)
        .into(),
    );
    surface.take(&down(20.0, 17.0));
    assert_eq!(
        surface.take(&UP),
        [Told::Pressed(1)],
        "sibling before spilling solid view must stay pressable"
    );
    surface.take(&down(58.0, 17.0));
    assert_eq!(
        surface.take(&UP),
        [Told::Pressed(2)],
        "spilling solid view itself still takes presses"
    );
}

#[test]
fn a_press_on_a_link_tells_the_link_rather_than_the_press_around_it() {
    let address = 5..24;
    let mut surface = Surface::new(
        crate::overlay![
            label("Read https://example.org")
                .links(vec![address], |link| Told::Pressed(10 + link as u8))
                .align(Align::Start, Align::Start)
        ]
        .on_press(Told::Pressed(1))
        .into(),
    );
    let Shown::Label(text) = &surface.root.children[0].shown else {
        unreachable!("a label");
    };
    let spots = &text.shown().expect("its text set").spots;
    let middle = |spot: &meridian_text::Spot| {
        (
            spot.left.midpoint(spot.right),
            spot.top.midpoint(spot.bottom),
        )
    };
    let (word, link) = (middle(&spots[1]), middle(&spots[10]));
    surface.take(&down(word.0, word.1));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    surface.take(&down(link.0, link.1));
    assert_eq!(surface.take(&UP), [Told::Pressed(10)]);
    // Past the end of its text, the label is what it is in.
    surface.take(&down(190.0, link.1));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
}

#[test]
fn a_view_taking_the_wheel_is_told_whole_notches_a_touchpad_s_counted_as_far() {
    let mut surface = Surface::new(
        crate::row![
            empty().min_size(100.0, 100.0).on_wheel(Told::Turned),
            scroll(Axis::Down, empty().min_size(100.0, 400.0)),
        ]
        .into(),
    );
    let pointer = |x| Input::Moved {
        by: Finger::Pointer,
        x,
        y: 50.0,
    };
    let scrolled = |dy, notches| Input::Scroll {
        dx: 0.0,
        dy,
        notches,
        keys: Modifiers::default(),
        source: ScrollSource::Wheel,
    };
    surface.take(&pointer(50.0));
    assert_eq!(
        surface.take(&scrolled(-1.0, true)),
        [Told::Turned(0.0, -1.0)]
    );
    assert_eq!(surface.take(&scrolled(10.0, false)), []);
    assert_eq!(
        surface.take(&scrolled(25.0, false)),
        [Told::Turned(0.0, 2.0)]
    );
    // A scroll view beside it scrolls as it would anyway.
    surface.take(&pointer(150.0));
    assert_eq!(surface.take(&scrolled(1.0, true)), []);
}

#[test]
fn the_wheel_with_shift_held_scrolls_what_scrolls_across() {
    let column = || scroll(Axis::Down, empty().min_size(100.0, 400.0)).min_size(100.0, 0.0);
    let mut surface =
        Surface::new(scroll(Axis::Across, crate::row![column(), column(), column()]).into());
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 50.0,
    });
    let wheel = |shift| Input::Scroll {
        dx: 0.0,
        dy: 1.0,
        notches: true,
        keys: Modifiers {
            shift,
            ..Modifiers::default()
        },
        source: ScrollSource::Wheel,
    };
    let offset = |node: &Node<Told>| match &node.shown {
        crate::tree::Shown::Scroll(scrolled) => scrolled.offset,
        _ => unreachable!("a scroll view"),
    };
    let offsets = |surface: &Surface| {
        let strip = &surface.root;
        (offset(strip), offset(&strip.children[0].children[0]))
    };
    surface.take(&wheel(false));
    let (across, down) = offsets(&surface);
    assert!(across == 0.0 && down > 0.0, "{across} {down}");
    surface.take(&wheel(true));
    let (across, moved) = offsets(&surface);
    assert!(
        across > 0.0 && (moved - down).abs() < f32::EPSILON,
        "{across} {moved}"
    );
}

#[test]
fn vertical_wheel_over_nested_horizontal_scroll_moves_enclosing_vertical_scroll() {
    let rail = scroll(Axis::Across, empty().min_size(400.0, 120.0)).min_size(0.0, 120.0);
    let mut surface = Surface::new(
        scroll(
            Axis::Down,
            crate::column![rail, empty().min_size(100.0, 400.0)],
        )
        .into(),
    );
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 40.0,
    });
    let event = |dx, dy, notches, shift| Input::Scroll {
        dx,
        dy,
        notches,
        keys: Modifiers {
            shift,
            ..Modifiers::default()
        },
        source: ScrollSource::Wheel,
    };
    let read_offset = |node: &Node<Told>| match &node.shown {
        Shown::Scroll(scrolled) => scrolled.offset,
        _ => unreachable!("a scroll view"),
    };
    let offsets = |surface: &Surface| {
        let page = &surface.root;
        (
            read_offset(page),
            read_offset(&page.children[0].children[0]),
        )
    };

    surface.take(&event(0.0, 1.0, true, false));
    let (down, across) = offsets(&surface);
    assert!(
        down > 0.0 && across == 0.0,
        "vertical notch: {down} {across}"
    );

    surface.take(&event(2.0, 20.0, false, false));
    let (down_more, across) = offsets(&surface);
    assert!(
        down_more > down && across == 0.0,
        "mostly vertical swipe: {down_more} {across}"
    );

    surface.take(&event(0.0, 1.0, true, true));
    let (down_held, across) = offsets(&surface);
    assert!(
        (down_held - down_more).abs() < f32::EPSILON && across > 0.0,
        "shift wheel: {down_held} {across}"
    );

    surface.take(&event(20.0, 2.0, false, false));
    let (down_final, across_more) = offsets(&surface);
    assert!(
        (down_final - down_more).abs() < f32::EPSILON && across_more > across,
        "mostly horizontal swipe: {down_final} {across_more}"
    );

    let mut standalone = Surface::new(scroll(Axis::Across, empty().min_size(400.0, 80.0)).into());
    standalone.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 40.0,
    });
    standalone.take(&event(0.0, 1.0, true, false));
    assert!(read_offset(&standalone.root) > 0.0);

    let mut overlaid = Surface::new(
        crate::overlay![
            scroll(Axis::Down, empty().min_size(100.0, 400.0)),
            scroll(Axis::Across, empty().min_size(400.0, 80.0)).input_region(),
        ]
        .into(),
    );
    overlaid.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 40.0,
    });
    overlaid.take(&event(0.0, 1.0, true, false));
    assert!(read_offset(&overlaid.root.children[0]).abs() < f32::EPSILON);
    assert!(read_offset(&overlaid.root.children[1]) > 0.0);
}

#[test]
fn the_wheel_with_ctrl_held_zooms_a_view_taking_it_in_place_of_scrolling() {
    let mut surface = Surface::new(
        scroll(Axis::Down, empty().min_size(100.0, 400.0))
            .on_zoom(Told::Zoomed)
            .into(),
    );
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 50.0,
    });
    let wheel = |dy, control| Input::Scroll {
        dx: 0.0,
        dy,
        notches: true,
        keys: Modifiers {
            control,
            ..Modifiers::default()
        },
        source: ScrollSource::Wheel,
    };
    let offset = |surface: &Surface| match &surface.root.shown {
        crate::tree::Shown::Scroll(scrolled) => scrolled.offset,
        _ => unreachable!("a scroll view"),
    };
    assert_eq!(surface.take(&wheel(-1.0, true)), [Told::Zoomed(1.0)]);
    assert_eq!(surface.take(&wheel(2.0, true)), [Told::Zoomed(-2.0)]);
    assert!(offset(&surface) < 1.0, "not scrolled");
    assert_eq!(surface.take(&wheel(1.0, false)), []);
    assert!(offset(&surface) > 0.0, "scrolled without Ctrl");
}

#[test]
fn a_view_drawn_scaled_is_pressed_where_it_is_drawn_and_touched_in_its_own_size() {
    let mut surface = Surface::new(
        crate::overlay![
            empty().on_press(Told::Pressed(1)),
            empty()
                .min_size(100.0, 100.0)
                .align(Align::End, Align::Start)
                .scale(0.5)
                .on_touch(|touch| Some(Told::Touched(touch))),
        ]
        .into(),
    );
    // Half as large about its middle, it leaves the room around it to
    // what is under it.
    surface.take(&down(110.0, 10.0));
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    let touched = surface.take(&down(170.0, 70.0));
    assert_eq!(
        touched,
        [Told::Touched(Touch {
            finger: FINGER,
            phase: Phase::Down,
            x: 90.0,
            y: 90.0,
            from_x: 90.0,
            from_y: 90.0,
            width: 100.0,
            height: 100.0,
            set_from: None,
            modifiers: Modifiers::default(),
            clicks: 1,
        })]
    );
}

#[test]
fn a_view_following_the_pointer_is_told_where_it_is_until_it_leaves() {
    let pointer = |x, y| Input::Moved {
        by: Finger::Pointer,
        x,
        y,
    };
    let mut surface = Surface::new(
        crate::row![
            empty().min_size(50.0, 100.0),
            empty().min_size(50.0, 100.0).on_pointer(Told::Pointed),
        ]
        .into(),
    );
    assert_eq!(surface.take(&pointer(20.0, 10.0)), []);
    assert_eq!(
        surface.take(&pointer(70.0, 10.0)),
        [Told::Pointed(Some((70.0, 10.0)))]
    );
    surface.fingers.mark(&mut surface.root);
    assert_eq!(surface.take(&pointer(20.0, 10.0)), [Told::Pointed(None)]);
    surface.fingers.mark(&mut surface.root);
    assert_eq!(surface.take(&pointer(30.0, 10.0)), []);
    surface.take(&pointer(80.0, 50.0));
    surface.fingers.mark(&mut surface.root);
    assert_eq!(surface.take(&Input::Left), [Told::Pointed(None)]);
}

#[test]
fn a_finger_moving_on_a_list_scrolls_it_and_presses_nothing() {
    let mut surface = Surface::new(list());
    surface.take(&down(50.0, 50.0));
    surface.take(&moved(50.0, 40.0));
    assert_eq!(offset(&surface), (0.0, false));
    surface.take(&moved(50.0, 20.0));
    assert_eq!(offset(&surface), (20.0, false));
    assert_eq!(surface.take(&UP), []);
    assert_eq!(offset(&surface), (20.0, false));
    assert_eq!(surface.take(&down(50.0, 50.0)), []);
    assert_eq!(surface.take(&UP), [Told::Pressed(3)]);
}

#[test]
fn a_list_pulled_down_past_its_top_tells_so_once_a_drag() {
    let rows = lazy_grid(1, 100, (200.0, 20.0), |_| empty());
    let list = scroll(Axis::Down, rows).on_pulled(40.0, Told::Pulled);
    let mut surface = Surface::new(list.into());
    let pull = |surface: &mut Surface, to: f32| surface.take(&moved(50.0, to));
    surface.take(&down(50.0, 20.0));
    // The drag takes the list here, and goes on 30 past its top.
    assert_eq!(pull(&mut surface, 50.0), []);
    assert_eq!(pull(&mut surface, 80.0), []);
    assert_eq!(pull(&mut surface, 100.0), [Told::Pulled]);
    assert_eq!(pull(&mut surface, 120.0), []);
    assert_eq!(offset(&surface), (0.0, false));
    surface.take(&UP);
    surface.take(&down(50.0, 20.0));
    pull(&mut surface, 50.0);
    assert_eq!(pull(&mut surface, 100.0), [Told::Pulled]);
}

#[test]
fn a_press_goes_to_what_is_drawn_under_it_in_content_starting_down_a_scroll_view() {
    let rows = crate::column![
        empty().min_size(200.0, 40.0).on_press(Told::Pressed(1)),
        empty().min_size(200.0, 40.0).on_press(Told::Pressed(2)),
        empty().min_size(200.0, 400.0),
    ]
    .margin(crate::view::Insets {
        top: 30.0,
        ..crate::view::Insets::default()
    });
    let mut surface = Surface::new(scroll(Axis::Down, rows).into());
    let pressed = |surface: &mut Surface, y| {
        surface.take(&down_pointer(50.0, y));
        surface.take(&Input::Up {
            by: Finger::Pointer,
        })
    };
    // The first row is drawn from 30 down, the second from 70.
    assert_eq!(pressed(&mut surface, 15.0), []);
    assert_eq!(pressed(&mut surface, 90.0), [Told::Pressed(2)]);
}

#[test]
fn a_finger_beside_the_tiles_turns_the_pages_on_a_card_holding_presses() {
    let tile = || empty().min_size(100.0, 40.0).on_press(Told::Pressed(1));
    let mut surface = Surface::new(
        crate::overlay![carousel(
            Axis::Across,
            [
                crate::column![tile(), empty().min_size(100.0, 60.0)],
                crate::column![tile(), empty().min_size(100.0, 60.0)],
            ],
        )]
        .absorbs_presses()
        .into(),
    );
    surface.take(&down(150.0, 80.0));
    surface.take(&moved(130.0, 80.0));
    surface.take(&moved(60.0, 80.0));
    let (offset, _) = match &surface.root.children[0].shown {
        Shown::Scroll(scrolled) => (scrolled.offset, scrolled.glide.is_some()),
        _ => unreachable!("pages"),
    };
    assert!(offset > 50.0, "the pages at {offset}");
    assert_eq!(surface.take(&UP), []);
    // Nor does a press there do anything.
    surface.take(&down(150.0, 80.0));
    assert_eq!(surface.take(&UP), []);
}

#[test]
fn a_finger_across_a_tile_turns_the_pages_it_is_on() {
    let tile = || {
        crate::overlay![
            empty()
                .min_size(40.0, 40.0)
                .on_press(Told::Pressed(2))
                .tooltip("knob")
        ]
        .min_size(100.0, 100.0)
        .press_scale()
        .tooltip("tile")
        .on_press(Told::Pressed(1))
        .on_long_press(Told::Held)
        .on_secondary_press(|_, _| Told::Held)
    };
    let mut surface = Surface::new(
        carousel(
            Axis::Across,
            [crate::row![tile(), tile()], crate::row![tile(), tile()]],
        )
        .into(),
    );
    surface.take(&down(150.0, 50.0));
    surface.take(&moved(130.0, 50.0));
    surface.take(&moved(60.0, 50.0));
    let (offset, _) = offset(&surface);
    assert!(offset > 50.0, "the pages at {offset}");
    assert_eq!(surface.take(&UP), []);
}

#[test]
fn a_view_dragged_only_down_leaves_a_finger_going_across_to_its_row() {
    let mut surface = Surface::new(
        scroll(
            Axis::Across,
            row((0..10).map(|_| {
                empty()
                    .min_size(100.0, 100.0)
                    .on_drag_along(Axis::Down, Told::Dragged)
            })),
        )
        .into(),
    );
    surface.take(&down(150.0, 50.0));
    surface.take(&moved(130.0, 48.0));
    surface.take(&moved(80.0, 45.0));
    assert_eq!(offset(&surface), (50.0, false));
    surface.take(&UP);
    surface.take(&down(150.0, 50.0));
    let told = surface.take(&moved(145.0, 10.0));
    assert!(
        matches!(told.as_slice(), [Told::Dragged(drag)] if drag.dy < -30.0),
        "{told:?}"
    );
}

#[test]
fn the_pointer_dragging_on_a_list_scrolls_nothing() {
    let mut surface = Surface::new(list());
    let by = Finger::Pointer;
    surface.take(&Input::Down {
        by,
        x: 50.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    surface.take(&Input::Moved {
        by,
        x: 50.0,
        y: 10.0,
    });
    assert_eq!(offset(&surface), (0.0, false));
    assert_eq!(surface.take(&Input::Up { by }), []);
}

#[test]
fn a_list_let_go_of_moving_flies_on_and_a_finger_stops_it() {
    let mut surface = Surface::new(list());
    surface.take(&down(50.0, 90.0));
    surface.take(&moved(50.0, 80.0));
    surface.now += std::time::Duration::from_millis(50);
    surface.take(&moved(50.0, 30.0));
    surface.take(&UP);
    // 50 pixels in 50 ms, slowing by 4 a second: 250 pixels on.
    let (flown, gliding) = offset(&surface);
    assert!(gliding);
    assert!((flown - 300.0).abs() < 0.01, "{flown}");
    surface.now += std::time::Duration::from_millis(100);
    surface.take(&down(50.0, 50.0));
    let (stopped, gliding) = offset(&surface);
    assert!(!gliding);
    assert!(stopped > 50.0 && stopped < 300.0, "{stopped}");
}

#[test]
fn a_view_taking_a_drag_says_the_action_it_would_have_and_hears_the_one_chosen() {
    let taking = || {
        empty()
            .min_size(100.0, 100.0)
            .on_drop(|carry| Some(Told::Carried(carry.action)))
    };
    let mut surface =
        Surface::new(crate::row![taking().drop_action(DropAction::Ask), taking()].into());
    let mut carry = |x: f32, action: DropAction| {
        let mut told = Vec::new();
        let over = Carry {
            carried: DragData::Files,
            phase: DropPhase::Over,
            action,
            x,
            y: 50.0,
        };
        let taken = surface
            .fingers
            .carried(&surface.root, &over, surface.now, &mut told);
        (taken.taken.then_some(taken.prefers), told)
    };
    assert_eq!(
        carry(20.0, DropAction::Move),
        (
            Some(Some(DropAction::Ask)),
            vec![Told::Carried(DropAction::Move)]
        )
    );
    let (taken, told) = carry(150.0, DropAction::Copy);
    assert_eq!(taken, Some(None), "one that says nothing");
    assert!(told.contains(&Told::Carried(DropAction::Copy)), "{told:?}");
}

#[test]
fn the_view_taking_a_drag_is_marked_while_what_it_carries_is_over_it() {
    let mut surface = Surface::new(
        crate::row![
            empty().min_size(100.0, 100.0).on_drop(|_| Some(Told::Held)),
            empty().min_size(100.0, 100.0).on_drop(|_| None),
        ]
        .into(),
    );
    let mut carry = |x: f32, phase: DropPhase| {
        let over = Carry {
            carried: DragData::Files,
            phase,
            action: DropAction::Copy,
            x,
            y: 50.0,
        };
        surface
            .fingers
            .carried(&surface.root, &over, surface.now, &mut Vec::new());
        surface.fingers.mark(&mut surface.root);
        (surface.root.children.iter())
            .map(|child| child.touched.taking)
            .collect::<Vec<_>>()
    };
    assert_eq!(carry(20.0, DropPhase::Over), [true, false]);
    assert_eq!(
        carry(150.0, DropPhase::Over),
        [false, false],
        "one not taking it"
    );
    assert_eq!(carry(20.0, DropPhase::Over), [true, false]);
    assert_eq!(carry(20.0, DropPhase::Left), [false, false]);
}

#[test]
fn a_drag_off_a_cell_of_a_lazy_grid_is_told_the_other_cells_selected() {
    let cells = lazy_grid(4, 4, (50.0, 50.0), |at| {
        empty()
            .min_size(50.0, 50.0)
            .selected(at != 2)
            .draggable("carried", |_| empty())
    });
    let mut surface = Surface::new(scroll(Axis::Down, cells).into());
    let pointer = |x| Input::Moved {
        by: Finger::Pointer,
        x,
        y: 20.0,
    };
    surface.take(&Input::Down {
        by: Finger::Pointer,
        x: 60.0,
        y: 20.0,
        keys: Modifiers::default(),
    });
    let mut lifts = Vec::new();
    surface.fingers.take(
        &mut surface.root,
        &pointer(100.0),
        surface.now,
        surface.now,
        &mut Vec::new(),
        &mut lifts,
    );
    let lifting = &lifts[0].lifting;
    assert_eq!(lifting.cell, Some(1));
    assert_eq!(
        lifting.fellows,
        [
            Fellow {
                cell: 0,
                x: -50.0,
                y: 0.0
            },
            Fellow {
                cell: 3,
                x: 100.0,
                y: 0.0
            },
        ]
    );
}

#[test]
fn a_view_taking_a_drag_hears_where_it_is_on_its_surface() {
    let taking = || {
        empty()
            .min_size(80.0, 100.0)
            .on_drop(|carry| Some(Told::CarriedOver(carry.place)))
    };
    let mut surface = Surface::new(crate::row![taking(), taking()].spacing(20.0).into());
    let over = Carry {
        carried: DragData::Files,
        phase: DropPhase::Over,
        action: DropAction::Copy,
        x: 150.0,
        y: 50.0,
    };
    let mut told = Vec::new();
    surface
        .fingers
        .carried(&surface.root, &over, surface.now, &mut told);
    let place = Placed {
        x: 100.0,
        y: 0.0,
        width: 80.0,
        height: 100.0,
    };
    assert_eq!(told, [Told::CarriedOver(place)]);
}

#[test]
fn what_a_drag_carries_near_an_end_of_a_scroll_view_scrolls_it_on() {
    let strip = (0..10u8).map(|at| {
        empty()
            .min_size(100.0, 100.0)
            .on_drop(move |carry| (carry.phase == DropPhase::Over).then_some(Told::Pressed(at)))
    });
    let mut surface = Surface::new(scroll(Axis::Across, crate::row(strip)).into());
    let carry = |surface: &mut Surface, x: f32| {
        let mut told = Vec::new();
        let over = Carry {
            carried: DragData::Files,
            phase: DropPhase::Over,
            action: crate::DropAction::Copy,
            x,
            y: 50.0,
        };
        surface
            .fingers
            .carried(&surface.root, &over, surface.now, &mut told);
    };
    carry(&mut surface, 5.0);
    assert_eq!(surface.tick().1, None, "nothing before its start");
    carry(&mut surface, 190.0);
    surface.tick();
    let told = surface.wait(std::time::Duration::from_millis(500));
    // 20 into the edge's 30, at 15 a second each, for half a second.
    let (scrolled, _) = offset(&surface);
    assert!((scrolled - 150.0).abs() < 1.0, "{scrolled}");
    assert_eq!(
        told.last(),
        Some(&Told::Pressed(3)),
        "told the view now under it"
    );
    carry(&mut surface, 100.0);
    surface.tick();
    surface.wait(std::time::Duration::from_millis(500));
    assert!(
        (offset(&surface).0 - 150.0).abs() < 1.0,
        "away from the edge"
    );
}

#[test]
fn what_a_drag_carries_resting_on_a_spring_loaded_view_opens_it_once_each_time_it_comes() {
    let mut surface = Surface::new(
        crate::row![
            empty()
                .min_size(100.0, 100.0)
                .spring_loaded(|carried| (*carried == DragData::Files).then_some(Told::Held)),
            empty().min_size(100.0, 100.0),
        ]
        .into(),
    );
    let carry = |surface: &mut Surface, x: f32| {
        let mut told = Vec::new();
        let over = Carry {
            carried: DragData::Files,
            phase: DropPhase::Over,
            action: crate::DropAction::Copy,
            x,
            y: 50.0,
        };
        let taken = surface
            .fingers
            .carried(&surface.root, &over, surface.now, &mut told);
        assert!(!taken.taken && told.is_empty(), "it takes nothing");
    };
    carry(&mut surface, 20.0);
    let opens = surface.now + SPRING_LOADING;
    surface.now += SPRING_LOADING / 2;
    // Moving on it keeps the wait it started.
    carry(&mut surface, 80.0);
    assert_eq!(surface.tick(), (Vec::new(), Some(opens)));
    surface.now = opens;
    assert_eq!(surface.tick(), (vec![Told::Held], None));
    carry(&mut surface, 60.0);
    surface.now += SPRING_LOADING;
    assert_eq!(surface.tick(), (Vec::new(), None), "once");
    // Off it and back, it waits again.
    carry(&mut surface, 150.0);
    carry(&mut surface, 20.0);
    surface.now += SPRING_LOADING;
    assert_eq!(surface.tick().0, [Told::Held]);
}

#[test]
fn the_wheel_scrolls_by_notches_as_gtk_does() {
    let mut surface = Surface::new(list());
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 50.0,
    });
    surface.take(&Input::Scroll {
        dx: 0.0,
        dy: 1.0,
        notches: true,
        keys: Modifiers::default(),
        source: ScrollSource::Wheel,
    });
    let (scrolled, gliding) = offset(&surface);
    assert!(gliding);
    assert!(
        (scrolled - 100.0_f32.powf(2.0 / 3.0)).abs() < 0.01,
        "{scrolled}"
    );
    surface.take(&Input::Scroll {
        dx: 0.0,
        dy: -5.0,
        notches: false,
        keys: Modifiers::default(),
        source: ScrollSource::Wheel,
    });
    let (scrolled, gliding) = offset(&surface);
    assert!(!gliding);
    assert!((scrolled - (100.0_f32.powf(2.0 / 3.0) - 5.0)).abs() < 0.01);
}
