use meridian_text::Typesetter;

use super::{laid_out, places};
use crate::{
    Widget, WidgetLayout,
    tree::{Node, Place},
    view::{
        Align, Axis, Insets, Placed, column, columns, empty, grid, label, memo, responsive, scroll,
        stack,
    },
};

#[test]
fn a_view_takes_its_narrow_shape_while_its_surface_is_narrow_whatever_its_own_room() {
    let shaped = empty::<()>()
        .min_size(20.0, 20.0)
        .align(Align::Start, Align::Start)
        .below_width(
            300.0,
            empty().min_size(20.0, 20.0).align(Align::End, Align::End),
        );
    let switched = responsive(300.0, empty(), empty());
    // Held to one size, it is laid out at that size on any surface.
    let held = crate::overlay![shaped, switched]
        .min_size(100.0, 100.0)
        .max_width(100.0);
    let mut node = Node::new(crate::row![empty().expand_width(), held].into());
    let mut typesetter = Typesetter::default();
    let mut on = |width: f32| {
        let whole = Place {
            x: 0.0,
            y: 0.0,
            width,
            height: 100.0,
        };
        node.allocate_root(whole, &mut typesetter);
        let held = &node.children[1];
        let switched = &held.children[1];
        let narrow = switched.shown.shows(&switched.children[0]);
        (held.children[0].place.x, narrow)
    };
    assert_eq!(on(400.0), (0.0, false));
    assert_eq!(on(200.0), (80.0, true));
    assert_eq!(on(400.0), (0.0, false));
}

#[test]
fn a_clamp_eases_toward_its_most_and_stays_in_the_middle() {
    let page = |width| {
        let node = laid_out(
            crate::column![empty::<()>().min_size(0.0, 10.0).clamp(600.0, 400.0)],
            width,
            100.0,
        );
        places(&node)[0]
    };
    assert_eq!(page(300.0), (0.0, 0.0, 300.0, 10.0));
    assert_eq!(page(720.0), (70.0, 0.0, 579.0, 10.0));
    assert_eq!(page(1400.0), (400.0, 0.0, 600.0, 10.0));
}

#[test]
fn a_clamp_aligned_to_its_start_stays_there() {
    let node = laid_out(
        crate::column![
            empty::<()>()
                .min_size(0.0, 10.0)
                .clamp(600.0, 600.0)
                .align(Align::Start, Align::Fill)
        ],
        1400.0,
        100.0,
    );
    assert_eq!(places(&node)[0], (0.0, 0.0, 600.0, 10.0));
}

#[test]
fn room_left_over_goes_to_the_children_that_expand() {
    let node = laid_out(
        crate::row![
            empty().min_size(10.0, 10.0),
            empty().min_size(20.0, 10.0).expand_width(),
            empty().min_size(10.0, 10.0).expand_width(),
        ]
        .spacing(5.0),
        100.0,
        30.0,
    );
    assert_eq!(
        places(&node),
        [
            (0.0, 0.0, 10.0, 30.0),
            (15.0, 0.0, 45.0, 30.0),
            (65.0, 0.0, 35.0, 30.0)
        ]
    );
}

#[test]
fn a_child_expanding_makes_the_box_it_is_in_expand() {
    let node = laid_out(
        crate::row![
            empty().min_size(10.0, 10.0),
            crate::column![empty().expand_width()],
        ],
        100.0,
        10.0,
    );
    assert_eq!(places(&node)[1], (10.0, 0.0, 90.0, 10.0));
}

#[test]
fn a_box_said_not_to_expand_keeps_its_room_whatever_its_children_take() {
    let node = laid_out(
        crate::row![
            empty().min_size(10.0, 10.0).expand_width(),
            crate::column![empty().expand_width()]
                .min_size(30.0, 10.0)
                .no_expand(),
        ],
        100.0,
        10.0,
    );
    assert_eq!(places(&node)[1], (70.0, 0.0, 30.0, 10.0));
}

