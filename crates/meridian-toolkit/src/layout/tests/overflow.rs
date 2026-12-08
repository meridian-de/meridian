use meridian_text::Typesetter;

use super::{laid_out, places};
use crate::{
    WidgetLayout,
    tree::{Node, Place},
    view::{Align, Insets, centered_row, empty, row},
};

#[test]
fn the_middle_of_a_centred_row_moves_aside_for_an_end_it_would_cover() {
    let bar = |start: f32, end: f32, width: f32| {
        let node = laid_out(
            centered_row(
                empty::<()>()
                    .min_size(start, 10.0)
                    .align(Align::Start, Align::Center),
                empty()
                    .min_size(50.0, 10.0)
                    .align(Align::Center, Align::Center),
                empty().min_size(end, 10.0).align(Align::End, Align::Center),
            ),
            width,
            10.0,
        );
        places(&node)
            .iter()
            .map(|&(x, _, width, _)| (x, width))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        bar(100.0, 100.0, 600.0),
        [(0.0, 100.0), (275.0, 50.0), (500.0, 100.0)],
        "in the middle"
    );
    assert_eq!(
        bar(100.0, 300.0, 600.0),
        [(0.0, 100.0), (250.0, 50.0), (300.0, 300.0)],
        "beside the end"
    );
    assert_eq!(
        bar(300.0, 100.0, 600.0),
        [(0.0, 300.0), (300.0, 50.0), (500.0, 100.0)],
        "beside the start"
    );
}

fn crowded(width: f32) -> Node<Vec<usize>> {
    let piece = |rank: Option<u32>| {
        let piece = empty()
            .min_size(40.0, 10.0)
            .align(Align::Start, Align::Center);
        match rank {
            Some(rank) => piece.overflow_priority(rank),
            None => piece,
        }
    };
    let start = crate::row![
        piece(None),
        piece(Some(2)),
        piece(Some(0)),
        empty().min_size(20.0, 10.0).overflow_indicator(),
    ]
    .spacing(2.0)
    .on_overflow(|left| left)
    .align(Align::Start, Align::Center);
    let middle = empty()
        .min_size(50.0, 10.0)
        .align(Align::Center, Align::Center);
    let end = crate::row![piece(Some(1)), piece(None)]
        .spacing(2.0)
        .align(Align::End, Align::Center);
    laid_out(centered_row(start, middle, end), width, 10.0)
}

fn shown_in(node: &Node<Vec<usize>>, lane: usize) -> Vec<(f32, f32)> {
    node.children[lane]
        .children
        .iter()
        .filter(|child| !child.left_out)
        .map(|child| (child.place.x, child.place.width))
        .collect()
}

fn limited(width: f32) -> Vec<(f32, f32)> {
    let start = crate::row![
        empty::<()>().min_size(40.0, 10.0).overflow_priority(0),
        empty().min_size(40.0, 10.0),
    ]
    .spacing(2.0)
    .align(Align::Start, Align::Center);
    let middle =
        crate::view::first_fitting([empty().min_size(100.0, 10.0), empty().min_size(20.0, 10.0)])
            .shrink_limit(80.0);
    let end = empty()
        .min_size(40.0, 10.0)
        .align(Align::End, Align::Center);
    let node = laid_out(centered_row(start, middle, end), width, 10.0);
    node.children
        .iter()
        .map(|lane| (lane.place.x, lane.place.width))
        .collect()
}

#[test]
fn a_middle_keeps_its_limit_while_views_give_way_then_shrinks_past_its_least() {
    assert_eq!(
        limited(210.0),
        [(0.0, 82.0), (82.0, 88.0), (170.0, 40.0)],
        "all fit, the middle short of its natural"
    );
    assert_eq!(
        limited(180.0),
        [(0.0, 40.0), (40.0, 100.0), (140.0, 40.0)],
        "a view left so the middle keeps its limit"
    );
    assert_eq!(
        limited(80.0),
        [(0.0, 40.0), (40.0, 0.0), (40.0, 40.0)],
        "the ends keep what cannot leave"
    );
}

#[test]
fn what_holds_a_view_left_out_takes_only_the_room_of_those_left() {
    let pill = crate::overlay![
        crate::row![
            empty::<()>().min_size(40.0, 10.0).overflow_priority(0),
            empty().min_size(40.0, 10.0),
        ]
        .spacing(2.0)
    ];
    let end = crate::row![pill, empty().min_size(30.0, 10.0)]
        .spacing(2.0)
        .align(Align::End, Align::Center);
    let mut node = laid_out(centered_row(empty(), empty(), end), 114.0, 10.0);
    let mut typesetter = Typesetter::default();
    let mut pill = |width: f32| {
        let place = Place {
            width,
            ..node.place
        };
        node.allocate(place, &mut typesetter);
        node.children[2].children[0].place.width
    };
    assert_eq!(pill(114.0), 82.0);
    assert_eq!(pill(80.0), 40.0);
    assert_eq!(pill(114.0), 82.0, "back as it was");
}

