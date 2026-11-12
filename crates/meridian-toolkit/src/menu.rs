//! Menus: a card of items in sections with a line between each, the items
//! filled under the pointer and gone through by Up and Down.

use meridian_style::{Style, Tier};
use xkbcommon::xkb::Keysym;

use crate::access::Role;
use crate::view::{
    Align, HEADING_FONT, Paint, Side, Sides, View, column, empty, icon, label, overlay, row,
};

const RADIUS: f32 = 36.0;
pub const PADDING: f32 = 12.0;
/// How tall an item is inside its padding, and how far its label is from
/// its ends and from its edges.
const ITEM: f32 = 32.0;
const ITEM_ENDS: f32 = 6.0;
const ITEM_SIDES: f32 = 12.0;
/// The mark of an item that is on, and the room kept for it before every
/// label once one item is a toggle.
const CHECK: f32 = 16.0;
const SPACING: f32 = 6.0;
const LINE: f32 = 0.12;
const LINE_ENDS: f32 = 4.0;
const FROM_POINT: (f32, f32) = (12.0, 8.0);
const LINE_SIDES: f32 = 6.0;
const ARROW_OPACITY: f32 = 0.3;

/// An item of a menu, telling its message as it is pressed.
pub struct MenuItem<M> {
    label: String,
    pressed: M,
    check: Option<bool>,
    widest: Option<f32>,
    opens: bool,
    sensitive: bool,
}

impl<M> MenuItem<M> {
    pub fn new(label: impl Into<String>, pressed: M) -> Self {
        Self {
            label: label.into(),
            pressed,
            check: None,
            widest: None,
            opens: false,
            sensitive: true,
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// A toggle, marked while `on`.
    #[must_use]
    pub fn checked(mut self, on: bool) -> Self {
        self.check = Some(on);
        self
    }

    /// One opening a submenu in the menu's place, as Right does while it
    /// has the focus: an arrow at its end says so.
    #[must_use]
    pub fn opens_submenu(mut self) -> Self {
        self.opens = true;
        self
    }

    /// Its label cut short with an ellipsis past `width`, as a long
    /// window title is.
    #[must_use]
    pub fn cut_short(mut self, width: f32) -> Self {
        self.widest = Some(width);
        self
    }

    /// Shown dimmed and not pressed while it is not `sensitive`.
    #[must_use]
    pub fn sensitive(mut self, sensitive: bool) -> Self {
        self.sensitive = sensitive;
        self
    }
}

/// `sections` with their labels cut short for a menu of them to be no
/// wider than `width`.
pub fn fitted<M>(width: f32, sections: Vec<Vec<MenuItem<M>>>) -> Vec<Vec<MenuItem<M>>> {
    let items = || sections.iter().flatten();
    let mut room = width - 2.0 * (PADDING + ITEM_SIDES);
    if items().any(|item| item.check.is_some()) {
        room -= CHECK + SPACING;
    }
    if items().any(|item| item.opens) {
        room -= CHECK + SPACING;
    }
    sections
        .into_iter()
        .map(|items| items.into_iter().map(|item| item.cut_short(room)).collect())
        .collect()
}

/// A menu of `sections`, those with no items left out, on a card of the
/// menu's tier; the first item has the focus as it opens, shown once the
/// keyboard is used.
pub fn menu<M: Clone + 'static>(
    style: &Style,
    sections: impl IntoIterator<Item = Vec<MenuItem<M>>>,
) -> View<M> {
    menu_card(
        style,
        column(rows(style, None, sections))
            .arrows()
            .role(Role::Menu),
    )
}

/// A menu as [`menu`] is, `head` over its `sections` in a section of its
/// own, as what an app has to show heads its icon's menu.
pub fn headed_menu<M: Clone + 'static>(
    style: &Style,
    head: View<M>,
    sections: impl IntoIterator<Item = Vec<MenuItem<M>>>,
) -> View<M> {
    menu_card(
        style,
        column(rows(style, Some(head), sections))
            .arrows()
            .role(Role::Menu),
    )
}

/// A menu shown in the place of the one an item of which opened it, as
/// [`menu`] is: `title` over its `sections`, on an item going back that
/// tells `back` as it is pressed, or as Left is struck in the submenu.
pub fn submenu<M: Clone + 'static>(
    style: &Style,
    title: impl Into<String>,
    back: M,
    sections: impl IntoIterator<Item = Vec<MenuItem<M>>>,
) -> View<M> {
    let left = back.clone();
    let rows = rows(style, Some(title_row(style, title.into(), back)), sections);
    menu_card(
        style,
        column(rows)
            .arrows()
            .role(Role::Menu)
            .on_key(move |keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Left).then(|| left.clone())
            }),
    )
}

