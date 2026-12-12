//! Menus: a card of items in sections with a line between each, the items
//! filled under the pointer and gone through by Up and Down.

use meridian_motion::Spring;
use meridian_style::{Color, Tier};
use meridian_text::Font;
use xkbcommon::xkb::Keysym;

use crate::access::Role;
use crate::view::{
    Align, Axis, Insets, IntoView, Length, Paint, Side, Sink, View, Widget, WidgetAccess,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, column, empty, icon,
    label, scroll,
};

pub(crate) const RADIUS: f32 = 14.5;
/// Inner padding around a menu card's items, in logical pixels.
pub const PADDING: f32 = 5.0;
/// How tall an item is, and how far its label is from its ends. Its
/// corners bend over as far as the card's less the padding.
pub(crate) const ITEM: f32 = 32.0;
pub(crate) const ITEM_SIDES: f32 = 10.0;
const ITEM_TOUCH: f32 = 44.0;
/// The mark of an item that is on, and the room kept for it before every
/// label once one item is checked.
pub(crate) const CHECK: f32 = 16.0;
/// Diameter of a leading color swatch before an item's label.
pub(crate) const SWATCH: f32 = 10.0;
pub(crate) const SPACING: f32 = 6.0;
pub(crate) const LINE: f32 = 0.1;
pub(crate) const LINE_ENDS: f32 = 4.0;
pub(crate) const FROM_POINT: (f32, f32) = (12.0, 8.0);
/// Clearance for a menu opened from touch so the card clears the fingertip.
pub(crate) const FROM_POINT_TOUCH: (f32, f32) = (12.0, 28.0);

pub(crate) fn from_point_for(touch: bool) -> (f32, f32) {
    if touch { FROM_POINT_TOUCH } else { FROM_POINT }
}
pub(crate) const LINE_SIDES: f32 = 0.0;
pub(crate) const ARROW_OPACITY: f32 = 0.3;

/// An item of a menu, telling its message as it is pressed.
#[must_use]
pub struct MenuItem<M> {
    label: String,
    pressed: Sink<M>,
    check: Option<bool>,
    swatch: Option<Color>,
    widest: Option<f32>,
    opens: bool,
    submenu: Option<Vec<Vec<MenuItem<M>>>>,
    inline_submenu: bool,
    leading: Option<View<M>>,
    shortcut: Option<String>,
    enabled: bool,
    heading: bool,
    destructive: bool,
    strip: Option<Vec<MenuItem<M>>>,
}

impl<M> MenuItem<M> {
    /// Transforms the message produced by this item and any nested submenu or
    /// strip items using `told`.
    pub fn map<N: 'static>(self, told: impl Fn(M) -> N + 'static) -> MenuItem<N>
    where
        M: 'static,
    {
        let told: std::rc::Rc<dyn Fn(M) -> N> = std::rc::Rc::new(told);
        self.mapped(&told)
    }

    pub(crate) fn mapped<N: 'static>(self, told: &std::rc::Rc<dyn Fn(M) -> N>) -> MenuItem<N>
    where
        M: 'static,
    {
        MenuItem {
            label: self.label,
            pressed: match self.pressed {
                Sink::Tell(message) => Sink::Tell(told(message)),
                Sink::Run(run) => Sink::Run(run),
            },
            check: self.check,
            swatch: self.swatch,
            widest: self.widest,
            opens: self.opens,
            submenu: self.submenu.map(|sections| {
                sections
                    .into_iter()
                    .map(|items| items.into_iter().map(|item| item.mapped(told)).collect())
                    .collect()
            }),
            inline_submenu: self.inline_submenu,
            leading: self.leading.map(|view| view.mapped(told)),
            shortcut: self.shortcut,
            enabled: self.enabled,
            heading: self.heading,
            destructive: self.destructive,
            strip: self
                .strip
                .map(|items| items.into_iter().map(|item| item.mapped(told)).collect()),
        }
    }

    /// Creates a menu item labeled `label` that sends `pressed` when activated.
    pub fn new(label: impl Into<String>, pressed: M) -> Self {
        Self::with_sink(label, Sink::Tell(pressed))
    }

    /// A non-interactive dimmed section heading inside a menu, skipped by
    /// keyboard focus and pointer clicks.
    pub fn heading(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            pressed: Sink::Run(std::rc::Rc::new(|| {})),
            check: None,
            swatch: None,
            widest: None,
            opens: false,
            submenu: None,
            inline_submenu: false,
            leading: None,
            shortcut: None,
            enabled: false,
            heading: true,
            destructive: false,
            strip: None,
        }
    }

    /// A compact horizontal strip of items (such as emoji reactions or icon
    /// actions) rendered side-by-side inside a menu section.
    pub fn strip(items: impl IntoIterator<Item = MenuItem<M>>) -> Self {
        Self {
            label: String::new(),
            pressed: Sink::Run(std::rc::Rc::new(|| {})),
            check: None,
            swatch: None,
            widest: None,
            opens: false,
            submenu: None,
            inline_submenu: false,
            leading: None,
            shortcut: None,
            enabled: true,
            heading: false,
            destructive: false,
            strip: Some(items.into_iter().collect()),
        }
    }

    /// An item that opens a submenu of `sections` as a cascading child popup
    /// beside the item (or in place while the app is used by touch) without
    /// requiring submenu state in the component.
    pub fn submenu(
        label: impl Into<String>,
        sections: impl IntoIterator<Item = impl IntoIterator<Item = MenuItem<M>>>,
    ) -> Self {
        Self {
            label: label.into(),
            pressed: Sink::Run(std::rc::Rc::new(|| {})),
            check: None,
            swatch: None,
            widest: None,
            opens: true,
            submenu: Some(
                sections
                    .into_iter()
                    .map(|section| section.into_iter().collect())
                    .collect(),
            ),
            inline_submenu: false,
            leading: None,
            shortcut: None,
            enabled: true,
            heading: false,
            destructive: false,
            strip: None,
        }
    }

    /// An item that opens a submenu of `sections` in place inside the same
    /// menu card with a back row at its top.
    pub fn inline_submenu(
        label: impl Into<String>,
        sections: impl IntoIterator<Item = impl IntoIterator<Item = MenuItem<M>>>,
    ) -> Self {
        Self {
            inline_submenu: true,
            ..Self::submenu(label, sections)
        }
    }

    pub(crate) fn with_sink(label: impl Into<String>, pressed: Sink<M>) -> Self {
        Self {
            label: label.into(),
            pressed,
            check: None,
            swatch: None,
            widest: None,
            opens: false,
            submenu: None,
            inline_submenu: false,
            leading: None,
            shortcut: None,
            enabled: true,
            heading: false,
            destructive: false,
            strip: None,
        }
    }

    /// Returns the item's display label.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// A toggle, marked while `on`.
    pub fn checked(mut self, on: bool) -> Self {
        self.check = Some(on);
        self
    }

    /// A leading color dot shown before the label.
    pub fn swatch(mut self, color: Color) -> Self {
        self.swatch = Some(color);
        self
    }

    /// A custom leading view shown before the label.
    pub fn leading(mut self, view: impl IntoView<M>) -> Self {
        self.leading = Some(view.into());
        self
    }

    /// Displays a dimmed keyboard shortcut hint at the trailing end of the item
    /// (parsed as an accelerator such as `"<Control>c"` when valid, or shown
    /// verbatim otherwise).
    pub fn shortcut(mut self, accelerator: impl Into<String>) -> Self {
        self.shortcut = Some(accelerator.into());
        self
    }

    /// One opening a submenu in the menu's place, as Right does while it
    /// has the focus: an arrow at its end says so.
    pub fn opens_submenu(mut self) -> Self {
        self.opens = true;
        self
    }

    /// Its label cut short with an ellipsis past `width`, as a long
    /// window title is.
    pub fn cut_short(mut self, width: impl Into<Length>) -> Self {
        self.widest = Some(width.into().0);
        self
    }

    /// Shown dimmed and not pressed while not `enabled`.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Marks the item as destructive, coloring its label in destructive red.
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}