#[test]
fn a_row_leaving_out_its_overflow_drops_the_last_that_give_way_and_brings_them_back() {
    let row = crate::row![
        empty::<()>().min_size(100.0, 10.0).expand_width(),
        empty().min_size(50.0, 10.0).overflow_priority(1),
        empty().min_size(50.0, 10.0).overflow_priority(1),
    ]
    .spacing(2.0)
    .leave_out_overflow();
    let mut node = laid_out(row, 204.0, 10.0);
    let mut typesetter = Typesetter::default();
    let mut shown = |width: f32| {
        let place = Place {
            width,
            ..node.place
        };
        node.allocate(place, &mut typesetter);
        node.children
            .iter()
            .map(|child| (!child.left_out).then_some(child.place.width))
            .collect::<Vec<_>>()
    };
    assert_eq!(shown(204.0), [Some(100.0), Some(50.0), Some(50.0)]);
    assert_eq!(
        shown(203.0),
        [Some(151.0), Some(50.0), None],
        "the last leaves, and the first takes its room"
    );
    assert_eq!(shown(152.0), [Some(100.0), Some(50.0), None]);
    assert_eq!(shown(151.0), [Some(151.0), None, None], "both leave");
    assert_eq!(
        shown(204.0),
        [Some(100.0), Some(50.0), Some(50.0)],
        "back as it was"
    );
}

#[test]
fn a_centred_row_short_of_room_leaves_out_what_gives_way_lowest_rank_first() {
    // 124 + 50 + 82 across at least.
    let roomy = crowded(256.0);
    assert_eq!(
        shown_in(&roomy, 0),
        [(0.0, 40.0), (42.0, 40.0), (84.0, 40.0)]
    );
    let mut told = Vec::new();
    let mut node = crowded(240.0);
    node.tell_laid_out(&mut told);
    assert_eq!(told, [vec![2]], "the lowest rank goes first");
    assert_eq!(
        shown_in(&node, 0),
        [(0.0, 40.0), (42.0, 40.0), (84.0, 20.0)],
        "what stands for it is in its place"
    );
    assert_eq!(shown_in(&node, 2).len(), 2);
    let node = crowded(200.0);
    assert_eq!(shown_in(&node, 0).len(), 3);
    assert_eq!(shown_in(&node, 2), [(0.0, 40.0)], "then the end's");
    let node = crowded(150.0);
    assert_eq!(shown_in(&node, 0), [(0.0, 40.0), (42.0, 20.0)]);
}

fn islands(width: f32) -> Node<Vec<usize>> {
    let piece = |rank: u32| {
        empty()
            .min_size(40.0, 10.0)
            .align(Align::Start, Align::Center)
            .overflow_priority(rank)
    };
    let island = |pieces: Vec<crate::View<Vec<usize>>>| {
        crate::overlay![
            row(pieces)
                .on_overflow(|left| left)
                .margin(Insets::all(2.0))
                .align(Align::Start, Align::Center)
        ]
        .collapse_when_empty()
    };
    let start = crate::row![
        island(vec![
            piece(1),
            empty().min_size(20.0, 10.0).overflow_indicator()
        ]),
        island(vec![piece(0), piece(2)]),
    ]
    .align(Align::Start, Align::Center);
    let end = empty()
        .min_size(40.0, 10.0)
        .align(Align::End, Align::Center);
    laid_out(centered_row(start, empty(), end), width, 10.0)
}

#[test]
fn rows_of_one_end_give_way_together_and_an_island_left_empty_collapses() {
    let shown = |node: &Node<Vec<usize>>| -> Vec<bool> {
        node.children[0]
            .children
            .iter()
            .map(|island| !island.left_out)
            .collect()
    };
    // 44 + 84 + 40 across at least.
    let roomy = islands(170.0);
    assert_eq!(shown(&roomy), [true, true]);
    assert!(roomy.children[0].children[0].children[0].children[1].left_out);
    let mut told = Vec::new();
    let mut node = islands(160.0);
    node.tell_laid_out(&mut told);
    assert_eq!(told, [vec![], vec![0]], "the lowest rank goes first");
    let first = &node.children[0].children[0].children[0];
    assert!(
        !first.children[1].left_out,
        "what stands for those left out shows in the other island"
    );
    let mut told = Vec::new();
    let mut node = islands(100.0);
    node.tell_laid_out(&mut told);
    assert_eq!(told, [vec![0], vec![0, 1]]);
    assert_eq!(shown(&node), [true, false], "the island left empty goes");
}

#[test]
fn what_stands_for_views_left_out_takes_no_room_while_none_are() {
    let node = laid_out(
        crate::row![
            empty::<()>().min_size(40.0, 10.0),
            empty().min_size(20.0, 10.0).overflow_indicator(),
        ]
        .spacing(2.0)
        .align(Align::Start, Align::Start),
        200.0,
        10.0,
    );
    assert!((node.place.width - 40.0).abs() < f32::EPSILON);
    assert!(node.children[1].left_out);
}