#[test]
fn what_expands_only_so_far_leaves_the_rest_to_what_expands_further() {
    let node = laid_out(
        crate::row![
            empty().min_size(10.0, 10.0).expand_width(),
            empty().min_size(10.0, 10.0).max_width(20.0).expand_width(),
            crate::row![
                empty().min_size(10.0, 10.0),
                crate::overlay![empty().expand_width()].max_width(15.0),
            ],
        ],
        100.0,
        10.0,
    );
    assert_eq!(
        places(&node),
        [
            (0.0, 0.0, 55.0, 10.0),
            (55.0, 0.0, 20.0, 10.0),
            (75.0, 0.0, 25.0, 10.0)
        ]
    );
}

#[test]
fn room_short_of_natural_sizes_is_shared_none_given_more_than_it_lacks() {
    let mut typesetter = Typesetter::default();
    let mut long = Node::<()>::new(
        label("A label far too long for its room")
            .ellipsize()
            .into(),
    );
    let mut short = Node::<()>::new(label("Short").ellipsize().into());
    let (long_least, long_natural) = long.measure(Axis::Across, None, &mut typesetter);
    let (short_least, short_natural) = short.measure(Axis::Across, None, &mut typesetter);
    assert!(long_least < long_natural && short_least < short_natural);
    let short_lacks = short_natural - short_least;
    let width = long_least + short_least + 2.0 * short_lacks + 10.0;
    let node = laid_out(
        crate::row![
            label("A label far too long for its room").ellipsize(),
            label("Short").ellipsize(),
        ],
        width,
        20.0,
    );
    let placed = places(&node);
    assert!(long_natural - long_least > short_lacks + 10.0);
    assert_eq!(placed[0].2, long_least + short_lacks + 10.0);
    assert_eq!(placed[1].2, short_natural);
}

#[test]
fn a_view_keeps_its_corner_at_a_point_opening_away_from_a_side_it_would_cross() {
    let card = |x, y| {
        crate::overlay![
            empty()
                .min_size(40.0, 20.0)
                .margin(Insets::all(5.0))
                .anchor(x, y, 10.0)
        ]
    };
    // Its margins' top left at the point, the card inside them.
    assert_eq!(
        places(&laid_out(card(30.0, 30.0), 200.0, 100.0))[0],
        (35.0, 35.0, 40.0, 20.0)
    );
    // Too near the right and the bottom: it opens up and to the left.
    assert_eq!(
        places(&laid_out(card(190.0, 95.0), 200.0, 100.0))[0],
        (145.0, 70.0, 40.0, 20.0)
    );
    // Room on neither side: as near as it is all in, clear of the edge.
    assert_eq!(
        places(&laid_out(card(40.0, 2.0), 60.0, 100.0))[0],
        (15.0, 15.0, 40.0, 20.0)
    );
}

#[test]
fn a_homogeneous_box_gives_each_child_as_much() {
    let node = laid_out(
        crate::row![empty().min_size(40.0, 10.0), empty().min_size(10.0, 10.0)]
            .homogeneous()
            .spacing(10.0),
        110.0,
        10.0,
    );
    assert_eq!(
        places(&node),
        [(0.0, 0.0, 50.0, 10.0), (60.0, 0.0, 50.0, 10.0)]
    );
}

#[test]
fn an_aligned_view_takes_its_natural_size_inside_its_margins() {
    let node = laid_out(
        crate::overlay![
            empty()
                .min_size(10.0, 20.0)
                .margin(Insets::all(5.0))
                .align(Align::Center, Align::End)
        ],
        100.0,
        100.0,
    );
    assert_eq!(places(&node), [(45.0, 75.0, 10.0, 20.0)]);
}