/// `sections` with their labels cut short for a menu of them to be no
/// wider than `width`.
pub fn fitted<M>(
    width: impl Into<Length>,
    sections: impl IntoIterator<Item = impl IntoIterator<Item = MenuItem<M>>>,
) -> Vec<Vec<MenuItem<M>>> {
    let width = width.into().0;
    let sections: Vec<Vec<MenuItem<M>>> = sections
        .into_iter()
        .map(|section| section.into_iter().collect())
        .collect();
    let items = || sections.iter().flatten();
    let mut room = width - 2.0 * (PADDING + ITEM_SIDES);
    if items().any(|item| item.check == Some(true)) {
        room -= CHECK + SPACING;
    }
    if items().any(|item| item.swatch.is_some()) {
        room -= SWATCH + SPACING;
    }
    if items().any(|item| item.opens) {
        room -= CHECK + SPACING;
    }
    sections
        .into_iter()
        .map(|items| {
            items
                .into_iter()
                .map(|mut item| {
                    if item.strip.is_some() {
                        return item;
                    }
                    item.submenu = item.submenu.map(|sub| fitted(width, sub));
                    item.cut_short(room)
                })
                .collect()
        })
        .collect()
}

fn uses_inline_submenu<M>(sections: &[Vec<MenuItem<M>>]) -> bool {
    sections.iter().flatten().any(|item| {
        let Some(sub) = &item.submenu else {
            return false;
        };
        item.inline_submenu || crate::density::touch_density() || uses_inline_submenu(sub)
    })
}

enum LeadingRow<M> {
    Header(View<M>),
    Title(View<M>),
}

/// A menu of `sections`, those with no items left out, on a card of the
/// menu's tier; the first item has the focus as it opens, shown once the
/// keyboard is used.
#[track_caller]
pub fn menu<M: Clone + 'static>(
    sections: impl IntoIterator<Item = impl IntoIterator<Item = MenuItem<M>>>,
) -> View<M> {
    let sections: Vec<Vec<MenuItem<M>>> = sections
        .into_iter()
        .map(|section| section.into_iter().collect())
        .collect();
    if uses_inline_submenu(&sections) {
        return menu_card(scrolled(owned_menu_pages(None, None, sections)));
    }
    menu_card(scrolled(
        column(rows(None, sections))
            .arrow_navigation()
            .role(Role::Menu),
    ))
}

/// A menu as [`menu`] is, `head` over its `sections` in a section of its
/// own, as what an app has to show heads its icon's menu.
#[track_caller]
pub fn headed_menu<M: Clone + 'static>(
    head: impl IntoView<M>,
    sections: impl IntoIterator<Item = impl IntoIterator<Item = MenuItem<M>>>,
) -> View<M> {
    let head = Some(LeadingRow::Header(head.into()));
    let sections: Vec<Vec<MenuItem<M>>> = sections
        .into_iter()
        .map(|section| section.into_iter().collect())
        .collect();
    if uses_inline_submenu(&sections) {
        return menu_card(scrolled(owned_menu_pages(head, None, sections)));
    }
    menu_card(scrolled(
        column(rows(head, sections))
            .arrow_navigation()
            .role(Role::Menu),
    ))
}

#[track_caller]
fn owned_menu_pages<M: Clone + 'static>(
    first: Option<LeadingRow<M>>,
    on_left: Option<M>,
    sections: Vec<Vec<MenuItem<M>>>,
) -> View<M> {
    let mut pages: Vec<View<M>> = Vec::new();
    build_owned_page(&mut pages, 0, None, first, on_left, sections);
    crate::view::owned_stack(0_usize, pages)
        .slide(Spring::QUICK, crate::view::Axis::Across)
        .into()
}

#[track_caller]
fn build_owned_page<M: Clone + 'static>(
    pages: &mut Vec<View<M>>,
    id: usize,
    parent: Option<usize>,
    first: Option<LeadingRow<M>>,
    on_left: Option<M>,
    sections: Vec<Vec<MenuItem<M>>>,
) {
    let slot = pages.len();
    pages.push(empty());
    let built_rows = build_rows(first, sections, |item, indented, swatched, slot, sub| {
        let child_id = pages.len();
        let title = item.label.clone();
        let row = submenu_trigger_row(item, indented, swatched, slot, child_id);
        let back = LeadingRow::Title(title_row_switch(title, id));
        build_owned_page(pages, child_id, Some(id), Some(back), None, sub);
        row
    });
    let mut page: View<M> = column(built_rows)
        .arrow_navigation()
        .role(Role::Menu)
        .key(id)
        .into();
    if let Some(parent_id) = parent {
        page.handlers_mut()
            .key_switch
            .push((Keysym::Left, crate::view::Key::of(parent_id)));
    } else if let Some(left) = on_left {
        page = page.on_key(move |keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Left).then(|| left.clone())
        });
    }
    pages[slot] = page;
}

