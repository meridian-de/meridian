use super::{
    super::{Secondary, secondary},
    FINGER, LONG_PRESS, Surface, Told, UP, down, moved, pointer_to,
};
use crate::{
    WidgetInput, WidgetLayout, WidgetLook,
    seat::Input,
    tree::Shown,
    view::{
        Axis, Cursor, CursorHandle, Drag, DragPhase, Finger, Modifiers, PointerButton,
        PointerEvent, ScrollSource, View, carousel, empty, scroll,
    },
};

fn three_pages() -> View<Told> {
    carousel(
        Axis::Across,
        (1..=3).map(|page| empty().on_press(Told::Pressed(page))),
    )
    .into()
}

fn rested(surface: &Surface) -> (f32, usize) {
    match &surface.root.shown {
        Shown::Scroll(scrolled) => (
            scrolled.offset,
            scrolled.paged.map_or(usize::MAX, |paged| paged.page),
        ),
        _ => unreachable!("pages"),
    }
}

#[test]
fn pages_are_each_as_wide_as_the_view() {
    let surface = Surface::new(three_pages());
    let pages = &surface.root.children[0];
    assert_eq!((pages.place.x, pages.place.width), (0.0, 600.0));
    let placed: Vec<(f32, f32)> = pages
        .children
        .iter()
        .map(|page| (page.place.x, page.place.width))
        .collect();
    assert_eq!(placed, [(0.0, 200.0), (200.0, 200.0), (400.0, 200.0)]);
}

#[test]
fn pages_let_go_of_rest_on_the_nearest_or_the_next_the_way_they_were_flung() {
    let mut surface = Surface::new(three_pages());
    surface.take(&down(150.0, 50.0));
    surface.take(&moved(130.0, 50.0));
    surface.take(&moved(90.0, 50.0));
    // From where they were taken, past the threshold.
    assert_eq!(rested(&surface), (40.0, 0));
    // Held still, and let go short of halfway, they come back.
    surface.now += std::time::Duration::from_millis(200);
    assert_eq!(surface.take(&UP), []);
    assert_eq!(rested(&surface), (0.0, 0));

    surface.take(&down(150.0, 50.0));
    surface.take(&moved(130.0, 50.0));
    surface.now += std::time::Duration::from_millis(50);
    surface.take(&moved(110.0, 50.0));
    surface.take(&UP);
    assert_eq!(rested(&surface), (200.0, 1), "flung on");

    // However far and fast, one page at a time.
    surface.take(&down(190.0, 50.0));
    surface.take(&moved(170.0, 50.0));
    surface.now += std::time::Duration::from_millis(10);
    surface.take(&moved(-200.0, 50.0));
    surface.take(&UP);
    assert_eq!(rested(&surface), (400.0, 2));
}

