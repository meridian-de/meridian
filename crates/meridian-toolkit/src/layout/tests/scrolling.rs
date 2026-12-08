use meridian_text::Typesetter;

use super::{laid_out, places};
use crate::{
    Widget, WidgetLayout,
    tree::{Node, Place},
    view::{Align, Axis, Insets, column, empty, lazy_grid, scroll},
};

fn offset(node: &Node<()>) -> f32 {
    match &node.shown {
        crate::tree::Shown::Scroll(scrolled) => scrolled.offset,
        _ => unreachable!("a scroll view"),
    }
}

#[test]
fn a_scroll_view_in_a_view_held_to_a_height_scrolls_in_what_is_left() {
    let list =
        scroll(Axis::Down, empty::<()>().min_size(0.0, 500.0)).max_content_size(f32::INFINITY);
    let view = crate::column![empty().min_size(0.0, 100.0), list].max_height(300.0);
    let mut node = laid_out(
        crate::overlay![view.align(Align::Fill, Align::Start)],
        200.0,
        800.0,
    );
    let mut typesetter = Typesetter::default();
    assert_eq!(
        node.measure(Axis::Down, Some(200.0), &mut typesetter).1,
        300.0
    );
    let held = &node.children[0];
    assert_eq!(held.place.height, 300.0);
    assert_eq!(places(held)[1], (0.0, 100.0, 200.0, 200.0));
}

#[test]
fn a_scroll_view_grows_with_its_content_up_to_its_most() {
    let list = |rows: usize| column((0..rows).map(|_| empty::<()>().min_size(10.0, 20.0)));
    let grown = |rows| {
        let node = laid_out(
            crate::column![scroll(Axis::Down, list(rows)).max_content_size(70.0)]
                .align(Align::Start, Align::Start),
            50.0,
            200.0,
        );
        node.children[0].place.height
    };
    assert_eq!(grown(2), 40.0);
    assert_eq!(grown(5), 70.0);
}

#[test]
fn a_lazy_grid_makes_only_the_cells_its_scroll_view_shows() {
    let made = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = std::rc::Rc::clone(&made);
    let list = lazy_grid(1, 100, (50.0, 20.0), move |_| {
        counted.set(counted.get() + 1);
        empty::<()>()
    });
    let mut node = laid_out(scroll(Axis::Down, list), 50.0, 100.0);
    assert_eq!(node.children[0].children.len(), 5);
    assert_eq!(made.get(), 5);
    let crate::tree::Shown::Scroll(scrolled) = &mut node.shown else {
        unreachable!("a scroll view");
    };
    assert_eq!(scrolled.most, 1900.0);
    scrolled.offset = 5000.0;
    let place = node.place;
    node.allocate(place, &mut Typesetter::default());
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("a scroll view");
    };
    assert_eq!(scrolled.offset, 1900.0);
    let list = &node.children[0];
    assert_eq!(places(list)[0], (0.0, 1900.0, 50.0, 20.0));
    assert_eq!((list.children.len(), list.dropped.len()), (5, 5));
    assert_eq!(made.get(), 10);
}

#[test]
fn a_fitted_lazy_grid_takes_as_many_columns_as_fit_and_widens_its_cells() {
    let cells = || lazy_grid(1, 20, (48.0, 48.0), |_| empty::<()>()).fit_columns(2, 8);
    let node = laid_out(scroll(Axis::Down, cells()), 200.0, 100.0);
    let grid = &node.children[0];
    assert_eq!(
        places(grid)[..5],
        [
            (0.0, 0.0, 50.0, 48.0),
            (50.0, 0.0, 50.0, 48.0),
            (100.0, 0.0, 50.0, 48.0),
            (150.0, 0.0, 50.0, 48.0),
            (0.0, 48.0, 50.0, 48.0),
        ]
    );
    // Five rows of four, of which three show.
    assert_eq!(grid.place.height, 240.0);
    let narrow = laid_out(scroll(Axis::Down, cells()), 60.0, 100.0);
    assert_eq!(places(&narrow.children[0])[1], (30.0, 0.0, 30.0, 48.0));
}

