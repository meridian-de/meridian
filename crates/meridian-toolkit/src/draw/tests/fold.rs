use super::*;

#[test]
fn a_view_that_folds_opens_from_nothing_as_it_comes_into_a_drawn_one() {
    let mut canvas = Canvas::new(crate::column![folding(1)].into());
    canvas.draw(None);
    let edits = canvas.draw(Some(crate::column![folding(2), folding(1)].into()));
    let coming = group_of(&canvas.root.children[0]);
    assert_eq!(
        clip_and_opacity(&edits, coming),
        Some((0.0, 0.0)),
        "{edits:?}"
    );
    let gliding: Vec<_> = animations(&edits)
        .into_iter()
        .filter(|animation| animation.node == coming)
        .map(|animation| (animation.channel, animation.target))
        .collect();
    assert_eq!(
        gliding,
        [
            (Channel::Bounds, [0.0, 0.0, 200.0, 10.0]),
            (Channel::Opacity, [1.0, 0.0, 0.0, 0.0])
        ]
    );
    assert_eq!(canvas.draw(None), []);
}

#[test]
fn a_view_that_folds_is_there_at_once_on_a_surface_drawn_first() {
    let mut canvas = Canvas::new(crate::column![folding(1), folding(2)].into());
    let edits = canvas.draw(None);
    assert_eq!(animations(&edits), [], "{edits:?}");
    let first = group_of(&canvas.root.children[0]);
    assert_eq!(clip_and_opacity(&edits, first), Some((10.0, 1.0)));
}

#[test]
fn a_view_that_folds_folds_up_as_it_fades_out_when_taken_away() {
    let mut canvas = Canvas::new(crate::column![folding(1), folding(2)].into());
    canvas.draw(None);
    let leaving = group_of(&canvas.root.children[0]);
    let edits = canvas.draw(Some(crate::column![folding(2)].into()));
    let going: Vec<_> = animations(&edits)
        .into_iter()
        .filter(|animation| animation.node == leaving)
        .map(|animation| (animation.channel, animation.target))
        .collect();
    assert_eq!(
        going,
        [
            (Channel::Bounds, [0.0, 0.0, 200.0, 0.0]),
            (Channel::Opacity, [0.0; 4])
        ],
        "{edits:?}"
    );
    assert_eq!(canvas.draw(None), []);
}

#[test]
fn rows_unfolding_together_open_each_from_the_edge_of_the_one_above() {
    let mut canvas = Canvas::new(crate::column![folding(1), folding(9)].spacing(2.0).into());
    canvas.draw(None);
    let edits = canvas.draw(Some(
        crate::column![folding(1), folding(2), folding(3), folding(9)]
            .spacing(2.0)
            .into(),
    ));
    let second = group_of(&canvas.root.children[1]);
    let third = group_of(&canvas.root.children[2]);
    assert_eq!(sent_and_gliding_to(&edits, second), (Some(12.0), None));
    assert_eq!(
        sent_and_gliding_to(&edits, third),
        (Some(12.0), Some(24.0)),
        "{edits:?}"
    );
}

#[test]
fn rows_folding_away_together_go_each_with_the_edge_of_the_one_above() {
    let mut canvas = Canvas::new(
        crate::column![folding(1), folding(2), folding(3), folding(9)]
            .spacing(2.0)
            .into(),
    );
    canvas.draw(None);
    let second = group_of(&canvas.root.children[1]);
    let third = group_of(&canvas.root.children[2]);
    let edits = canvas.draw(Some(
        crate::column![folding(1), folding(9)].spacing(2.0).into(),
    ));
    let gliding_to = |node| sent_and_gliding_to(&edits, node).1;
    assert_eq!(gliding_to(second), None);
    assert_eq!(gliding_to(third), Some(12.0), "{edits:?}");
}

#[test]
fn a_row_unfolding_where_one_folds_away_opens_below_it() {
    let mut canvas = Canvas::new(crate::column![folding(1), folding(9)].into());
    canvas.draw(None);
    let leaving = group_of(&canvas.root.children[0]);
    let edits = canvas.draw(Some(crate::column![folding(2), folding(9)].into()));
    let coming = group_of(&canvas.root.children[0]);
    assert_eq!(sent_and_gliding_to(&edits, coming), (Some(10.0), Some(0.0)));
    assert_eq!(sent_and_gliding_to(&edits, leaving).1, None, "{edits:?}");
}