#[test]
fn the_pointer_drags_pages_and_presses_what_is_on_them_held_still() {
    let mut surface = Surface::new(three_pages());
    let by = Finger::Pointer;
    surface.take(&Input::Down {
        by,
        x: 150.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    surface.take(&Input::Moved {
        by,
        x: 140.0,
        y: 50.0,
    });
    surface.take(&Input::Moved {
        by,
        x: 20.0,
        y: 50.0,
    });
    assert_eq!(surface.take(&Input::Up { by }), []);
    assert_eq!(rested(&surface), (200.0, 1));
    surface.take(&Input::Down {
        by,
        x: 150.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    assert_eq!(surface.take(&Input::Up { by }), [Told::Pressed(2)]);
}

#[test]
fn the_wheel_turns_pages_a_notch_a_page_and_a_touchpad_as_a_finger() {
    let mut surface = Surface::new(three_pages());
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 50.0,
        y: 50.0,
    });
    let wheel = |dy| Input::Scroll {
        dx: 0.0,
        dy,
        notches: true,
        keys: Modifiers::default(),
        source: ScrollSource::Wheel,
    };
    surface.take(&wheel(1.0));
    assert_eq!(rested(&surface), (200.0, 1));
    surface.take(&wheel(0.5));
    assert_eq!(rested(&surface), (200.0, 1), "turned by half a notch");
    surface.take(&wheel(0.5));
    assert_eq!(rested(&surface), (400.0, 2));
    surface.take(&wheel(1.0));
    assert_eq!(rested(&surface), (400.0, 2), "past the last");

    // A touchpad takes them from where they turned to.
    surface.now += std::time::Duration::from_secs(2);
    surface.take(&Input::Scroll {
        dx: -120.0,
        dy: 0.0,
        notches: false,
        keys: Modifiers::default(),
        source: ScrollSource::Wheel,
    });
    assert_eq!(rested(&surface), (280.0, 2));
    surface.now += std::time::Duration::from_millis(200);
    surface.take(&Input::ScrollEnded);
    assert_eq!(rested(&surface), (200.0, 1));
}

#[test]
fn a_finger_turns_pages_from_what_they_carry_until_held_long_and_then_lifts_it() {
    let carried = || {
        empty().draggable("carried", |_| empty()).on_drag(|drag| {
            Told::Dragged(Drag {
                dx: 0.0,
                dy: 0.0,
                ..drag
            })
        })
    };
    let mut surface = Surface::new(carousel(Axis::Across, [carried(), carried()]).into());
    surface.take(&down(150.0, 50.0));
    surface.take(&moved(130.0, 50.0));
    assert_eq!(surface.lifting(&moved(100.0, 50.0)), (vec![], vec![]));
    assert_eq!(rested(&surface), (30.0, 0));
    surface.take(&UP);
    assert_eq!(rested(&surface), (0.0, 0));

    // On their way back, they go on under a finger landing.
    surface.take(&down(150.0, 50.0));
    assert_eq!(rested(&surface), (0.0, 0));
    surface.wait(LONG_PRESS);
    let (told, lifted) = surface.lifting(&moved(120.0, 50.0));
    assert_eq!(lifted, ["carried"]);
    assert!(
        matches!(
            told[..],
            [Told::Dragged(Drag {
                phase: DragPhase::Began,
                ..
            })]
        ),
        "{told:?}"
    );
    assert_eq!(rested(&surface), (0.0, 0));

    surface.take(&Input::Down {
        by: Finger::Pointer,
        x: 150.0,
        y: 50.0,
        keys: Modifiers::default(),
    });
    let (_, lifted) = surface.lifting(&Input::Moved {
        by: Finger::Pointer,
        x: 120.0,
        y: 50.0,
    });
    assert_eq!(lifted, ["carried"], "the pointer lifts at once");
}

#[test]
fn a_drag_let_go_of_on_its_surface_was_turned_down() {
    let carried = empty().draggable("carried", |_| empty()).on_drag(|drag| {
        Told::Dragged(Drag {
            dx: 0.0,
            dy: 0.0,
            ..drag
        })
    });
    let lift = |surface: &mut Surface| {
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 50.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        let (mut told, mut lifts) = (Vec::new(), Vec::new());
        surface.fingers.take(
            &mut surface.root,
            &Input::Moved {
                by: Finger::Pointer,
                x: 80.0,
                y: 50.0,
            },
            surface.now,
            surface.now,
            &mut told,
            &mut lifts,
        );
        lifts.pop().expect("a drag lifted")
    };
    let mut surface = Surface::new(carried);
    let lifted = lift(&mut surface);
    assert!(matches!(
        lifted.refused,
        Some(Told::Dragged(Drag {
            phase: DragPhase::Refused,
            ..
        }))
    ));
    surface.take(&Input::Moved {
        by: Finger::Pointer,
        x: 90.0,
        y: 50.0,
    });
    assert!(!lifted.turned_down.get());
    surface.take(&Input::Up {
        by: Finger::Pointer,
    });
    assert!(lifted.turned_down.get());

    // Once the compositor has the pointer, the press is its own.
    let lifted = lift(&mut surface);
    surface.take(&Input::Left);
    surface.take(&Input::Up {
        by: Finger::Pointer,
    });
    assert!(!lifted.turned_down.get());
}

#[test]
fn on_hover_fires_only_on_enter_and_leave_transitions() {
    let view = crate::row![
        empty().min_size(100.0, 100.0).on_hover(Told::Hovered),
        empty().min_size(100.0, 100.0),
    ]
    .into();
    let mut surface = Surface::new(view);
    let move_to = |x, y| Input::Moved {
        by: Finger::Pointer,
        x,
        y,
    };
    assert_eq!(surface.take(&move_to(10.0, 10.0)), [Told::Hovered(true)]);
    assert_eq!(surface.take(&move_to(25.0, 25.0)), []);
    assert_eq!(surface.take(&move_to(80.0, 80.0)), []);
    assert_eq!(surface.take(&move_to(150.0, 50.0)), [Told::Hovered(false)]);
    assert_eq!(surface.take(&move_to(160.0, 50.0)), []);
    assert_eq!(surface.take(&move_to(50.0, 50.0)), [Told::Hovered(true)]);
    assert_eq!(surface.take(&Input::Left), [Told::Hovered(false)]);
    assert_eq!(surface.take(&Input::Left), []);
}

#[test]
fn on_double_click_respects_timing_and_distance_thresholds() {
    let view = empty()
        .min_size(200.0, 100.0)
        .on_double_click(Told::DoubleClicked);
    let mut surface = Surface::new(view);
    let click = |surface: &mut Surface, x: f32, y: f32| {
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x,
            y,
            keys: Modifiers::default(),
        });
        surface.take(&Input::Up {
            by: Finger::Pointer,
        })
    };
    assert_eq!(click(&mut surface, 50.0, 50.0), []);
    surface.now += std::time::Duration::from_millis(150);
    assert_eq!(click(&mut surface, 52.0, 51.0), [Told::DoubleClicked]);

    // Third click starts a fresh pair.
    surface.now += std::time::Duration::from_millis(150);
    assert_eq!(click(&mut surface, 52.0, 51.0), []);
    // Too slow.
    surface.now += std::time::Duration::from_millis(500);
    assert_eq!(click(&mut surface, 52.0, 51.0), []);
    // Too far apart.
    surface.now += std::time::Duration::from_millis(100);
    assert_eq!(click(&mut surface, 120.0, 51.0), []);
}