#[test]
fn a_column_lays_its_views_out_inside_its_padding_and_takes_it_too() {
    let column = || {
        column([empty().min_size(10, 20), empty().min_size(30, 10)])
            .spacing(5)
            .padding(Insets::x(8).top(4).bottom(6))
    };
    let mut node = laid_out(crate::overlay![column().center()], 100.0, 100.0);
    let typesetter = &mut Typesetter::default();
    assert_eq!(node.measure(Axis::Across, None, typesetter), (46.0, 46.0));
    assert_eq!(
        node.measure(Axis::Down, Some(100.0), typesetter),
        (45.0, 45.0)
    );
    let inner = &node.children[0];
    assert_eq!(
        (
            inner.place.x,
            inner.place.y,
            inner.place.width,
            inner.place.height
        ),
        (27.0, 27.0, 46.0, 45.0)
    );
    assert_eq!(
        places(inner),
        [(8.0, 4.0, 30.0, 20.0), (8.0, 29.0, 30.0, 10.0)]
    );
}

#[test]
fn a_cell_spanning_columns_widens_them_all_alike() {
    let mut node = laid_out(
        grid([
            empty().min_size(30.0, 10.0).cell(0, 0, 1, 1),
            empty().min_size(10.0, 10.0).cell(1, 0, 1, 1),
            empty().min_size(100.0, 10.0).cell(0, 1, 2, 1),
        ]),
        100.0,
        20.0,
    );
    assert_eq!(
        places(&node),
        [
            (0.0, 0.0, 60.0, 10.0),
            (60.0, 0.0, 40.0, 10.0),
            (0.0, 10.0, 100.0, 10.0)
        ]
    );
    let measure = node.measure(Axis::Across, None, &mut Typesetter::default());
    assert_eq!(measure, (100.0, 100.0));
}

#[test]
fn columns_take_each_view_in_turn_under_the_shortest() {
    let tall = |height: f32| empty::<()>().min_size(0.0, height);
    let view = columns(2, [tall(50.0), tall(20.0), tall(10.0), tall(40.0)]).grid_spacing(10.0, 4.0);
    let node = laid_out(view, 210.0, 300.0);
    assert_eq!(
        places(&node),
        [
            (0.0, 0.0, 100.0, 50.0),
            (110.0, 0.0, 100.0, 20.0),
            (110.0, 24.0, 100.0, 10.0),
            (110.0, 38.0, 100.0, 40.0),
        ]
    );
    let mut node = node;
    assert_eq!(
        node.measure(Axis::Down, Some(210.0), &mut Typesetter::default()),
        (78.0, 78.0)
    );
}

#[test]
fn a_homogeneous_grid_spans_whole_columns_and_the_spacing_between() {
    let node = laid_out(
        grid([
            empty().min_size(10.0, 10.0).cell(0, 0, 1, 1),
            empty().min_size(10.0, 10.0).cell(1, 0, 3, 1),
        ])
        .homogeneous()
        .spacing(2.0),
        46.0,
        10.0,
    );
    assert_eq!(
        places(&node),
        [(0.0, 0.0, 10.0, 10.0), (12.0, 0.0, 34.0, 10.0)]
    );
}

#[test]
fn a_homogeneous_grid_shares_its_room_alike_whatever_its_cells_take() {
    let node = laid_out(
        grid([
            empty().min_size(10.0, 10.0).cell(0, 0, 1, 1),
            empty().min_size(30.0, 10.0).cell(1, 0, 1, 1),
            empty().min_size(10.0, 10.0).cell(0, 1, 2, 1),
        ])
        .grid_homogeneous(true, true),
        100.0,
        40.0,
    );
    assert_eq!(
        places(&node),
        [
            (0.0, 0.0, 50.0, 20.0),
            (50.0, 0.0, 50.0, 20.0),
            (0.0, 20.0, 100.0, 20.0)
        ]
    );
}

#[test]
fn a_stack_takes_the_room_of_its_largest_view() {
    let mut node = Node::<()>::new(
        stack(
            1,
            [
                empty().key(1).min_size(10.0, 40.0),
                empty().key(2).min_size(30.0, 20.0),
            ],
        )
        .into(),
    );
    let mut typesetter = Typesetter::default();
    assert_eq!(
        node.measure(Axis::Across, None, &mut typesetter),
        (30.0, 30.0)
    );
    assert_eq!(
        node.measure(Axis::Down, None, &mut typesetter),
        (40.0, 40.0)
    );
}