#[track_caller]
fn submenu_trigger_row<M: Clone + 'static>(
    item: MenuItem<M>,
    indented: bool,
    swatched: bool,
    slot: (usize, usize),
    target_page: usize,
) -> View<M> {
    let check = indented.then(|| {
        icon("object-select-symbolic", CHECK)
            .opacity(if item.check == Some(true) { 1.0 } else { 0.0 })
            .align(Align::Center, Align::Center)
    });
    let dot = swatched.then(|| swatch_view(item.swatch));
    let leading = item.leading.map(|v| v.align(Align::Center, Align::Center));
    let key = ("item", slot, item.label.clone());
    let name = item.label.clone();
    let text = label(item.label);
    let text = if item.destructive {
        text.color(crate::paint::DESTRUCTIVE_TEXT)
    } else {
        text
    };
    let text = match item.widest {
        Some(widest) => text.ellipsize().max_text_width(widest),
        None => text,
    };
    let arrow = icon("go-next-symbolic", CHECK)
        .opacity(ARROW_OPACITY)
        .align(Align::End, Align::Center)
        .expand_width();
    let mut row = item_control(
        crate::row![
            ..check,
            ..dot,
            ..leading,
            text.align(Align::Start, Align::Center),
            arrow
        ]
        .spacing(SPACING)
        .into(),
    )
    .enabled(item.enabled)
    .accessible_name(name)
    .role(Role::MenuItem)
    .key(key);
    let target = crate::view::Key::of(target_page);
    let handlers = row.handlers_mut();
    handlers.switch_page = Some(target);
    handlers.keeps_popover = true;
    handlers.key_switch.push((Keysym::Right, target));
    row
}

#[track_caller]
fn title_row_switch<M: 'static>(title: String, parent_page: usize) -> View<M> {
    let key = ("title", title.clone());
    let name = title.clone();
    let mut row = item_control(
        crate::overlay![
            icon("go-previous-symbolic", CHECK)
                .opacity(ARROW_OPACITY)
                .align(Align::Start, Align::Center),
            label(title)
                .font(Font::HEADING)
                .ellipsize()
                .align(Align::Center, Align::Center)
                .margin(Insets {
                    left: CHECK + SPACING,
                    right: CHECK + SPACING,
                    ..Insets::default()
                }),
        ]
        .into(),
    )
    .accessible_name(name)
    .accessible_description(crate::i18n::tr!("back"))
    .role(Role::MenuItem)
    .key(key);
    let handlers = row.handlers_mut();
    handlers.switch_page = Some(crate::view::Key::of(parent_page));
    handlers.keeps_popover = true;
    row
}

/// A menu shown in the place of the one an item of which opened it, as
/// [`menu`] is: `title` over its `sections`, on an item going back that
/// tells `back` as it is pressed, or as Left is struck in the submenu.
#[track_caller]
pub fn submenu<M: Clone + 'static>(
    title: impl Into<String>,
    back: M,
    sections: impl IntoIterator<Item = impl IntoIterator<Item = MenuItem<M>>>,
) -> View<M> {
    let sections: Vec<Vec<MenuItem<M>>> = sections
        .into_iter()
        .map(|section| section.into_iter().collect())
        .collect();
    let left = back.clone();
    let title = Some(LeadingRow::Title(title_row(title.into(), back)));
    if uses_inline_submenu(&sections) {
        return menu_card(scrolled(owned_menu_pages(title, Some(left), sections)));
    }
    let rows = rows(title, sections);
    menu_card(scrolled(
        column(rows)
            .arrow_navigation()
            .role(Role::Menu)
            .on_key(move |keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Left).then(|| left.clone())
            }),
    ))
}

#[track_caller]
fn scrolled<M: 'static>(rows: impl IntoView<M>) -> View<M> {
    scroll(Axis::Down, rows)
        .bar_ends_with_corners(
            (0.0, crate::view::CornerClearance::Menu),
            (0.0, crate::view::CornerClearance::Menu),
        )
        .max_content_size(f32::INFINITY)
        .into()
}

#[track_caller]
fn section_line<M>(at: usize) -> View<M> {
    empty()
        .min_size(0.0, 1.0)
        .background(Paint::Foreground(LINE))
        .margin(Insets {
            top: LINE_ENDS,
            right: LINE_SIDES,
            bottom: LINE_ENDS,
            left: LINE_SIDES,
        })
        .key(("line", at))
}

#[track_caller]
fn rows<M: Clone + 'static>(
    first: Option<LeadingRow<M>>,
    sections: Vec<Vec<MenuItem<M>>>,
) -> Vec<View<M>> {
    build_rows(first, sections, submenu_popup_row)
}

#[track_caller]
fn build_rows<M: Clone + 'static>(
    first: Option<LeadingRow<M>>,
    sections: Vec<Vec<MenuItem<M>>>,
    mut on_submenu: impl FnMut(
        MenuItem<M>,
        bool,
        bool,
        (usize, usize),
        Vec<Vec<MenuItem<M>>>,
    ) -> View<M>,
) -> Vec<View<M>> {
    let sections: Vec<_> = sections
        .into_iter()
        .filter(|items| !items.is_empty())
        .collect();
    let indented = sections
        .iter()
        .flatten()
        .any(|item| item.check == Some(true));
    let swatched = sections.iter().flatten().any(|item| item.swatch.is_some());
    let mut rows = Vec::new();
    let has_leading = first.is_some();
    let mut first_focusable = match first {
        Some(LeadingRow::Title(view)) => {
            rows.push(view);
            Some(0)
        }
        Some(LeadingRow::Header(view)) => {
            rows.push(view);
            None
        }
        None => None,
    };
    let mut strip_autofocused = false;
    for (at, items) in sections.into_iter().enumerate() {
        if at > 0 || has_leading {
            rows.push(section_line(at));
        }
        for (item_at, mut item) in items.into_iter().enumerate() {
            let slot = (at, item_at);
            if item.heading {
                rows.push(heading_row(item.label, item.widest, slot));
                continue;
            }
            if item.strip.as_ref().is_some_and(Vec::is_empty) {
                continue;
            }
            if let Some(strip) = item.strip {
                let focus_first = first_focusable.is_none() && !strip_autofocused;
                let (row, focused) = strip_row(strip, focus_first, slot);
                strip_autofocused |= focused;
                rows.push(row);
                continue;
            }
            if first_focusable.is_none() && !strip_autofocused && item.enabled {
                first_focusable = Some(rows.len());
            }
            let row = match item.submenu.take() {
                Some(sub) => on_submenu(item, indented, swatched, slot, sub),
                None => item_row(item, indented, swatched, slot),
            };
            rows.push(row);
        }
    }
    if let Some(at) = first_focusable
        && let Some(first) = rows.get_mut(at)
    {
        *first = std::mem::replace(first, empty()).autofocus();
    }
    rows
}