#[test]
fn context_menu_opens_on_secondary_click_and_touch_long_press() {
    let built = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let counter = std::rc::Rc::clone(&built);
    let view = empty().min_size(200.0, 100.0).context_menu(move || {
        counter.set(counter.get() + 1);
        crate::menu::menu([vec![crate::menu::MenuItem::new("Copy", Told::Pressed(1))]])
    });
    let mut surface = Surface::new(view);
    assert_eq!(built.get(), 0, "lazy builder does not run until opened");

    // Secondary hit reports a lazy context menu target.
    let hit = secondary(&surface.root, 40.0, 30.0);
    assert!(matches!(hit, Some(Secondary::Menu(_, (40.0, 30.0)))));
    assert_eq!(built.get(), 0);

    // Touch long press queues a context menu open.
    surface.take(&down(60.0, 40.0));
    surface.wait(LONG_PRESS);
    assert_eq!(surface.fingers.pressed.context_menus.len(), 1);
    let menu = surface.fingers.pressed.context_menus.remove(0);
    assert_eq!(menu.local, (60.0, 40.0));
    assert!(!menu.keyed);
    assert_eq!(menu.touch, Some(FINGER));
    assert!(surface.root.open_context_menu(menu, false));
    assert_eq!(built.get(), 1);
    assert!(surface.root.popover.is_some());
}

fn direct_surface_with_log() -> (Surface, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::sync::{Arc, Mutex};

    let cursor_handle = CursorHandle::new(Cursor::Text);
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let pointer_events = Arc::clone(&events);
    let scroll_events = Arc::clone(&events);
    let scroll_end_events = Arc::clone(&events);
    let cursor_for_move = cursor_handle.clone();

    let view: View<Told> = empty()
        .min_size(120.0, 80.0)
        .dynamic_cursor(cursor_handle)
        .on_pointer_direct(move |ev| {
            if let PointerEvent::Motion { x, .. } = ev
                && x > 60.0
            {
                cursor_for_move.set(Cursor::RowResize);
            }
            pointer_events
                .lock()
                .expect("events lock")
                .push(format!("{ev:?}"));
            true
        })
        .on_scroll_direct(move |delta| {
            scroll_events
                .lock()
                .expect("events lock")
                .push(format!("scroll:{:?}:{}", delta.source, delta.dy));
            true
        })
        .on_scroll_end_direct(move || {
            scroll_end_events
                .lock()
                .expect("events lock")
                .push("scroll_end".to_owned());
        })
        .on_press(Told::Pressed(99))
        .on_secondary_press(|_, _| Told::Pressed(98));

    (Surface::new(view), events)
}