#[test]
fn a_lazy_grid_keeping_its_cells_width_widens_only_a_lone_column() {
    let cells = || {
        lazy_grid(1, 5, (60.0, 40.0), |_| empty::<()>())
            .grid_spacing(10.0, 10.0)
            .fit_columns(1, 4)
            .keep_cell_width()
    };
    let wide = laid_out(scroll(Axis::Down, cells()), 210.0, 100.0);
    assert_eq!(
        places(&wide.children[0])[..4],
        [
            (0.0, 0.0, 60.0, 40.0),
            (70.0, 0.0, 60.0, 40.0),
            (140.0, 0.0, 60.0, 40.0),
            (0.0, 50.0, 60.0, 40.0),
        ]
    );
    let narrow = laid_out(scroll(Axis::Down, cells()), 100.0, 100.0);
    assert_eq!(places(&narrow.children[0])[1], (0.0, 50.0, 100.0, 40.0));
}

#[test]
fn a_lazy_grid_scrolled_to_a_cell_moves_its_scroll_view_there_once_a_generation() {
    let cells = |index, generation: u8| {
        scroll(
            Axis::Down,
            crate::column![
                empty::<()>().min_size(0.0, 30.0),
                lazy_grid(4, 100, (50.0, 20.0), |_| empty()).scroll_to(index, generation),
            ],
        )
    };
    let mut node = laid_out(cells(41, 1), 200.0, 100.0);
    // Row 10, under what is over the grid.
    assert_eq!(offset(&node), 230.0);
    let place = node.place;
    let mut typesetter = Typesetter::default();
    let crate::tree::Shown::Scroll(scrolled) = &mut node.shown else {
        unreachable!("a scroll view");
    };
    scrolled.offset = 0.0;
    node.update(cells(41, 1).into(), &mut Vec::new());
    node.allocate(place, &mut typesetter);
    assert_eq!(offset(&node), 0.0, "asked once");
    node.update(cells(8, 2).into(), &mut Vec::new());
    node.allocate(place, &mut typesetter);
    assert_eq!(offset(&node), 70.0);
}

#[test]
fn a_scroll_view_at_its_end_stays_there_as_its_room_changes_and_one_short_of_it_stays_put() {
    let row = || {
        crate::overlay![scroll(
            Axis::Across,
            crate::row((0..10).map(|_| empty::<()>().min_size(50.0, 0.0))),
        )]
    };
    let mut typesetter = Typesetter::default();
    for (from, after) in [(300.0, 400.0), (100.0, 100.0)] {
        let mut node = laid_out(row(), 200.0, 40.0);
        let crate::tree::Shown::Scroll(scrolled) = &mut node.children[0].shown else {
            unreachable!("a scroll view");
        };
        scrolled.offset = from;
        node.allocate(
            Place {
                width: 100.0,
                ..node.place
            },
            &mut typesetter,
        );
        assert_eq!(offset(&node.children[0]), after, "scrolled to {from}");
    }
}

#[test]
fn a_lazy_grid_brings_cells_into_sight_scrolling_as_little_as_that_takes() {
    let cells = |first, last, generation: u8| {
        scroll(
            Axis::Down,
            lazy_grid(1, 100, (50.0, 20.0), |_| empty()).scroll_into_view(first, last, generation),
        )
    };
    let mut node = laid_out(cells(2, 3, 1), 200.0, 100.0);
    assert_eq!(offset(&node), 0.0, "in sight already");
    let place = node.place;
    let mut typesetter = Typesetter::default();
    node.update(cells(9, 10, 2).into(), &mut Vec::new());
    node.allocate(place, &mut typesetter);
    assert_eq!(offset(&node), 120.0, "the last at the bottom");
    node.update(cells(3, 4, 3).into(), &mut Vec::new());
    node.allocate(place, &mut typesetter);
    assert_eq!(offset(&node), 60.0, "the first at the top");
}