fn rows<M: Clone + 'static>(
    style: &Style,
    first: Option<View<M>>,
    sections: impl IntoIterator<Item = Vec<MenuItem<M>>>,
) -> Vec<View<M>> {
    let sections: Vec<_> = sections
        .into_iter()
        .filter(|items| !items.is_empty())
        .collect();
    let indented = sections.iter().flatten().any(|item| item.check.is_some());
    let mut rows = Vec::new();
    let line = |at: usize| {
        empty()
            .least(0.0, 1.0)
            .fill(Paint::Current(LINE))
            .margin(Sides {
                top: LINE_ENDS,
                right: LINE_SIDES,
                bottom: LINE_ENDS,
                left: LINE_SIDES,
            })
            .key(("line", at))
    };
    let titled = first.is_some();
    rows.extend(first);
    for (at, items) in sections.into_iter().enumerate() {
        if at > 0 || titled {
            rows.push(line(at));
        }
        for item in items {
            rows.push(item_row(style, item, indented));
        }
    }
    if let Some(first) = rows.first_mut() {
        *first = std::mem::replace(first, empty()).autofocus();
    }
    rows
}

/// `content` on a card of the menu's tier, as menus are, for what opens
/// from a bar or a dock as they do.
pub fn menu_card<M: 'static>(style: &Style, content: View<M>) -> View<M> {
    overlay([content.margin(Sides::all(PADDING))])
        .radius(RADIUS)
        .part(style, Tier::Menu)
}

/// A point `at` on its surface with `menu` beside it, below it or above as
/// `downward` says, as a menu opened at the pointer: `dismissed` is told as
/// it is clicked away or Escape is struck on it.
pub fn menu_at<M: Clone + 'static>(
    at: (f32, f32),
    downward: bool,
    menu: View<M>,
    dismissed: M,
) -> View<M> {
    let (side, dy) = if downward {
        (Side::Bottom, FROM_POINT.1)
    } else {
        (Side::Top, -FROM_POINT.1)
    };
    let escaped = dismissed.clone();
    let menu = menu.on_key(move |keystroke| {
        (keystroke.pressed && keystroke.keysym == Keysym::Escape).then(|| escaped.clone())
    });
    empty()
        .least(1.0, 1.0)
        .align(Align::Start, Align::Start)
        .margin(Sides {
            top: at.1.round(),
            left: at.0.round(),
            ..Sides::default()
        })
        .popover(side, menu)
        .popover_align(Align::Start)
        .popover_offset(FROM_POINT.0, dy)
        .on_popover_dismissed(dismissed)
}

fn item_row<M: Clone + 'static>(style: &Style, item: MenuItem<M>, indented: bool) -> View<M> {
    let check = indented.then(|| {
        icon("object-select-symbolic", CHECK)
            .opacity(if item.check == Some(true) { 1.0 } else { 0.0 })
            .align(Align::Center, Align::Center)
    });
    let key = item.label.clone();
    let name = item.label.clone();
    let text = label(item.label);
    let text = match item.widest {
        Some(widest) => text.ellipsize().at_most(widest),
        None => text,
    };
    let arrow = item.opens.then(|| {
        icon("go-next-symbolic", CHECK)
            .opacity(ARROW_OPACITY)
            .align(Align::End, Align::Center)
            .expand(true, false)
    });
    let row = item_control(
        style,
        row(check
            .into_iter()
            .chain([text.align(Align::Start, Align::Center)])
            .chain(arrow))
        .spacing(SPACING),
    )
    .on_press(item.pressed.clone())
    .sensitive(item.sensitive)
    .accessible_name(name)
    .key(key);
    let row = match item.check {
        Some(on) => row.role(Role::MenuItemCheckBox).toggled(on),
        None => row.role(Role::MenuItem),
    };
    if !item.opens {
        return row;
    }
    let opened = item.pressed;
    row.on_key(move |keystroke| {
        (keystroke.pressed && keystroke.keysym == Keysym::Right).then(|| opened.clone())
    })
}

fn title_row<M: Clone + 'static>(style: &Style, title: String, back: M) -> View<M> {
    let key = ("title", title.clone());
    item_control(
        style,
        overlay([
            icon("go-previous-symbolic", CHECK)
                .opacity(ARROW_OPACITY)
                .align(Align::Start, Align::Center),
            label(title)
                .font(HEADING_FONT)
                .ellipsize()
                .align(Align::Center, Align::Center)
                .margin(Sides {
                    left: CHECK + SPACING,
                    right: CHECK + SPACING,
                    ..Sides::default()
                }),
        ]),
    )
    .on_press(back)
    .role(Role::MenuItem)
    .key(key)
}