#[test]
fn the_first_view_that_fits_its_room_shows_else_the_last() {
    let views = || {
        crate::view::first_fitting([
            empty::<()>().min_size(300.0, 20.0),
            empty::<()>().min_size(120.0, 20.0),
            empty::<()>().min_size(80.0, 20.0),
        ])
    };
    let shown = |width| {
        let node = laid_out(views(), width, 40.0);
        node.children
            .iter()
            .position(|child| node.shown.shows(child))
    };
    assert_eq!(shown(400.0), Some(0));
    assert_eq!(shown(200.0), Some(1));
    assert_eq!(shown(100.0), Some(2));
    assert_eq!(shown(50.0), Some(2), "the last when none fits");
}

#[test]
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "a kept view's maker takes what it is made of by reference"
)]
fn a_kept_view_is_made_again_only_once_what_it_is_made_of_changes() {
    thread_local! {
        static MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "memo takes fn(&D) -> View<M>"
    )]
    fn made(width: &f32) -> crate::View<()> {
        MADE.with(|made| made.set(made.get() + 1));
        empty()
            .min_size(*width, 10.0)
            .align(Align::Start, Align::Start)
    }
    fn taller(width: &f32) -> crate::View<()> {
        empty()
            .min_size(*width, 20.0)
            .align(Align::Start, Align::Start)
    }
    let mut node = laid_out(memo(30.0, made), 200.0, 100.0);
    let place = node.place;
    let mut update = |view| {
        node.update(view, &mut Vec::new());
        node.allocate(place, &mut Typesetter::default());
        places(&node)
    };
    assert_eq!(update(memo(30.0, made)), [(0.0, 0.0, 30.0, 10.0)]);
    assert_eq!(MADE.with(std::cell::Cell::get), 1, "made once");
    assert_eq!(update(memo(50.0, made)), [(0.0, 0.0, 50.0, 10.0)]);
    assert_eq!(MADE.with(std::cell::Cell::get), 2);
    assert_eq!(update(memo(50.0, taller)), [(0.0, 0.0, 50.0, 20.0)]);
}

#[test]
fn a_memoized_view_rebuilds_when_its_style_changes() {
    use meridian_style::{Choices, Scheme, Style};
    thread_local! {
        static STYLED_MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "memo takes fn(&D) -> View<M>"
    )]
    fn made(width: &f32) -> crate::View<()> {
        STYLED_MADE.with(|n| n.set(n.get() + 1));
        empty()
            .min_size(*width, 10.0)
            .align(Align::Start, Align::Start)
    }
    let light = Style::new(Choices::default());
    let dark = Style::new(Choices {
        scheme: Scheme::Dark,
        ..Choices::default()
    });
    let mut node = laid_out(memo(30.0, made).styled_in(&light), 200.0, 100.0);
    assert_eq!(STYLED_MADE.with(std::cell::Cell::get), 1);
    node.update(memo(30.0, made).styled_in(&light), &mut Vec::new());
    assert_eq!(STYLED_MADE.with(std::cell::Cell::get), 1);
    node.update(memo(30.0, made).styled_in(&dark), &mut Vec::new());
    assert_eq!(STYLED_MADE.with(std::cell::Cell::get), 2);
}