#[test]
fn direct_handlers_and_cursor_handle_consume_without_emitting_messages() {
    let (mut surface, events) = direct_surface_with_log();
    assert_eq!(surface.fingers.cursor(&surface.root), None);

    // Enter + Motion updates dynamic cursor without emitting messages.
    assert_eq!(surface.take(&pointer_to(20.0, 20.0)), []);
    assert_eq!(surface.fingers.cursor(&surface.root), Some(Cursor::Text));
    assert_eq!(surface.take(&pointer_to(80.0, 20.0)), []);
    assert_eq!(
        surface.fingers.cursor(&surface.root),
        Some(Cursor::RowResize)
    );

    // Multi-click (1 -> 2 -> 3) and extra buttons consumed directly, zero messages.
    let mods = Modifiers {
        caps_lock: true,
        num_lock: true,
        altgr: true,
        ..Modifiers::default()
    };
    for step in 0..2 {
        if step > 0 {
            surface.now += std::time::Duration::from_millis(100);
        }
        assert_eq!(
            surface.take(&Input::Down {
                by: Finger::Pointer,
                x: 80.0,
                y: 20.0,
                keys: mods,
            }),
            []
        );
        assert_eq!(
            surface.take(&Input::Up {
                by: Finger::Pointer
            }),
            []
        );
    }
    assert_eq!(
        surface.take(&Input::ExtraButton {
            button: PointerButton::Back,
            pressed: true,
            x: 80.0,
            y: 20.0,
        }),
        []
    );

    // Scroll and ScrollEnded consumed directly with ScrollSource preserved.
    assert_eq!(
        surface.take(&Input::Scroll {
            dx: 0.0,
            dy: -15.0,
            notches: false,
            keys: mods,
            source: ScrollSource::Finger,
        }),
        []
    );
    assert_eq!(surface.take(&Input::ScrollEnded), []);

    let recorded = events.lock().expect("events lock");
    assert!(recorded.iter().any(|e| e.starts_with("Enter")));
    assert!(recorded.iter().any(|e| e.contains("clicks: 2")));
    assert!(recorded.iter().any(|e| e.contains("Back")));
    assert!(recorded.iter().any(|e| e == "scroll:Finger:-15"));
    assert!(recorded.iter().any(|e| e == "scroll_end"));
}

#[test]
fn pinned_header_hit_stays_fixed_during_unlaid_scroll() {
    let header = empty().min_size(200.0, 40.0).on_press(Told::Pressed(1));
    let content = empty().min_size(200.0, 800.0).on_press(Told::Pressed(2));
    let view = View::from(scroll(Axis::Down, content))
        .covered(50.0)
        .pinned_header(header);
    let mut surface = Surface::new(view);

    if let Shown::Scroll(scrolled) = &mut surface.root.shown {
        scrolled.offset = 120.0;
    }
    let mods = Modifiers::default();
    assert_eq!(
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 100.0,
            y: 70.0,
            keys: mods,
        }),
        []
    );
    assert_eq!(
        surface.take(&Input::Up {
            by: Finger::Pointer,
        }),
        [Told::Pressed(1)]
    );
}

#[test]
fn drag_preview_reports_by_touch_and_long_press_menu_allows_drag_lift() {
    let view = empty()
        .min_size(200.0, 100.0)
        .context_menu(|| empty())
        .draggable("item", |_| empty());
    let mut surface = Surface::new(view);
    let mods = Modifiers::default();

    // Pointer drag reports by_touch = false.
    let mut told = Vec::new();
    let mut lifts = Vec::new();
    for input in [
        Input::Down {
            by: Finger::Pointer,
            x: 40.0,
            y: 40.0,
            keys: mods,
        },
        Input::Moved {
            by: Finger::Pointer,
            x: 80.0,
            y: 40.0,
        },
    ] {
        surface.fingers.take(
            &mut surface.root,
            &input,
            surface.now,
            surface.now,
            &mut told,
            &mut lifts,
        );
    }
    assert_eq!(lifts.len(), 1);
    assert!(!lifts[0].lifting.by_touch);
    let _ = surface.take(&Input::Up {
        by: Finger::Pointer,
    });

    // Touch long-press opens a touch-marked context menu while keeping the
    // finger down; dragging away still lifts with by_touch = true.
    let _ = surface.take(&down(40.0, 40.0));
    assert!(surface.fingers.has_active_presses());
    assert_eq!(surface.fingers.long_press_touch(), None);
    surface.now += LONG_PRESS;
    let _ = surface
        .fingers
        .tick(&mut surface.root, surface.now, &mut told);
    assert_eq!(surface.fingers.long_press_touch(), Some(FINGER));
    let pressed = std::mem::take(&mut surface.fingers.pressed);
    assert_eq!(pressed.context_menus.len(), 1);
    assert_eq!(
        pressed.context_menus[0].touch,
        Some(FINGER),
        "long-press menu marked with originating touch finger"
    );
    assert!(surface.fingers.is_pressed(FINGER));
    assert!(!surface.fingers.moved_away(FINGER));

    lifts.clear();
    surface.fingers.take(
        &mut surface.root,
        &moved(90.0, 40.0),
        surface.now,
        surface.now,
        &mut told,
        &mut lifts,
    );
    assert_eq!(lifts.len(), 1);
    assert!(lifts[0].lifting.by_touch);
    assert!(surface.fingers.moved_away(FINGER));
}