#[track_caller]
fn heading_row<M>(text: String, widest: Option<f32>, slot: (usize, usize)) -> View<M> {
    let key = ("heading", slot, text.clone());
    let title = label(text).font(Font::SMALL).opacity(crate::style::DIM);
    let title = match widest {
        Some(widest) => title.ellipsize().max_text_width(widest),
        None => title,
    };
    title
        .align(Align::Start, Align::Center)
        .margin(Insets {
            top: 6.0,
            right: ITEM_SIDES,
            bottom: 4.0,
            left: ITEM_SIDES,
        })
        .key(key)
        .into()
}

fn corner_divisor(style: &meridian_style::Style) -> f32 {
    if style.simple_corners {
        1.0
    } else {
        meridian_style::CONTINUOUS
    }
}

/// Outer corner radius of a menu or popover card in `style`, capped so rows
/// stay concentric continuous squircles inside `PADDING` without snapping
/// to circular pill ends.
pub(crate) fn card_radius(style: &meridian_style::Style) -> f32 {
    let max_outer = (item_height() / 2.0 + PADDING) / corner_divisor(style);
    (RADIUS * style.corner_scale).min(max_outer)
}

pub(crate) fn item_radius(style: &meridian_style::Style) -> f32 {
    (card_radius(style) - PADDING / corner_divisor(style)).max(0.0)
}

pub(crate) fn card_corners(look: &mut crate::view::Look, style: &meridian_style::Style) {
    look.radii = [card_radius(style); 4];
    look.corner_scale = Some(crate::view::CornerScaling::Concentric {
        simple: style.simple_corners,
    });
}

pub(crate) fn item_corners(look: &mut crate::view::Look, style: &meridian_style::Style) {
    look.radii = [item_radius(style); 4];
    look.corner_scale = Some(crate::view::CornerScaling::Concentric {
        simple: style.simple_corners,
    });
}

/// `content` on a card of the menu's tier, as menus are, for what opens
/// from a bar or a dock as they do.
#[track_caller]
pub fn menu_card<M: 'static>(content: impl IntoView<M>) -> View<M> {
    let content = content.into();
    View::from(
        crate::overlay![content.margin(Insets::all(PADDING))]
            .clip()
            .part(Tier::Menu),
    )
    .styled(card_corners)
}

/// A point `at` on its surface with `menu` beside it, below it or above as
/// `downward` says, as a menu opened at the pointer: `dismissed` is told as
/// it is clicked away or Escape is struck on it.
#[track_caller]
pub fn menu_at<M: Clone + 'static>(
    at: (f32, f32),
    downward: bool,
    menu: impl IntoView<M>,
    dismissed: M,
) -> View<M> {
    let menu = menu.into();
    let (dx, vertical) = from_point_for(crate::density::touch_density());
    let (side, dy) = if downward {
        (Side::Bottom, vertical)
    } else {
        (Side::Top, -vertical)
    };
    let escaped = dismissed.clone();
    let menu = menu.on_key(move |keystroke| {
        (keystroke.pressed && keystroke.keysym == Keysym::Escape).then(|| escaped.clone())
    });
    let mut anchor = empty()
        .min_size(1.0, 1.0)
        .align(Align::Start, Align::Start)
        .margin(Insets {
            top: at.1.round(),
            left: at.0.round(),
            ..Insets::default()
        })
        .popover(side, menu)
        .popover_align(Align::Start)
        .popover_offset(dx, dy)
        .on_popover_dismissed(dismissed);
    anchor.popover_options_mut().pointer = true;
    anchor
}

const SUBMENU_GAP: f32 = 2.0;

#[track_caller]
fn swatch_view<M>(color: Option<Color>) -> View<M> {
    match color {
        Some(color) => crate::controls::swatch(color)
            .min_size(SWATCH, SWATCH)
            .max_width(SWATCH)
            .max_height(SWATCH)
            .radius(meridian_style::control_radius(SWATCH))
            .align(Align::Center, Align::Center),
        None => empty()
            .min_size(SWATCH, SWATCH)
            .max_width(SWATCH)
            .max_height(SWATCH)
            .align(Align::Center, Align::Center),
    }
}

#[track_caller]
fn submenu_popup_row<M: Clone + 'static>(
    item: MenuItem<M>,
    indented: bool,
    swatched: bool,
    slot: (usize, usize),
    sections: Vec<Vec<MenuItem<M>>>,
) -> View<M> {
    let check = indented.then(|| {
        icon("object-select-symbolic", CHECK)
            .opacity(if item.check == Some(true) { 1.0 } else { 0.0 })
            .align(Align::Center, Align::Center)
    });
    let dot = swatched.then(|| swatch_view(item.swatch));
    let leading = item.leading.map(|v| v.align(Align::Center, Align::Center));
    let key = ("item", slot, item.label.clone());
    let name = item.label.clone();
    let text = label(item.label);
    let text = if item.destructive {
        text.color(crate::paint::DESTRUCTIVE_TEXT)
    } else {
        text
    };
    let text = match item.widest {
        Some(widest) => text.ellipsize().max_text_width(widest),
        None => text,
    };
    let arrow = icon("go-next-symbolic", CHECK)
        .opacity(ARROW_OPACITY)
        .align(Align::End, Align::Center)
        .expand_width();
    let child = menu(sections);
    let mut row = item_control(
        crate::row![
            ..check,
            ..dot,
            ..leading,
            text.align(Align::Start, Align::Center),
            arrow
        ]
        .spacing(SPACING)
        .into(),
    )
    .enabled(item.enabled)
    .accessible_name(name)
    .role(Role::MenuItem)
    .popover_on_press(Side::Right, child, None)
    .popover_align(Align::Start)
    .popover_offset(0.0, -PADDING)
    .key(key);
    row.handlers_mut().keeps_popover = true;
    let options = row.popover_options_mut();
    options.submenu = true;
    options.gap = PADDING + SUBMENU_GAP;
    row
}