#[test]
fn expander_row_and_search_bar_animate_disclosure() {
    let view = |open: bool| -> View<()> {
        crate::column![
            crate::search_bar(open, crate::search_entry("", "Find", |_| ())).key("search"),
            crate::expander_row("Details", [crate::list_row("Item")])
                .on_expand(open, ())
                .key("exp"),
        ]
        .into()
    };
    let mut canvas = Canvas::new(view(false));
    let _ = canvas.draw(None);

    let opened = canvas.draw(Some(view(true)));
    assert!(
        opened.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 90.0)
        ),
        "expander chevron rotates to 90 degrees"
    );
    let unfolds = opened
        .iter()
        .filter(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds))
        .count();
    assert!(
        unfolds >= 2,
        "both search_bar and expander body unfold clip bounds: got {unfolds}"
    );

    let closed = canvas.draw(Some(view(false)));
    assert!(
        closed.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 0.0)
        ),
        "expander chevron rotates back to 0 degrees"
    );
    assert!(
        closed.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds && a.target[3] == 0.0)
        ),
        "closing search_bar and expander folds clip height to 0"
    );
}

#[test]
fn animated_card_list_unfolds_inserted_rows_and_folds_removed_rows() {
    let list = |keys: &[&str]| -> View<()> {
        crate::card_list(keys.iter().map(|&k| crate::list_row(k).key(k)))
            .animated()
            .into()
    };
    let mut canvas = Canvas::new(list(&["a", "b"]));
    let _ = canvas.draw(None);

    let added = canvas.draw(Some(list(&["a", "b", "c"])));
    assert!(
        added
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds)),
        "inserted row unfolds clip bounds"
    );

    let removed = canvas.draw(Some(list(&["a", "c"])));
    assert!(
        removed.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds && a.target[3] == 0.0)
        ),
        "removed row folds clip height to 0"
    );
}

#[test]
fn uncontrolled_expander_row_rotates_chevron_and_folds_body() {
    let view = || -> View<()> {
        crate::expander_row("Details", [crate::list_row("Item")])
            .key("exp")
            .into()
    };
    let mut canvas = Canvas::new(view());
    let _ = canvas.draw(None);
    let header_id = crate::input::id_of(&canvas.root.children[0]).expect("header drawn");
    assert_eq!(canvas.root.children[0].expander_open(), Some(false));

    assert!(canvas.root.toggle_expand(header_id));
    assert_eq!(canvas.root.children[0].expander_open(), Some(true));
    let opened = canvas.draw(None);
    assert!(
        opened.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 90.0)
        ),
        "uncontrolled chevron rotates to 90 degrees"
    );
    assert!(
        opened
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds)),
        "uncontrolled body unfolds clip height"
    );

    assert!(canvas.root.toggle_expand(header_id));
    assert_eq!(canvas.root.children[0].expander_open(), Some(false));
    let closed = canvas.draw(None);
    assert!(
        closed.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 0.0)
        ),
        "uncontrolled chevron rotates back to 0 degrees"
    );
    assert!(
        closed.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds && a.target[3] == 0.0)
        ),
        "uncontrolled body folds clip height to 0"
    );
}

#[test]
fn search_bar_and_revealer_glide_siblings_below_on_open_and_close() {
    let view = |open: bool| -> View<()> {
        crate::column![
            crate::search_bar(open, crate::search_entry("", "Find", |_| ())).key("search"),
            label("Below").key("below"),
        ]
        .into()
    };
    let mut canvas = Canvas::new(view(false));
    let _ = canvas.draw(None);
    let below_id = group_of(&canvas.root.children[1]);

    let opened = canvas.draw(Some(view(true)));
    assert!(
        animations(&opened).iter().any(|a| {
            a.node == below_id && a.channel == Channel::Translation && a.target[1] > 0.0
        }),
        "opening search_bar glides sibling below instead of snapping"
    );

    canvas.now += Duration::from_millis(Spring::SWIFT.settled_millis() + 10);
    let _ = canvas.draw(None);

    let closed = canvas.draw(Some(view(false)));
    assert!(
        animations(&closed).iter().any(|a| {
            a.node == below_id && a.channel == Channel::Translation && a.target[1] == 0.0
        }),
        "closing search_bar glides sibling back up instead of snapping"
    );
}

