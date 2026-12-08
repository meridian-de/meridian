use meridian_text::{Font, Typesetter};

use super::laid_out;
use crate::{
    WidgetLayout,
    tree::{Node, Place},
    view::{Align, Axis, empty, label},
};

#[test]
fn an_ellipsized_label_takes_less_than_its_text() {
    let mut typesetter = Typesetter::default();
    let mut whole = Node::<()>::new(label("Something long to cut short").into());
    let mut cut = Node::<()>::new(label("Something long to cut short").ellipsize().into());
    let (least, natural) = whole.measure(Axis::Across, None, &mut typesetter);
    assert_eq!(least, natural);
    let (least, cut_natural) = cut.measure(Axis::Across, None, &mut typesetter);
    assert_eq!(cut_natural, natural);
    assert!(least > 0.0 && least < natural / 4.0);
}

#[test]
fn a_label_cut_in_its_middle_keeps_the_end_of_its_text() {
    let mut typesetter = Typesetter::default();
    let text = "a-file-whose-name-is-much-too-long.pdf";
    let natural = Node::<()>::new(label(text).into())
        .measure(Axis::Across, None, &mut typesetter)
        .1;
    let mut last = |view: crate::View<()>, room: f32| {
        let mut node = Node::<()>::new(view);
        node.allocate(
            Place {
                x: 0.0,
                y: 0.0,
                width: room,
                height: 20.0,
            },
            &mut typesetter,
        );
        match &node.shown {
            crate::tree::Shown::Label(text) => text
                .shown()
                .and_then(|shown| shown.runs.last()?.glyphs.last().map(|glyph| glyph.id)),
            _ => unreachable!("a label"),
        }
    };
    let whole = last(label(text).ellipsize().into(), natural - 1.0);
    let middle = last(label(text).ellipsize_in_middle().into(), natural / 2.0);
    let end = last(label(text).ellipsize().into(), natural / 2.0);
    let ends_in = |cut: &str| {
        let set = Typesetter::default().set(cut, &Font::BODY, None);
        set.runs.last()?.glyphs.last().map(|glyph| glyph.id)
    };
    assert_eq!(middle, ends_in("f"));
    assert_eq!(end, ends_in("…"));
    assert_eq!(whole, end, "cut at its end by a pixel");
}

#[test]
fn a_wrapped_label_is_as_tall_as_its_lines_at_the_width_it_is_given() {
    let mut typesetter = Typesetter::default();
    let text = "one one one one one one";
    let mut line = Node::<()>::new(label("one").into());
    let (width, _) = line.measure(Axis::Across, None, &mut typesetter);
    let (height, _) = line.measure(Axis::Down, None, &mut typesetter);
    let mut wrapped = Node::<()>::new(label(text).wrap().into());
    let (least, natural) = wrapped.measure(Axis::Across, None, &mut typesetter);
    assert!(least <= width && natural > 4.0 * width, "{least} {natural}");
    let (tall, _) = wrapped.measure(Axis::Down, Some(width + 1.0), &mut typesetter);
    assert!(
        (tall - 6.0 * height).abs() <= 1.0,
        "{tall} for {height} a line"
    );
    let (wide, _) = wrapped.measure(Axis::Down, Some(natural), &mut typesetter);
    assert_eq!(wide, height);

    let node = laid_out(
        crate::column![label::<()>(text).max_lines(2), empty()],
        width + 1.0,
        200.0,
    );
    assert!((node.children[0].place.height - 2.0 * height).abs() <= 1.0);
    assert!(node.children[1].place.y < 3.0 * height);
}

#[test]
fn a_wrapped_label_narrower_than_its_room_is_as_tall_as_its_lines_at_its_own_width() {
    let text = "one one one one one one";
    let mut node = laid_out(
        crate::column![
            label::<()>(text)
                .wrap()
                .max_text_width(60.0)
                .align(Align::Center, Align::Start),
            empty(),
        ],
        200.0,
        200.0,
    );
    let (height, below) = (node.children[0].place.height, node.children[1].place.y);
    let crate::tree::Shown::Label(text) = &mut node.children[0].shown else {
        unreachable!()
    };
    let lines = text.shown().map_or(0.0, |set| set.height).ceil();
    assert!(lines > 0.0);
    assert_eq!((height, below), (lines, lines));
}

#[test]
fn pages_are_as_tall_as_their_text_wraps_at_their_width() {
    let mut typesetter = Typesetter::default();
    let mut line = Node::<()>::new(label("one").into());
    let (width, _) = line.measure(Axis::Across, None, &mut typesetter);
    let (height, _) = line.measure(Axis::Down, None, &mut typesetter);
    let text = "one one one";
    let node = laid_out(
        crate::column![
            crate::view::carousel(Axis::Across, [label::<()>(text).wrap().into(), empty()]),
            empty(),
        ],
        width + 1.0,
        200.0,
    );
    let tall = node.children[0].place.height;
    assert!(
        (tall - 3.0 * height).abs() <= 1.0,
        "{tall} for {height} a line"
    );
}

#[test]
fn a_label_asks_for_no_more_than_it_takes_at_most_unless_it_cannot_be_narrower() {
    let mut typesetter = Typesetter::default();
    let text = "a long line of text to cut short";
    let mut measured =
        |view: crate::view::View<()>| Node::new(view).measure(Axis::Across, None, &mut typesetter);
    let (_, whole) = measured(label(text).into());
    assert!(whole > 100.0);
    assert_eq!(
        measured(label(text).ellipsize().max_text_width(100.0).into()).1,
        100.0
    );
    assert_eq!(
        measured(label("short").ellipsize().max_text_width(1000.0).into()),
        { measured(label("short").ellipsize().into()) }
    );
    // Neither cut short nor wrapped, it takes all of its line.
    assert_eq!(
        measured(label(text).max_text_width(100.0).into()),
        (whole, whole)
    );
}

#[test]
fn a_fitting_label_is_as_large_as_it_may_be_unless_it_is_wider_than_high() {
    let mut typesetter = Typesetter::default();
    let mut font = |text: &str| {
        let mut node = Node::<()>::new(label(text).shrink_to_fit(40.0).into());
        let (width, _) = node.measure(Axis::Across, None, &mut typesetter);
        let (height, _) = node.measure(Axis::Down, None, &mut typesetter);
        match &node.shown {
            crate::tree::Shown::Label(text) => (text.font.pixels(), width, height),
            _ => unreachable!("a label"),
        }
    };
    let (narrow, _, _) = font("J");
    assert_eq!(narrow, 40.0);
    let (wide, width, height) = font("WWWW");
    assert!(wide < 40.0, "{wide}");
    assert!(
        (width - 40.0 * height / wide).abs() <= 2.0,
        "{width} wide, {height} high"
    );
}

#[test]
fn selectable_label_measures_natural_width_and_wraps() {
    let mut typesetter = Typesetter::default();
    let plain = Node::<()>::new(label("Meridian selectable text").into())
        .measure(Axis::Across, None, &mut typesetter)
        .1;
    let selectable = Node::<()>::new(label("Meridian selectable text").selectable().into())
        .measure(Axis::Across, None, &mut typesetter)
        .1;
    assert!((plain - selectable).abs() <= 2.0, "{plain} vs {selectable}");

    let wrapped = label("one two three four five six seven eight")
        .wrap()
        .selectable();
    let mut node = Node::<()>::new(wrapped.into());
    let one_line = node.measure(Axis::Down, Some(600.0), &mut typesetter).1;
    let multi = node.measure(Axis::Down, Some(60.0), &mut typesetter).1;
    assert!(multi > one_line * 1.5, "{one_line} vs {multi}");
}