#[test]
fn a_lazy_popover_is_not_built_until_opened() {
    use std::rc::Rc;

    struct Host {
        built: Rc<std::cell::Cell<usize>>,
    }

    impl crate::Component for Host {
        type Message = ();
        fn update(&mut self, (): ()) {}
        fn view(&self, _: &crate::Context) -> Vec<crate::Surface<()>> {
            let counter = Rc::clone(&self.built);
            vec![crate::window(
                "main",
                crate::WindowOptions {
                    size: (200, 120),
                    ..crate::WindowOptions::default()
                },
                crate::button("Open").popover_on_press_lazy(
                    crate::Side::Bottom,
                    move || {
                        counter.set(counter.get() + 1);
                        crate::label("Popover Body")
                    },
                    None,
                ),
            )]
        }
    }

    let built = Rc::new(std::cell::Cell::new(0usize));
    let host_built = Rc::clone(&built);
    let mut driver = crate::testing::Driver::new(move |_| Host { built: host_built });
    assert_eq!(built.get(), 0, "lazy popover not built before press");
    assert!(!driver.shows("Popover Body"));
    driver.press("Open");
    assert_eq!(built.get(), 1, "lazy popover built once when opened");
    assert!(driver.shows("Popover Body"));
}

#[test]
fn a_view_tells_how_large_it_is_laid_out_once_each_time_that_changes() {
    let boxed = |width: f32| {
        crate::overlay![
            empty()
                .min_size(width, 10.0)
                .align(Align::Start, Align::Start)
                .on_sized(|width, height| (width, height))
        ]
    };
    let mut node = laid_out(boxed(30.0), 200.0, 100.0);
    let mut told = Vec::new();
    node.tell_laid_out(&mut told);
    node.tell_laid_out(&mut told);
    assert_eq!(told, [(30.0, 10.0)]);
    let place = node.place;
    node.update(boxed(50.0).into(), &mut Vec::new());
    node.allocate(place, &mut Typesetter::default());
    node.tell_laid_out(&mut told);
    assert_eq!(told, [(30.0, 10.0), (50.0, 10.0)]);
}

#[test]
fn a_view_tells_where_it_is_laid_out_on_its_surface_each_time_it_moves() {
    let boxed = |top: f32| {
        crate::column![
            empty().min_size(0.0, top),
            crate::overlay![
                empty()
                    .min_size(20.0, 10.0)
                    .align(Align::Start, Align::Start)
                    .on_placed(|placed| placed)
            ]
            .margin(Insets {
                left: 5.0,
                ..Insets::default()
            }),
        ]
    };
    let mut node = laid_out(boxed(30.0), 200.0, 100.0);
    let mut told = Vec::new();
    node.tell_laid_out(&mut told);
    node.tell_laid_out(&mut told);
    let at = |x, y| Placed {
        x,
        y,
        width: 20.0,
        height: 10.0,
    };
    assert_eq!(told, [at(5.0, 30.0)]);
    let place = node.place;
    node.update(boxed(40.0).into(), &mut Vec::new());
    node.allocate(place, &mut Typesetter::default());
    node.tell_laid_out(&mut told);
    assert_eq!(told, [at(5.0, 30.0), at(5.0, 40.0)]);
}

#[test]
fn a_view_takes_no_more_than_its_most_and_wraps_its_text_there() {
    let text = "Words enough to go on well past the most it is to take";
    let mut typesetter = Typesetter::default();
    let mut whole = Node::<()>::new(label(text).wrap().into());
    let (_, natural) = whole.measure(Axis::Across, None, &mut typesetter);
    assert!(natural > 200.0, "{natural}");
    let mut held = laid_out(
        crate::column![
            label::<()>(text)
                .wrap()
                .max_width(100.0)
                .margin(Insets::all(5.0))
        ],
        400.0,
        200.0,
    );
    assert_eq!(held.measure(Axis::Across, None, &mut typesetter).1, 110.0);
    let line = whole.measure(Axis::Down, None, &mut typesetter).1;
    assert_eq!(held.children[0].place.width, 100.0, "stretched no further");
    assert!(held.children[0].place.height > 2.0 * line, "wrapped");
}