#[test]
fn animated_card_list_glides_outer_card_bounds_and_expander_siblings() {
    let list = |expanded: bool, third: bool| -> View<()> {
        let mut rows: Vec<View<()>> = vec![
            crate::expander_row("Section", [crate::list_row("Nested")])
                .on_expand(expanded, ())
                .key("exp")
                .into(),
            crate::list_row("Second").key("second").into(),
        ];
        if third {
            rows.push(crate::list_row("Third").key("third").into());
        }
        crate::column![crate::card_list(rows).animated().key("card")].into()
    };
    let mut canvas = Canvas::new(list(false, false));
    let _ = canvas.draw(None);
    let card = &canvas.root.children[0];
    let card_bg = card.sent.background.as_ref().expect("card bg").0;
    let second_group = group_of(&card.children[1]);

    let expanded = canvas.draw(Some(list(true, false)));
    assert!(
        animations(&expanded)
            .iter()
            .any(|a| a.node == card_bg && a.channel == Channel::Bounds),
        "expanding ExpanderRow glides outer CardList background bounds"
    );
    assert!(
        animations(&expanded)
            .iter()
            .any(|a| a.node == second_group && a.channel == Channel::Translation),
        "expanding ExpanderRow glides sibling row below"
    );

    canvas.now += Duration::from_millis(Spring::SWIFT.settled_millis() + 10);
    let _ = canvas.draw(None);

    let added = canvas.draw(Some(list(true, true)));
    assert!(
        animations(&added)
            .iter()
            .any(|a| a.node == card_bg && a.channel == Channel::Bounds),
        "inserting row into animated CardList glides outer card background bounds"
    );
}

#[test]
fn holds_folds_short_circuits_non_folding_and_steady_scroll_subtrees() {
    let plain_view = || -> View<()> {
        crate::scroll(
            crate::Axis::Down,
            crate::column![
                label("One").min_size(100.0, 40.0),
                label("Two").min_size(100.0, 40.0),
                label("Three").min_size(100.0, 40.0),
            ],
        )
        .into()
    };
    let mut plain = Canvas::new(plain_view());
    let _ = plain.draw(None);
    assert!(!plain.root.holds.folds);
    plain.root.sent.subtree_clean = false;
    assert_eq!(
        crate::draw::animate::mark_starting_folds(&mut plain.root),
        None
    );
    assert_eq!(plain.root.sent.starting_fold, None);

    // Tree containing a closed search_bar above a scrolling list keeps
    // holds.folds true on the root while short-circuiting the scroll content
    // and reporting no starting fold during steady scrolling.
    let mixed_view = |open: bool| -> View<()> {
        crate::column![
            crate::search_bar(open, crate::search_entry("", "Find", |_| ())).key("search"),
            crate::scroll(
                crate::Axis::Down,
                crate::column![
                    label("A").min_size(100.0, 60.0),
                    label("B").min_size(100.0, 60.0),
                    label("C").min_size(100.0, 60.0),
                ],
            )
            .key("list"),
        ]
        .into()
    };
    let mut mixed = Canvas::new(mixed_view(false));
    let _ = mixed.draw(None);
    assert!(!mixed.root.holds.folds);

    // Opening the search bar marks a starting fold and animates.
    let opened = mixed.draw(Some(mixed_view(true)));
    assert!(
        opened
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds)),
        "opening search_bar still triggers fold animation"
    );
    assert_eq!(mixed.root.sent.starting_fold, None);
    assert!(mixed.root.holds.folds);
    assert!(!mixed.root.children[1].holds.folds);

    // Steady scroll frame with the open folding bar present reports no starting fold.
    if let crate::tree::Shown::Scroll(scrolled) = &mut mixed.root.children[1].shown {
        scrolled.offset = 24.0;
    }
    mixed.root.sent.subtree_clean = false;
    mixed.root.children[1].sent.subtree_clean = false;
    assert_eq!(
        crate::draw::animate::mark_starting_folds(&mut mixed.root),
        None
    );
    assert_eq!(mixed.root.sent.starting_fold, None);
    let _ = mixed.draw(None);

    // Closing the search bar folds via departing even after the child leaves.
    let closed = mixed.draw(Some(mixed_view(false)));
    assert!(
        closed.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds && a.target[3] == 0.0)
        ),
        "closing search_bar still folds clip height to 0"
    );
}