#[test]
fn the_first_and_last_cells_come_into_sight_with_the_room_around_them() {
    let cells = |first, last, generation: u8| {
        scroll(
            Axis::Down,
            crate::overlay![
                lazy_grid(1, 10, (50.0, 20.0), |_| empty())
                    .scroll_into_view(first, last, generation)
                    .margin(Insets::all(8.0))
            ],
        )
    };
    let mut node = laid_out(cells(9, 9, 1), 200.0, 100.0);
    assert_eq!(offset(&node), 116.0, "to the end, past the last");
    let place = node.place;
    let mut typesetter = Typesetter::default();
    node.update(cells(5, 5, 2).into(), &mut Vec::new());
    node.allocate(place, &mut typesetter);
    assert_eq!(offset(&node), 108.0, "in sight already");
    node.update(cells(0, 0, 3).into(), &mut Vec::new());
    node.allocate(place, &mut typesetter);
    assert_eq!(offset(&node), 0.0, "to the start, before the first");
}

#[test]
fn a_scroll_view_tells_where_it_is_scrolled_to_once_each_time_it_moves() {
    let cells = |generation: u8| {
        scroll(
            Axis::Down,
            lazy_grid(1, 100, (50.0, 20.0), |_| empty()).scroll_to(10, generation),
        )
        .on_scrolled(|offset| offset)
    };
    let mut node = laid_out(cells(1), 200.0, 100.0);
    let mut told = Vec::new();
    node.tell_laid_out(&mut told);
    node.tell_laid_out(&mut told);
    assert_eq!(told, [200.0]);
    let place = node.place;
    node.update(cells(1).into(), &mut Vec::new());
    node.allocate(place, &mut Typesetter::default());
    node.tell_laid_out(&mut told);
    assert_eq!(told, [200.0], "not moved");
    let crate::tree::Shown::Scroll(scrolled) = &mut node.shown else {
        unreachable!("a scroll view");
    };
    scrolled.offset = 40.0;
    node.tell_laid_out(&mut told);
    assert_eq!(told, [200.0, 40.0]);
}

#[test]
fn lazy_list_virtualizes_variable_height_rows_and_scrolls_to_index() {
    let built = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let counter = std::rc::Rc::clone(&built);
    let list = crate::lazy_list(10_000, 40.0, move |at| {
        counter.set(counter.get() + 1);
        let h = match at % 3 {
            0 => 30.0,
            1 => 90.0,
            _ => 45.0,
        };
        empty().min_size(0.0, h)
    })
    .spacing(6.0);
    let root = laid_out::<()>(scroll(Axis::Down, list), 300.0, 200.0);
    let rows = &root.children[0];
    assert!(
        rows.children.len() < 20,
        "only visible rows + overscan built, got {}",
        rows.children.len()
    );
    assert!(built.get() < 20, "built {}", built.get());
    // Row 0 = 30px at y=0, row 1 = 90px at y=36, row 2 = 45px at y=132.
    assert!((rows.children[0].place.y - 0.0).abs() < 0.01);
    assert!((rows.children[0].place.height - 30.0).abs() < 0.01);
    assert!((rows.children[1].place.y - 36.0).abs() < 0.01);
    assert!((rows.children[1].place.height - 90.0).abs() < 0.01);
    assert!((rows.children[2].place.y - 132.0).abs() < 0.01);
    assert!((rows.children[2].place.height - 45.0).abs() < 0.01);

    // Scrolling directly to row 500 builds rows around 500, not 0..500.
    let jumped = crate::lazy_list(10_000, 40.0, |at| {
        empty().min_size(0.0, if at % 2 == 0 { 30.0 } else { 70.0 })
    })
    .scroll_to(500, 1_u32);
    let root = laid_out::<()>(scroll(Axis::Down, jumped), 300.0, 200.0);
    let crate::tree::Shown::LazyList(lazy) = &root.children[0].shown else {
        unreachable!("lazy list");
    };
    assert!(lazy.built.contains(&500), "built {:?}", lazy.built);
    assert!(!lazy.built.contains(&0));
    assert!(lazy.built.len() < 20);
}