#[track_caller]
fn item_row<M: Clone + 'static>(
    item: MenuItem<M>,
    indented: bool,
    swatched: bool,
    slot: (usize, usize),
) -> View<M> {
    let check = indented.then(|| {
        icon("object-select-symbolic", CHECK)
            .opacity(if item.check == Some(true) { 1.0 } else { 0.0 })
            .align(Align::Center, Align::Center)
    });
    let dot = swatched.then(|| swatch_view(item.swatch));
    let leading = item.leading.map(|v| v.align(Align::Center, Align::Center));
    let key = ("item", slot, item.label.clone());
    let name = item.label.clone();
    let text = label(item.label);
    let text = if item.destructive {
        text.color(crate::paint::DESTRUCTIVE_TEXT)
    } else {
        text
    };
    let text = match item.widest {
        Some(widest) => text.ellipsize().max_text_width(widest),
        None => text,
    };
    let shortcut = item.shortcut.map(|accel| {
        let shown = crate::accelerator::label(&accel);
        let shown = if shown.is_empty() { accel } else { shown };
        label(shown)
            .font(Font::SMALL)
            .opacity(meridian_style::DIM)
            .align(Align::End, Align::Center)
            .expand_width()
            .margin(Insets {
                left: 12.0,
                ..Insets::default()
            })
    });
    let has_shortcut = shortcut.is_some();
    let arrow = item.opens.then(|| {
        let icon = icon("go-next-symbolic", CHECK)
            .opacity(ARROW_OPACITY)
            .align(Align::End, Align::Center);
        if has_shortcut {
            icon
        } else {
            icon.expand_width()
        }
    });
    let row = item.pressed.clone().attach_press(
        item_control(
            crate::row![
                ..check,
                ..dot,
                ..leading,
                text.align(Align::Start, Align::Center),
                ..shortcut,
                ..arrow
            ]
            .spacing(SPACING)
            .into(),
        )
        .enabled(item.enabled)
        .accessible_name(name)
        .key(key),
    );
    let row = match item.check {
        Some(on) => row.role(Role::MenuItemCheckBox).toggled(on),
        None => row.role(Role::MenuItem),
    };
    if !item.opens {
        return row;
    }
    let opened = item.pressed;
    let mut row = row;
    row.handlers_mut().keeps_popover = true;
    match opened {
        Sink::Tell(opened) => row.on_key(move |keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Right).then(|| opened.clone())
        }),
        Sink::Run(opened) => row.on_key(move |keystroke| {
            if keystroke.pressed && keystroke.keysym == Keysym::Right {
                opened();
            }
            None
        }),
    }
}

#[track_caller]
fn title_row<M: Clone + 'static>(title: String, back: M) -> View<M> {
    let key = ("title", title.clone());
    let name = title.clone();
    let mut row = item_control(
        crate::overlay![
            icon("go-previous-symbolic", CHECK)
                .opacity(ARROW_OPACITY)
                .align(Align::Start, Align::Center),
            label(title)
                .font(Font::HEADING)
                .ellipsize()
                .align(Align::Center, Align::Center)
                .margin(Insets {
                    left: CHECK + SPACING,
                    right: CHECK + SPACING,
                    ..Insets::default()
                }),
        ]
        .into(),
    )
    .on_press(back)
    .accessible_name(name)
    .accessible_description(crate::i18n::tr!("back"))
    .role(Role::MenuItem)
    .key(key);
    row.handlers_mut().keeps_popover = true;
    row
}

pub(crate) fn item_height() -> f32 {
    crate::density::density_sized(ITEM, ITEM_TOUCH)
}

#[track_caller]
fn item_control<M: 'static>(content: View<M>) -> View<M> {
    View::from(
        crate::overlay![content.min_size(0.0, item_height()).margin(Insets {
            right: ITEM_SIDES,
            left: ITEM_SIDES,
            ..Insets::default()
        })]
        .item_control(true),
    )
    .styled(item_corners)
    .color_transition(Spring::QUICK)
}

#[track_caller]
fn strip_row<M: Clone + 'static>(
    items: Vec<MenuItem<M>>,
    autofocus_first: bool,
    slot: (usize, usize),
) -> (View<M>, bool) {
    let height = item_height();
    let mut focused = false;
    let buttons = items.into_iter().enumerate().map(|(index, item)| {
        let content: View<M> = if let Some(leading) = item.leading {
            leading.align(Align::Center, Align::Center)
        } else {
            let text = label(item.label.clone());
            let text = if item.destructive {
                text.color(crate::paint::DESTRUCTIVE_TEXT)
            } else {
                text
            };
            text.align(Align::Center, Align::Center).into()
        };
        let mut button = item.pressed.attach_press(
            View::from(
                crate::overlay![
                    content
                        .min_size(height - 12.0, height)
                        .margin(Insets::x(6.0))
                ]
                .item_control(true),
            )
            .styled(item_corners)
            .color_transition(Spring::QUICK)
            .enabled(item.enabled)
            .accessible_name(item.label)
            .role(Role::MenuItem)
            .key(("strip-item", index)),
        );
        if autofocus_first && !focused && item.enabled {
            button = button.autofocus();
            focused = true;
        }
        button
    });
    (
        crate::row(buttons)
            .spacing(2.0)
            .align(Align::Center, Align::Center)
            .key(("strip", slot))
            .into(),
        focused,
    )
}