#[test]
fn narrow_edge_swipe_allows_left_edge_taps_and_vertical_scroll_while_opening_on_right_swipe() {
    let mut page: View<Told> = crate::overlay![
        scroll(Axis::Down, empty().min_size(200.0, 600.0)),
        empty()
            .min_size(40.0, 40.0)
            .align(crate::view::Align::Start, crate::view::Align::Start)
            .on_press(Told::Pressed(1)),
    ]
    .on_drag_along(Axis::Across, Told::Dragged)
    .into();
    page.handlers_mut().drag_edge = Some(16.0);
    let mut surface = Surface::new(page);
    let mods = Modifiers::default();

    // 1. Touch tap at x = 8 inside left-edge strip hits the button.
    assert_eq!(surface.take(&down(8.0, 20.0)), []);
    assert_eq!(surface.take(&UP), [Told::Pressed(1)]);

    // 2. Vertical touch drag at x = 8 scrolls the inner scroll view without
    // triggering the horizontal edge swipe.
    assert_eq!(surface.take(&down(8.0, 80.0)), []);
    assert_eq!(surface.take(&moved(8.0, 60.0)), []);
    assert_eq!(surface.take(&moved(8.0, 20.0)), []);
    assert_eq!(surface.take(&UP), []);
    let scroll_offset = match &surface.root.children[0].shown {
        Shown::Scroll(scrolled) => scrolled.offset,
        _ => panic!("expected scroll child"),
    };
    assert!(
        scroll_offset > 0.0,
        "vertical drag in edge strip should scroll inner scroll view"
    );

    // 3. Rightward touch swipe from x = 8 triggers the edge swipe.
    assert_eq!(surface.take(&down(8.0, 60.0)), []);
    let swiped = surface.take(&moved(80.0, 60.0));
    assert!(
        matches!(
            swiped.as_slice(),
            [Told::Dragged(Drag {
                phase: DragPhase::Began,
                ..
            })]
        ),
        "expected edge swipe to begin, got {swiped:?}"
    );
    let _ = surface.take(&UP);

    // 4. Rightward pointer drag from x = 8 does not trigger touch-only edge swipe.
    assert_eq!(
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 8.0,
            y: 60.0,
            keys: mods,
        }),
        []
    );
    assert_eq!(
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 80.0,
            y: 60.0,
        }),
        []
    );
}