#[test]
fn scroll_bounds_reports_initial_state_end_detection_and_content_growth() {
    let make_scroll = |content_height: f32| {
        scroll(Axis::Down, empty().min_size(100.0, content_height))
            .on_scrolled_bounds(|bounds| bounds)
    };
    let mut node = Node::new(make_scroll(500.0).into());
    let mut typesetter = Typesetter::default();
    node.allocate_root(
        Place {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 200.0,
        },
        &mut typesetter,
    );
    let mut told = Vec::new();
    node.tell_laid_out(&mut told);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].offset, 0.0);
    assert_eq!(told[0].viewport, 200.0);
    assert_eq!(told[0].content, 500.0);
    assert_eq!(told[0].max_offset, 300.0);
    assert!(!told[0].at_end);

    // No duplicate message when nothing changed.
    told.clear();
    node.tell_laid_out(&mut told);
    assert!(told.is_empty());

    // Scrolling to the end reports at_end = true.
    if let crate::tree::Shown::Scroll(scrolled) = &mut node.shown {
        scrolled.offset = 300.0;
    }
    node.allocate_root(node.place, &mut typesetter);
    node.tell_laid_out(&mut told);
    assert_eq!(told.len(), 1);
    assert!(told[0].at_end);
    assert_eq!(told[0].offset, 300.0);

    // Growing content leaves offset at 300 while max_offset grows to 500 (at_end becomes false).
    node.update(make_scroll(700.0).into(), &mut Vec::new());
    node.allocate_root(node.place, &mut typesetter);
    told.clear();
    node.tell_laid_out(&mut told);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].content, 700.0);
    assert_eq!(told[0].max_offset, 500.0);
    assert!(!told[0].at_end);
}