#[cfg(test)]
#[expect(
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(clippy::float_cmp, reason = "sizes laid out from whole numbers")]
mod tests {
    use super::{
        CHECK, ITEM_SIDES, MenuItem, PADDING, SPACING, SWATCH, fitted, headed_menu, menu, submenu,
    };
    use crate::{WidgetLayout, draw::drawn, view::Align};

    #[test]
    fn a_menu_fitted_to_a_width_is_no_wider_whatever_its_items() {
        let long = "An item whose label goes on much further than a menu is wide";
        let width = |sections: Vec<Vec<MenuItem<i32>>>| {
            let menu = menu(fitted(260.0, sections)).align(Align::Start, Align::Start);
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
        assert_eq!(
            width(vec![vec![
                MenuItem::new(long, 0)
                    .swatch([1.0, 0.0, 0.0, 1.0])
                    .checked(true),
            ]]),
            260.0
        );
    }

    #[test]
    fn unchecked_items_do_not_indent_labels() {
        let node = drawn(
            menu([
                vec![MenuItem::new("Open", 0)],
                vec![MenuItem::new("Show Hidden Places", 1).checked(false)],
            ]),
            240.0,
            200.0,
        );
        let column = &node.children[0].children[0];
        for item in [&column.children[0], &column.children[2]] {
            let row = &item.children[0];
            assert_eq!(row.children.len(), 1, "no check slot when nothing is on");
            assert_eq!(row.children[0].place.x, 0.0);
        }
    }

    #[test]
    fn swatched_items_keep_labels_aligned_with_and_without_checks() {
        let red = [0.9, 0.1, 0.1, 1.0];
        let unchecked = drawn(
            menu([
                vec![MenuItem::new("Red", 0).swatch(red).checked(false)],
                vec![MenuItem::new("Custom", 1).checked(false)],
            ]),
            240.0,
            200.0,
        );
        let column = &unchecked.children[0].children[0];
        for item in [&column.children[0], &column.children[2]] {
            let label = &item.children[0].children[1];
            assert_eq!(label.place.x, SWATCH + SPACING);
        }

        let checked = drawn(
            menu([
                vec![MenuItem::new("Red", 0).swatch(red).checked(true)],
                vec![MenuItem::new("Custom", 1).checked(false)],
            ]),
            240.0,
            200.0,
        );
        let column = &checked.children[0].children[0];
        for item in [&column.children[0], &column.children[2]] {
            let label = &item.children[0].children[2];
            assert_eq!(label.place.x, CHECK + SPACING + SWATCH + SPACING);
        }
    }

    #[test]
    fn an_item_cut_short_keeps_its_label_to_its_width() {
        let long = "A window whose title goes on and on, much further than a menu is wide";
        let width = |item: MenuItem<i32>| {
            let menu = menu([vec![item]]).align(Align::Start, Align::Start);
            drawn(menu, 1000.0, 200.0).place.width
        };
        let whole = width(MenuItem::new(long, 0));
        let cut = width(MenuItem::new(long, 0).cut_short(200.0));
        assert!(whole > 400.0, "{whole}");
        assert_eq!(cut, 200.0 + 2.0 * (ITEM_SIDES + PADDING));
    }

    #[test]
    fn sections_are_parted_by_lines_and_every_label_makes_room_for_a_check() {
        let node = drawn(
            menu([
                vec![MenuItem::new("Minimize", 0)],
                Vec::new(),
                vec![MenuItem::new("Always on Top", 1).checked(true)],
            ]),
            200.0,
            200.0,
        );
        let column = &node.children[0].children[0];
        assert_eq!(column.children.len(), 3, "an item, a line and an item");
        let item_height = column.children[0].place.height;
        assert_eq!(item_height, 32.0);
        assert_eq!(column.children[1].place.height, 1.0);
        for item in [&column.children[0], &column.children[2]] {
            let label = &item.children[0].children[1];
            assert_eq!(label.place.x, 22.0, "the label after the room for a check");
        }
    }

    #[test]
    fn a_submenu_heads_its_items_with_a_way_back_and_marks_those_opening_more() {
        let node = drawn(
            submenu(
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
        let column = &node.children[0].children[0];
        assert_eq!(column.children.len(), 4, "the title, a line and two items");
        assert_eq!(column.children[1].place.height, 1.0);
        let title = &column.children[0].children[0];
        let (back, words) = (&title.children[0], &title.children[1]);
        assert_eq!(back.place.x, 0.0, "the arrow back at the start");
        let middle = words.place.x + words.place.width / 2.0;
        assert!((middle - title.place.width / 2.0).abs() <= 0.5, "{middle}");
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

    #[test]
    fn menu_item_leading_renders_before_label() {
        use crate::Widget;
        let node = drawn(
            menu([vec![MenuItem::new("Profile", 1).leading(
                crate::view::empty().min_size(12.0, 12.0).key("lead"),
            )]]),
            200.0,
            100.0,
        );
        let column = &node.children[0].children[0];
        let row = &column.children[0].children[0];
        assert_eq!(row.children.len(), 2);
        assert_eq!(row.children[0].key, Some(crate::view::Key::of("lead")));
    }

    #[test]
    fn menu_item_heading_is_non_interactive_and_autofocus_lands_on_first_item() {
        let node = drawn(
            menu([vec![
                MenuItem::heading("Recent"),
                MenuItem::new("Open", 1),
                MenuItem::new("Save", 2),
            ]]),
            200.0,
            150.0,
        );
        let column = &node.children[0].children[0];
        assert_eq!(column.children.len(), 3);
        let heading = &column.children[0];
        let open = &column.children[1];
        assert!(!heading.handlers.pressable());
        assert!(!heading.handlers.autofocus());
        assert!(open.handlers.pressable());
        assert!(open.handlers.autofocus());
    }

    #[test]
    fn menu_autofocus_skips_disabled_leading_items() {
        let node = drawn(
            menu([vec![
                MenuItem::heading("Edit"),
                MenuItem::new("Undo", 1).enabled(false),
                MenuItem::new("Redo", 2),
            ]]),
            200.0,
            150.0,
        );
        let column = &node.children[0].children[0];
        assert!(!column.children[1].handlers.autofocus());
        assert!(column.children[2].handlers.autofocus());
    }

    #[test]
    fn menu_item_hover_stays_squircle_and_concentric_at_large_and_largest() {
        use meridian_style::{CONTINUOUS, Choices, Style};

        let radii = |corner_scale, simple_corners| {
            let style = Style::new(Choices {
                corner_scale,
                simple_corners,
                ..Choices::default()
            });
            (super::card_radius(&style), super::item_radius(&style))
        };

        let half = super::ITEM / 2.0;
        for scale in [1.5, 2.0] {
            let (card, item) = radii(scale, false);
            assert!(
                item < half - 0.01,
                "at scale {scale}, item radius {item} must stay below circular threshold {half}"
            );
            assert!((item * CONTINUOUS - half).abs() < 1e-4);
            assert!((card * CONTINUOUS - (item * CONTINUOUS + PADDING)).abs() < 1e-4);
        }

        let (simple_card, simple_item) = radii(2.0, true);
        assert!((simple_item - half).abs() < 1e-4);
        assert!((simple_card - (half + PADDING)).abs() < 1e-4);
    }

    #[test]
    fn menu_scrollbar_clears_inner_corner_radius_across_corner_presets() {
        use meridian_style::{Choices, Style};

        for simple in [false, true] {
            for scale in [0.0, 0.5, 1.0, 1.5, 2.0] {
                let style = Style::new(Choices {
                    corner_scale: scale,
                    simple_corners: simple,
                    ..Choices::default()
                });
                let view = menu([vec![MenuItem::new("Open", 0), MenuItem::new("Save", 1)]])
                    .styled_in(&style);
                let node = drawn(view, 220.0, 200.0);
                let scroll = crate::draw::find_scroll(&node).expect("menu scroll");
                let expected = super::item_radius(&style);
                assert!(
                    (scroll.bar_ends.0 - expected).abs() < 1e-4
                        && (scroll.bar_ends.1 - expected).abs() < 1e-4,
                    "scale={scale} simple={simple}: bar_ends {:?} expected {expected}",
                    scroll.bar_ends
                );
            }
        }
    }

    #[test]
    fn destructive_item_uses_destructive_color_and_strip_lays_out_horizontally() {
        use crate::tree::{Node, Shown};
        use meridian_style::{Choices, Style};

        fn first_label_color<M>(node: &Node<M>) -> Option<crate::view::Paint> {
            if let Shown::Label(lbl) = &node.shown {
                return lbl.label.color;
            }
            node.children.iter().find_map(first_label_color)
        }

        let style = Style::new(Choices::default());
        let view = menu([
            vec![MenuItem::strip([
                MenuItem::new("👍", 1),
                MenuItem::new("❤️", 2),
                MenuItem::new("🔥", 3),
            ])],
            vec![MenuItem::new("Delete", 4).destructive()],
        ])
        .styled_in(&style);
        let node = drawn(view, 260.0, 200.0);
        let column = &node.children[0].children[0];
        let strip = &column.children[0];
        assert_eq!(strip.children.len(), 3);
        assert!(strip.children[0].handlers.autofocus());
        assert_eq!(strip.children[0].place.y, strip.children[1].place.y);
        assert!(strip.children[1].place.x > strip.children[0].place.x);
        assert!(strip.children[2].place.x > strip.children[1].place.x);

        let destructive_row = &column.children[2];
        let paint = first_label_color(destructive_row).expect("destructive label paint");
        assert_eq!(
            paint,
            crate::view::Paint::Color(style.destructive.color),
            "destructive menu item must resolve to style.destructive.color"
        );

        let empty_strip_menu = menu([vec![
            MenuItem::strip(std::iter::empty::<MenuItem<i32>>()),
            MenuItem::new("Only", 1),
        ]])
        .styled_in(&style);
        let empty_node = drawn(empty_strip_menu, 260.0, 200.0);
        let empty_col = &empty_node.children[0].children[0];
        assert_eq!(
            empty_col.children.len(),
            1,
            "empty MenuItem::strip must not emit a blank menu row"
        );
        assert!(empty_col.children[0].handlers.autofocus());
    }

    fn tap_key<M: Clone>(
        focus: &mut crate::focus::Focus,
        root: &mut crate::tree::Node<M>,
        keysym: xkbcommon::xkb::Keysym,
        typesetter: &mut meridian_text::Typesetter,
    ) -> Vec<M> {
        let strike = |pressed| crate::Keystroke {
            keysym,
            plain: keysym,
            text: String::new(),
            modifiers: crate::Modifiers::default(),
            pressed,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        };
        let mut told = Vec::new();
        focus.key(root, &strike(true), typesetter, &mut told);
        focus.key(root, &strike(false), typesetter, &mut told);
        told
    }

    fn layout_unseen<M>(
        root: &mut crate::tree::Node<M>,
        typesetter: &mut meridian_text::Typesetter,
        ids: &mut crate::draw::Ids,
    ) {
        root.allocate_root(
            crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width: 240.0,
                height: 240.0,
            },
            typesetter,
        );
        crate::draw::unseen(root, typesetter, ids);
    }

    #[test]
    fn headed_menu_autofocuses_first_enabled_item_not_non_focusable_head() {
        let mut typesetter = meridian_text::Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let mut root = crate::tree::Node::new(headed_menu(
            crate::view::label("Preview"),
            [vec![
                MenuItem::new("Disabled", 0).enabled(false),
                MenuItem::new("Open", 1),
                MenuItem::new("Close", 2),
            ]],
        ));
        layout_unseen(&mut root, &mut typesetter, &mut ids);
        let column = &root.children[0].children[0];
        assert!(
            !column.children[0].handlers.autofocus(),
            "non-focusable headed_menu header must not steal autofocus"
        );
        assert!(!column.children[2].handlers.autofocus());
        assert!(column.children[3].handlers.autofocus());

        let mut focus = crate::focus::Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        let told = tap_key(
            &mut focus,
            &mut root,
            xkbcommon::xkb::Keysym::Return,
            &mut typesetter,
        );
        assert_eq!(told, [1], "Return activates the first enabled item");

        let inline_node = drawn(
            headed_menu(
                crate::view::label("Preview"),
                [vec![
                    MenuItem::inline_submenu("More", [vec![MenuItem::new("Deep", 2)]]),
                    MenuItem::new("Open", 1),
                ]],
            ),
            240.0,
            240.0,
        );
        let page0 = &inline_node.children[0].children[0].children[0];
        assert!(
            !page0.children[0].handlers.autofocus(),
            "non-focusable header on owned inline menu page must not steal autofocus"
        );
        assert!(page0.children[2].handlers.autofocus());

        let sub_node = drawn(
            submenu("Back", 0, [vec![MenuItem::new("Item", 1)]]),
            240.0,
            200.0,
        );
        let sub_col = &sub_node.children[0].children[0];
        assert!(
            sub_col.children[0].handlers.autofocus(),
            "focusable submenu back row keeps autofocus"
        );
        assert!(!sub_col.children[2].handlers.autofocus());
    }

    #[test]
    fn submenu_supports_inline_submenus_and_touch_density() {
        let mut typesetter = meridian_text::Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let mut root = crate::tree::Node::new(submenu(
            "Parent",
            0,
            [vec![
                MenuItem::inline_submenu("More", [vec![MenuItem::new("Deep", 2)]]),
                MenuItem::new("Stay", 1),
            ]],
        ));
        layout_unseen(&mut root, &mut typesetter, &mut ids);

        let mut focus = crate::focus::Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        assert_eq!(
            tap_key(
                &mut focus,
                &mut root,
                xkbcommon::xkb::Keysym::Left,
                &mut typesetter
            ),
            [0],
            "Left on the root submenu page emits back"
        );

        let _ = tap_key(
            &mut focus,
            &mut root,
            xkbcommon::xkb::Keysym::Down,
            &mut typesetter,
        );
        let told = tap_key(
            &mut focus,
            &mut root,
            xkbcommon::xkb::Keysym::Right,
            &mut typesetter,
        );
        assert_eq!(told, [0; 0]);
        assert_eq!(
            focus.pressed.switches.len(),
            1,
            "Right on inline submenu inside submenu() must switch page in place"
        );
        let (switch_id, page) = focus.pressed.switches.remove(0);
        assert!(root.switch_stack(switch_id, page));
        layout_unseen(&mut root, &mut typesetter, &mut ids);
        focus.mark(&mut root);

        let back_told = tap_key(
            &mut focus,
            &mut root,
            xkbcommon::xkb::Keysym::Left,
            &mut typesetter,
        );
        assert!(
            back_told.is_empty(),
            "Left on nested inline page must not emit outer submenu back message"
        );
        assert_eq!(focus.pressed.switches.len(), 1);
        let (back_id, parent) = focus.pressed.switches.remove(0);
        assert!(root.switch_stack(back_id, parent));
        layout_unseen(&mut root, &mut typesetter, &mut ids);
        focus.mark(&mut root);
        assert_eq!(
            tap_key(
                &mut focus,
                &mut root,
                xkbcommon::xkb::Keysym::Left,
                &mut typesetter
            ),
            [0],
            "Left on root submenu page emits back after returning from nested page"
        );

        let touch_view = crate::density::with_touch(true, || {
            submenu(
                "Parent",
                0,
                [vec![MenuItem::submenu(
                    "More",
                    [vec![MenuItem::new("Deep", 2)]],
                )]],
            )
        });
        let touch_node = drawn(touch_view, 240.0, 240.0);
        let page0 = &touch_node.children[0].children[0].children[0];
        let trigger = &page0.children[2];
        assert!(
            trigger.handlers.get().and_then(|h| h.switch_page).is_some(),
            "nested submenu inside submenu() under touch density must use inline page switching"
        );
        assert!(trigger.popover.is_none());
    }

    #[test]
    fn submenu_back_rows_expose_accessible_names() {
        use crate::access::{self, Role};

        let sub_root = drawn(
            submenu("More", 0, [vec![MenuItem::new("Item", 1)]]),
            240.0,
            200.0,
        );
        let sub_tree = access::tree(&sub_root, (Role::Window, ""), None, &[]);
        let sub_names: Vec<Option<&str>> = sub_tree
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == accesskit::Role::MenuItem)
            .map(|(_, node)| node.label())
            .collect();
        assert_eq!(
            sub_names,
            [Some("More"), Some("Item")],
            "submenu title_row must expose accessible_name"
        );

        let mut typesetter = meridian_text::Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let mut inline_root = crate::tree::Node::new(menu([vec![MenuItem::inline_submenu(
            "More",
            [vec![MenuItem::new("Deep", 2)]],
        )]]));
        layout_unseen(&mut inline_root, &mut typesetter, &mut ids);
        let mut focus = crate::focus::Focus::default();
        focus.keyboard(true);
        focus.mark(&mut inline_root);
        let _ = tap_key(
            &mut focus,
            &mut inline_root,
            xkbcommon::xkb::Keysym::Right,
            &mut typesetter,
        );
        let (switch_id, page) = focus.pressed.switches.remove(0);
        assert!(inline_root.switch_stack(switch_id, page));
        layout_unseen(&mut inline_root, &mut typesetter, &mut ids);
        let inline_tree = access::tree(&inline_root, (Role::Window, ""), None, &[]);
        let inline_names: Vec<Option<&str>> = inline_tree
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == accesskit::Role::MenuItem)
            .map(|(_, node)| node.label())
            .collect();
        assert_eq!(
            inline_names,
            [Some("More"), Some("Deep")],
            "inline submenu title_row_switch must expose accessible_name"
        );
    }

    #[test]
    fn menu_gives_duplicate_label_items_distinct_sibling_keys() {
        use std::collections::HashSet;

        fn menu_column<M>(node: &crate::tree::Node<M>) -> Option<&crate::tree::Node<M>> {
            if node
                .handlers
                .get()
                .and_then(|h| h.access.as_deref())
                .and_then(|a| a.role)
                == Some(crate::access::Role::Menu)
            {
                return Some(node);
            }
            node.children.iter().find_map(menu_column)
        }

        let root = crate::tree::Node::new(menu([
            vec![MenuItem::new("Delete", 1), MenuItem::new("Delete", 2)],
            vec![MenuItem::new("Delete", 3)],
        ]));
        let column = menu_column(&root).expect("menu column");
        let mut seen = HashSet::new();
        for child in &column.children {
            if let Some(key) = child.key {
                assert!(
                    seen.insert(key),
                    "duplicate sibling key {key:?} among menu rows"
                );
            }
        }
    }
}