#[test]
fn drag_reports_release_velocity_over_latest_window_and_zeros_after_pause() {
    use std::time::Duration;

    let mut surface = Surface::new(empty().on_drag(Told::Dragged));
    surface.take(&down(10.0, 20.0));
    surface.wait(Duration::from_millis(10));
    surface.take(&moved(30.0, 20.0));
    surface.wait(Duration::from_millis(20));
    surface.take(&moved(50.0, 20.0));
    surface.wait(Duration::from_millis(5));
    let ended = surface.take(&UP);
    let [Told::Dragged(drag)] = ended.as_slice() else {
        panic!("expected DragPhase::Ended, got {ended:?}");
    };
    assert_eq!(drag.phase, DragPhase::Ended);
    assert!(
        (drag.vx - 1333.3).abs() < 15.0,
        "expected ~1333 px/s across the 30 ms window, got {}",
        drag.vx
    );
    assert!(drag.vy.abs() < 1e-3);

    // Pausing past LATEST before lifting reports zero release velocity.
    surface.take(&down(10.0, 20.0));
    surface.wait(Duration::from_millis(10));
    surface.take(&moved(40.0, 20.0));
    surface.wait(Duration::from_millis(60));
    let paused = surface.take(&UP);
    let [Told::Dragged(paused)] = paused.as_slice() else {
        panic!("expected paused DragPhase::Ended, got {paused:?}");
    };
    assert!(paused.vx.abs() < 1e-6);
    assert!(paused.vy.abs() < 1e-6);

    // Down and Moved batched before processing time `now` must keep event
    // timestamps in order so elapsed duration stays nonzero.
    let mut batched = Surface::new(empty().on_drag(Told::Dragged));
    let t_down = batched.now;
    let t_move = batched.now + Duration::from_millis(10);
    let dispatch = batched.now + Duration::from_millis(12);
    let (mut told, mut lifts) = (Vec::new(), Vec::new());
    batched.fingers.take(
        &mut batched.root,
        &down(10.0, 20.0),
        t_down,
        dispatch,
        &mut told,
        &mut lifts,
    );
    batched.fingers.take(
        &mut batched.root,
        &moved(30.0, 20.0),
        t_move,
        dispatch,
        &mut told,
        &mut lifts,
    );
    told.clear();
    batched.fingers.take(
        &mut batched.root,
        &UP,
        dispatch,
        dispatch,
        &mut told,
        &mut lifts,
    );
    let [Told::Dragged(drag)] = told.as_slice() else {
        panic!("expected batched DragPhase::Ended, got {told:?}");
    };
    assert!(
        (drag.vx - 2000.0).abs() < 20.0,
        "expected ~2000 px/s from batched 10 ms flick, got {}",
        drag.vx
    );
}

fn page_state(node: &crate::tree::Node<()>) -> crate::tree::Paged {
    let Shown::Scroll(scrolled) = &node.shown else {
        panic!("expected paged scroll node");
    };
    scrolled.paged.expect("expected paged scroll state")
}

fn send_unit(
    fingers: &mut super::Fingers,
    root: &mut crate::tree::Node<()>,
    input: &Input,
    at: std::time::Instant,
) {
    let mut told = Vec::new();
    let mut lifts = Vec::new();
    let _ = fingers.take(root, input, at, at, &mut told, &mut lifts);
}

#[test]
fn switching_smooth_wheel_between_paged_containers_settles_previous_and_tracks_next() {
    use std::time::{Duration, Instant};

    let view: View<()> = crate::column![
        carousel(Axis::Across, (0..3).map(|_| empty())).min_size(200.0, 100.0),
        carousel(Axis::Across, (0..3).map(|_| empty())).min_size(200.0, 100.0),
    ]
    .into();
    let mut root = crate::draw::drawn(view, 200.0, 200.0);
    let mut fingers = super::Fingers::default();
    let mut now = Instant::now();

    let smooth = |dx: f32| Input::Scroll {
        dx,
        dy: 0.0,
        notches: false,
        keys: Modifiers::default(),
        source: ScrollSource::Finger,
    };

    // Slowly nudge container A without ending the scroll.
    send_unit(
        &mut fingers,
        &mut root,
        &Input::Moved {
            by: Finger::Pointer,
            x: 100.0,
            y: 50.0,
        },
        now,
    );
    send_unit(&mut fingers, &mut root, &smooth(20.0), now);
    now += Duration::from_millis(50);
    send_unit(&mut fingers, &mut root, &smooth(1.0), now);
    assert!(page_state(&root.children[0]).held);

    // Move directly onto container B without ScrollEnded and fling B forward.
    now += Duration::from_millis(10);
    send_unit(
        &mut fingers,
        &mut root,
        &Input::Moved {
            by: Finger::Pointer,
            x: 100.0,
            y: 150.0,
        },
        now,
    );
    send_unit(&mut fingers, &mut root, &smooth(40.0), now);
    now += Duration::from_millis(10);
    send_unit(&mut fingers, &mut root, &smooth(50.0), now);

    let first_mid = page_state(&root.children[0]);
    assert!(
        !first_mid.held,
        "switching wheel target must settle previous paged container"
    );
    assert_eq!(first_mid.page, 0);

    send_unit(&mut fingers, &mut root, &Input::ScrollEnded, now);

    let first = page_state(&root.children[0]);
    let second = page_state(&root.children[1]);
    assert!(!first.held);
    assert_eq!(
        first.page, 0,
        "container A must not snap forward using container B's velocity"
    );
    assert!(
        !second.held,
        "ScrollEnded must release container B instead of leaving it held"
    );
    assert_eq!(
        second.page, 1,
        "container B must snap to page 1 from its own velocity"
    );
}