#[test]
fn scroll_to_and_jump_to_set_offset_per_generation_and_clamp() {
    let viewport = Place {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 200.0,
    };
    let make = |target: Option<(f32, u32, bool)>| {
        let view = scroll::<crate::view::ScrollBounds>(Axis::Down, empty().min_size(100.0, 600.0))
            .on_scrolled_bounds(|bounds| bounds);
        match target {
            Some((offset, generation, true)) => view.scroll_to(offset, generation),
            Some((offset, generation, false)) => view.jump_to(offset, generation),
            None => view,
        }
    };

    let mut typesetter = Typesetter::default();
    let mut node = Node::new(make(Some((f32::INFINITY, 1, true))).into());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 400.0);
    assert!(scrolled.glide.is_none());

    // Same generation does not overwrite user scrolling.
    if let crate::tree::Shown::Scroll(scrolled) = &mut node.shown {
        scrolled.offset = 120.0;
    }
    node.update(make(Some((f32::INFINITY, 1, true))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 120.0);

    // New generation with scroll_to glides smoothly after initial layout.
    node.update(make(Some((300.0, 2, true))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 300.0);
    assert!(scrolled.glide.is_some());

    // jump_to snaps immediately and cancels active glide.
    node.update(make(Some((50.0, 3, false))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 50.0);
    assert!(scrolled.glide.is_none());

    // NaN and negative offsets clamp safely to 0.0.
    node.update(make(Some((f32::NAN, 4, false))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 0.0);

    node.update(make(Some((-40.0, 5, false))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 0.0);
}

#[test]
fn preserve_anchor_keeps_pixel_offset_on_prepend_spinner_removal_and_trim() {
    let viewport = Place {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 200.0,
    };
    let make = |items: &[(&str, f32)], jump: Option<(f32, u32)>| {
        let rows: Vec<crate::View<crate::view::ScrollBounds>> = items
            .iter()
            .map(|&(id, height)| {
                crate::column![empty().min_size(200.0, height).key("body")]
                    .key(id)
                    .into()
            })
            .collect();
        let view = scroll(Axis::Down, crate::column(rows))
            .preserve_anchor()
            .on_scrolled_bounds(|bounds| bounds);
        match jump {
            Some((offset, generation)) => view.jump_to(offset, generation),
            None => view,
        }
    };

    let mut typesetter = Typesetter::default();
    let initial = [
        ("loading", 32.0),
        ("m10", 80.0),
        ("m11", 80.0),
        ("m12", 80.0),
        ("m13", 80.0),
    ];
    let mut node = Node::new(make(&initial, Some((10.0, 1))).into());
    node.allocate_root(viewport, &mut typesetter);

    let screen_y = |root: &Node<crate::view::ScrollBounds>, idx: usize| {
        root.children[0].place.y + root.children[0].children[idx].place.y
    };
    assert_eq!(screen_y(&node, 1), 22.0);

    // Remove top loading indicator and prepend three older messages (total 210 px).
    let prepended = [
        ("m7", 70.0),
        ("m8", 70.0),
        ("m9", 70.0),
        ("m10", 80.0),
        ("m11", 80.0),
        ("m12", 80.0),
        ("m13", 80.0),
    ];
    node.update(make(&prepended, Some((10.0, 1))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 188.0);
    assert!(scrolled.glide.is_none());
    assert_eq!(screen_y(&node, 3), 22.0);

    // Evict two oldest messages from above the viewport while keeping m10 at the same pixel.
    let trimmed = [
        ("m9", 70.0),
        ("m10", 80.0),
        ("m11", 80.0),
        ("m12", 80.0),
        ("m13", 80.0),
    ];
    node.update(make(&trimmed, Some((10.0, 1))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 48.0);
    assert_eq!(screen_y(&node, 1), 22.0);

    // An explicit new jump_to generation overrides anchor preservation.
    node.update(
        make(&trimmed, Some((f32::INFINITY, 2))).into(),
        &mut Vec::new(),
    );
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 190.0);
}

#[test]
fn preserve_anchor_works_from_top_with_scroll_insets_and_horizontal_axis() {
    let mut typesetter = Typesetter::default();
    let make_inset = |items: &[(&str, f32)]| {
        let rows: Vec<crate::View<()>> = items
            .iter()
            .map(|&(id, height)| empty().min_size(200.0, height).key(id))
            .collect();
        scroll(Axis::Down, crate::column(rows))
            .scroll_insets(56.0, 24.0)
            .preserve_anchor()
    };
    let viewport = Place {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 240.0,
    };
    let mut node = Node::new(make_inset(&[("m10", 80.0), ("m11", 80.0), ("m12", 80.0)]).into());
    node.allocate_root(viewport, &mut typesetter);
    assert_eq!(
        node.children[0].place.y + node.children[0].children[0].place.y,
        56.0
    );

    node.update(
        make_inset(&[
            ("m8", 90.0),
            ("m9", 60.0),
            ("m10", 80.0),
            ("m11", 80.0),
            ("m12", 80.0),
        ])
        .into(),
        &mut Vec::new(),
    );
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 150.0);
    assert_eq!(
        node.children[0].place.y + node.children[0].children[2].place.y,
        56.0
    );

    // Horizontal scroll preserves x anchor on prepend as well.
    let make_across = |items: &[(&str, f32)]| {
        let cells: Vec<crate::View<()>> = items
            .iter()
            .map(|&(id, width)| empty().min_size(width, 100.0).key(id))
            .collect();
        scroll(Axis::Across, crate::row(cells)).preserve_anchor()
    };
    let mut horiz = Node::new(make_across(&[("c1", 100.0), ("c2", 100.0), ("c3", 100.0)]).into());
    horiz.allocate_root(
        Place {
            x: 0.0,
            y: 0.0,
            width: 150.0,
            height: 100.0,
        },
        &mut typesetter,
    );
    if let crate::tree::Shown::Scroll(scrolled) = &mut horiz.shown {
        scrolled.offset = 25.0;
    }
    horiz.allocate_root(horiz.place, &mut typesetter);
    horiz.update(
        make_across(&[("c0", 120.0), ("c1", 100.0), ("c2", 100.0), ("c3", 100.0)]).into(),
        &mut Vec::new(),
    );
    horiz.allocate_root(horiz.place, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &horiz.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 145.0);
    assert_eq!(
        horiz.children[0].place.x + horiz.children[0].children[1].place.x,
        -25.0
    );
}

#[test]
fn scroll_offset_reapplies_after_none_and_defers_past_zero_sized_layout() {
    let make = |target: Option<(f32, u32)>| {
        let view = scroll::<()>(Axis::Down, empty().min_size(100.0, 600.0));
        match target {
            Some((offset, generation)) => view.jump_to(offset, generation),
            None => view,
        }
    };

    let mut typesetter = Typesetter::default();
    let mut node = Node::new(make(Some((f32::INFINITY, 1))).into());
    node.allocate_root(
        Place {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 0.0,
        },
        &mut typesetter,
    );
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.applied_target, None);

    let viewport = Place {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 200.0,
    };
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 400.0);

    if let crate::tree::Shown::Scroll(scrolled) = &mut node.shown {
        scrolled.offset = 120.0;
    }
    node.update(make(None).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    node.update(make(Some((f32::INFINITY, 1))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 400.0);
}

#[test]
fn scroll_to_glides_when_lazy_list_grows_past_pre_lazy_most() {
    let viewport = Place {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 200.0,
    };
    let make = |target: Option<(f32, u32)>| {
        let list = crate::lazy_list(30, 20.0, |idx| {
            let h = if idx >= 20 { 60.0 } else { 20.0 };
            empty().min_size(100.0, h)
        });
        let view = scroll::<()>(Axis::Down, list);
        match target {
            Some((offset, generation)) => view.scroll_to(offset, generation),
            None => view,
        }
    };

    let mut typesetter = Typesetter::default();
    let mut node = Node::new(make(None).into());
    node.allocate_root(viewport, &mut typesetter);
    let initial_most = match &node.shown {
        crate::tree::Shown::Scroll(scrolled) => scrolled.most,
        _ => unreachable!("scroll"),
    };
    assert_eq!(initial_most, 400.0);

    if let crate::tree::Shown::Scroll(scrolled) = &mut node.shown {
        scrolled.offset = initial_most;
    }
    node.update(make(Some((f32::INFINITY, 1))).into(), &mut Vec::new());
    node.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
        unreachable!("scroll");
    };
    assert!(scrolled.offset > initial_most);
    assert!(
        scrolled.glide.is_some(),
        "animated scroll_to glides when lazy heights extend max_offset"
    );
}

#[test]
fn preserve_anchor_ignores_offscreen_items_and_clears_on_axis_change() {
    let viewport = Place {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 200.0,
    };
    let mut typesetter = Typesetter::default();

    // Unkeyed hero taller than viewport with a keyed item below it: growing the hero must not
    // pull the viewport down toward the off-screen keyed item.
    let make_hero = |hero_h: f32| -> crate::View<()> {
        scroll(
            Axis::Down,
            crate::column![
                empty().min_size(200.0, hero_h),
                empty().min_size(200.0, 80.0).key("footer"),
            ],
        )
        .preserve_anchor()
        .into()
    };
    let mut hero = Node::new(make_hero(300.0));
    hero.allocate_root(viewport, &mut typesetter);
    hero.update(make_hero(420.0), &mut Vec::new());
    hero.allocate_root(viewport, &mut typesetter);
    let crate::tree::Shown::Scroll(scrolled) = &hero.shown else {
        unreachable!("scroll");
    };
    assert_eq!(scrolled.offset, 0.0);

    // Switching scroll axis clears stale anchors from the previous axis.
    let mut axis_switch = Node::new(
        scroll(
            Axis::Down,
            crate::column![
                empty().min_size(200.0, 120.0).key("a"),
                empty().min_size(200.0, 120.0).key("b"),
            ],
        )
        .preserve_anchor()
        .into(),
    );
    axis_switch.allocate_root(viewport, &mut typesetter);
    let horiz: crate::View<()> = scroll(
        Axis::Across,
        crate::row![
            empty().min_size(150.0, 100.0).key("a"),
            empty().min_size(150.0, 100.0).key("b"),
        ],
    )
    .preserve_anchor()
    .into();
    axis_switch.update(horiz, &mut Vec::new());
    let crate::tree::Shown::Scroll(scrolled) = &axis_switch.shown else {
        unreachable!("scroll");
    };
    assert!(scrolled.anchors.is_empty());
}

#[test]
fn preserve_anchor_anchors_outermost_keyed_row_across_child_changes() {
    let viewport = Place {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 200.0,
    };
    let mut typesetter = Typesetter::default();

    // Keyed row containing 10 keyed child chips and a transient footer button: anchoring uses
    // the outermost keyed row so internal children do not exhaust MAX_SCROLL_ANCHORS and
    // internal growth or transient child removal keeps the row's top fixed.
    let make_rows = |items: &[(&str, f32, bool)]| -> crate::View<()> {
        let rows: Vec<crate::View<()>> = items
            .iter()
            .map(|&(id, body_h, show_edit)| {
                let chips: Vec<crate::View<()>> = (0..10)
                    .map(|n| empty().min_size(10.0, 20.0).key(format!("chip-{n}")))
                    .collect();
                let mut parts: Vec<crate::View<()>> = vec![
                    empty().min_size(200.0, body_h).key("body"),
                    crate::row(chips).into(),
                ];
                if show_edit {
                    parts.push(empty().min_size(200.0, 20.0).key("edit"));
                }
                crate::column(parts).key(id).into()
            })
            .collect();
        scroll(Axis::Down, crate::column(rows))
            .preserve_anchor()
            .into()
    };
    let mut chat = Node::new(make_rows(&[
        ("m10", 80.0, true),
        ("m11", 80.0, false),
        ("m12", 80.0, false),
    ]));
    chat.allocate_root(viewport, &mut typesetter);
    if let crate::tree::Shown::Scroll(scrolled) = &mut chat.shown {
        scrolled.offset = 40.0;
    }
    chat.allocate_root(viewport, &mut typesetter);
    assert_eq!(
        chat.children[0].place.y + chat.children[0].children[0].place.y,
        -40.0
    );

    // Prepend m9 (90 px), grow m10's body by 50 px, and drop m10's transient edit button.
    chat.update(
        make_rows(&[
            ("m9", 70.0, false),
            ("m10", 130.0, false),
            ("m11", 80.0, false),
            ("m12", 80.0, false),
        ]),
        &mut Vec::new(),
    );
    chat.allocate_root(viewport, &mut typesetter);
    assert_eq!(
        chat.children[0].place.y + chat.children[0].children[1].place.y,
        -40.0
    );

    // Removing m10 still falls back to m11 (not crowded out by m10's 10 keyed chips).
    let m11_y_before = chat.children[0].place.y + chat.children[0].children[2].place.y;
    chat.update(
        make_rows(&[
            ("m8", 50.0, false),
            ("m9", 70.0, false),
            ("m11", 80.0, false),
            ("m12", 80.0, false),
        ]),
        &mut Vec::new(),
    );
    chat.allocate_root(viewport, &mut typesetter);
    assert_eq!(
        chat.children[0].place.y + chat.children[0].children[2].place.y,
        m11_y_before
    );
}