#[test]
fn a_fixed_width_holds_whatever_is_in_it() {
    let name = "Screenshot_20230528_232533_long_name_without_spaces.png";
    let held = |width: fn(crate::View<()>) -> crate::View<()>| {
        let column = crate::column![label::<()>(name).wrap_words()].into();
        laid_out(width(column).align(Align::End, Align::Fill), 400.0, 200.0)
    };
    let stretched = held(|column| column.max_width(150.0));
    assert!(stretched.place.width > 150.0, "{}", stretched.place.width);
    let fixed = held(|column| column.fixed_width(150.0));
    assert_eq!(fixed.place.width, 150.0, "its width");
    assert_eq!(fixed.place.x, 250.0, "at the end");
    assert_eq!(
        fixed.children[0].place.width, 150.0,
        "what is in it laid out in it"
    );
}

#[test]
fn a_view_takes_its_share_of_the_room_across() {
    let node = laid_out(
        crate::overlay![
            empty::<()>().width_fraction(0.25),
            empty().width_fraction(0.5).align(Align::End, Align::Fill),
            empty().width_fraction(3.0),
        ],
        200.0,
        10.0,
    );
    let placed: Vec<(f32, f32)> = node
        .children
        .iter()
        .map(|child| (child.place.x, child.place.width))
        .collect();
    assert_eq!(placed, [(0.0, 50.0), (100.0, 100.0), (0.0, 200.0)]);
}

#[test]
fn a_view_cut_down_takes_no_more_and_lays_out_what_is_in_it_whole() {
    let node = laid_out(
        crate::column![
            empty::<()>().min_size(0.0, 10.0),
            crate::column![
                empty().min_size(0.0, 30.0),
                scroll(Axis::Down, empty().min_size(0.0, 100.0)).max_content_size(20.0),
            ]
            .visible_height(5.0),
            empty().min_size(0.0, 10.0),
        ],
        100.0,
        100.0,
    );
    assert_eq!(
        places(&node),
        [
            (0.0, 0.0, 100.0, 10.0),
            (0.0, 10.0, 100.0, 5.0),
            (0.0, 15.0, 100.0, 10.0)
        ]
    );
    assert_eq!(
        places(&node.children[1]),
        [(0.0, 0.0, 100.0, 30.0), (0.0, 30.0, 100.0, 20.0)]
    );
}

#[test]
fn wrap_box_flows_items_across_lines_and_fits_responsive_columns() {
    // Inline flow wrapping: 3 items of 80px with 10px gap in 200px width => 2 on line 1, 1 on line 2.
    let flow = crate::wrap_box![
        empty().min_size(80.0, 24.0),
        empty().min_size(80.0, 30.0),
        empty().min_size(80.0, 20.0),
    ]
    .grid_spacing(10.0, 8.0);
    let node = laid_out::<()>(flow, 200.0, 200.0);
    let places: Vec<_> = node.children.iter().map(|c| c.place).collect();
    assert!((places[0].x - 0.0).abs() < 0.01);
    assert!((places[0].y - 0.0).abs() < 0.01);
    assert!((places[1].x - 90.0).abs() < 0.01);
    assert!((places[1].y - 0.0).abs() < 0.01);
    assert!((places[2].x - 0.0).abs() < 0.01);
    assert!((places[2].y - 38.0).abs() < 0.01);

    // Height-for-width inside a vertical scroll container.
    let scrolled = scroll(
        Axis::Down,
        crate::wrap_box![
            empty().min_size(120.0, 40.0),
            empty().min_size(120.0, 40.0),
            empty().min_size(120.0, 40.0),
        ]
        .grid_spacing(10.0, 12.0)
        .item_width(120.0, 240.0),
    );
    let root = laid_out::<()>(scrolled, 300.0, 200.0);
    let wrapped = &root.children[0];
    // At 300px with min=120, gap=10: 2 columns of 145px each -> 2 rows = 40 + 12 + 40 = 92px.
    assert!((wrapped.children[0].place.width - 145.0).abs() < 0.01);
    assert!((wrapped.children[1].place.x - 155.0).abs() < 0.01);
    assert!((wrapped.children[2].place.y - 52.0).abs() < 0.01);
}