fn item_control<M: 'static>(style: &Style, content: View<M>) -> View<M> {
    overlay([content.least(0.0, ITEM).margin(Sides {
        top: ITEM_ENDS,
        right: ITEM_SIDES,
        bottom: ITEM_ENDS,
        left: ITEM_SIDES,
    })])
    .radius(ITEM / 2.0 + ITEM_ENDS)
    .item_control(style, true)
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "sizes laid out from whole numbers")]
mod tests {
    use meridian_style::{Choices, Style};

    use super::{CHECK, ITEM_SIDES, MenuItem, PADDING, fitted, menu, submenu};
    use crate::{draw::drawn, view::Align};

    #[test]
    fn a_menu_fitted_to_a_width_is_no_wider_whatever_its_items() {
        let style = Style::new(Choices::default());
        let long = "An item whose label goes on much further than a menu is wide";
        let width = |sections: Vec<Vec<MenuItem<i32>>>| {
            let menu = menu(&style, fitted(260.0, sections)).align(Align::Start, Align::Start);
            drawn(menu, 1000.0, 200.0).place.width
        };
        assert_eq!(width(vec![vec![MenuItem::new(long, 0)]]), 260.0);
        assert_eq!(
            width(vec![
                vec![MenuItem::new(long, 0).checked(true)],
                vec![MenuItem::new(long, 1).opens_submenu()],
            ]),
            260.0
        );
    }

    #[test]
    fn an_item_cut_short_keeps_its_label_to_its_width() {
        let style = Style::new(Choices::default());
        let long = "A window whose title goes on and on, much further than a menu is wide";
        let width = |item: MenuItem<i32>| {
            let menu = menu(&style, [vec![item]]).align(Align::Start, Align::Start);
            drawn(menu, 1000.0, 200.0).place.width
        };
        let whole = width(MenuItem::new(long, 0));
        let cut = width(MenuItem::new(long, 0).cut_short(200.0));
        assert!(whole > 400.0, "{whole}");
        assert_eq!(cut, 200.0 + 2.0 * (ITEM_SIDES + PADDING));
    }

    #[test]
    fn sections_are_parted_by_lines_and_every_label_makes_room_for_a_check() {
        let style = Style::new(Choices::default());
        let node = drawn(
            menu(
                &style,
                [
                    vec![MenuItem::new("Minimize", 0)],
                    Vec::new(),
                    vec![MenuItem::new("Always on Top", 1).checked(true)],
                ],
            ),
            200.0,
            200.0,
        );
        let column = &node.children[0];
        assert_eq!(column.children.len(), 3, "an item, a line and an item");
        let item_height = column.children[0].place.height;
        assert_eq!(item_height, 44.0);
        assert_eq!(column.children[1].place.height, 1.0);
        for item in [&column.children[0], &column.children[2]] {
            let label = &item.children[0].children[1];
            assert_eq!(label.place.x, 22.0, "the label after the room for a check");
        }
    }

    #[test]
    fn a_submenu_heads_its_items_with_a_way_back_and_marks_those_opening_more() {
        let style = Style::new(Choices::default());
        let node = drawn(
            submenu(
                &style,
                "More",
                0,
                [vec![
                    MenuItem::new("Even more", 1).opens_submenu(),
                    MenuItem::new("Refresh", 2),
                ]],
            ),
            300.0,
            300.0,
        );
        let column = &node.children[0];
        assert_eq!(column.children.len(), 4, "the title, a line and two items");
        assert_eq!(column.children[1].place.height, 1.0);
        let title = &column.children[0].children[0];
        let (back, words) = (&title.children[0], &title.children[1]);
        assert_eq!(back.place.x, 0.0, "the arrow back at the start");
        let middle = words.place.x + words.place.width / 2.0;
        assert!((middle - title.place.width / 2.0).abs() < 0.5, "{middle}");
        let opening = &column.children[2];
        let arrow = &opening.children[0].children[1];
        let inner = opening.place.width - 2.0 * ITEM_SIDES;
        assert_eq!(
            arrow.place.x + arrow.place.width,
            inner,
            "its arrow at the end"
        );
        assert_eq!(arrow.place.width, CHECK);
        assert_eq!(column.children[3].children[0].children.len(), 1, "no arrow");
    }
}
