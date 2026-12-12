//! The rows a card list is made of: a field under its title, a switch,
//! a choice among a few.

use crate::i18n::tr;
use std::rc::Rc;

use meridian_canvas::Point;
use meridian_motion::Spring;
use meridian_style::{DIM, DISABLED, Scheme, Tier};
use meridian_text::Font;

use crate::paint;

use crate::{
    IntoView, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    access::Role,
    controls::{LIST_RADIUS, switch},
    entry::WIDTH as FIELD_WIDTH,
    haptics::Haptic,
    view::{
        Align, Axis, BoxShadow, Insets, Kind, Length, Paint, Side, View, WidgetMaterial, column,
        desktop_icon, empty, entry, form_row, icon, label, row, scroll,
    },
};

pub(crate) fn row_ends() -> f32 {
    crate::density::density_sized(ROW_ENDS, ROW_ENDS_TOUCH)
}

/// How tall a row is at least, and how far what is in it is from the row's
/// top and bottom, and from its sides.
pub(crate) const ROW: f32 = 44.0;
const ROW_ENDS: f32 = 6.0;
pub(crate) const ROW_SIDES: f32 = 14.0;
const ROW_TOUCH: f32 = 56.0;
const ROW_ENDS_TOUCH: f32 = 8.0;
pub(crate) const ROW_SPACING: f32 = 12.0;
/// The concentric box of a field action icon sitting inside a 34 px entry pill
/// with a 3 px inset.
pub(crate) const SUFFIX: f32 = 28.0;
const INLINE_INSET: f32 = 3.0;
const INLINE_SPACING: f32 = 2.0;
const ENTRY_ROW_SPACING: f32 = 6.0;
/// A toggle group: how wide and tall a toggle is at least, how round the
/// group, and how far its toggles are inside it.
pub(crate) const TOGGLE: f32 = 34.0;
pub(crate) const TOGGLE_RADIUS: f32 = crate::button::REGULAR_RADIUS;
pub(crate) const TOGGLE_PADDING: f32 = 3.0;
/// Either side of what a toggle shows: a 16 px icon fills the least
/// width, and text gets as much room.
pub(crate) const TOGGLE_SIDES: f32 = 9.0;
pub(crate) const MENU_WIDTH: f32 = 120.0;
pub(crate) const SEARCHED_MENU_WIDTH: f32 = 280.0;
pub(crate) const MENU_PADDING: f32 = crate::menu::PADDING;
pub(crate) const MENU_ROW_SIDES: f32 = crate::menu::ITEM_SIDES;

fn fill_line<M>(mut line: View<M>, content: View<M>) -> View<M> {
    let ends = row_ends();
    line.kind = Kind::Overlay(vec![
        content
            .min_size(0.0, row_height() - 2.0 * ends)
            .margin(Insets {
                top: ends,
                right: ROW_SIDES,
                bottom: ends,
                left: ROW_SIDES,
            }),
    ]);
    if !line.handlers.pressable() {
        return line;
    }
    line.hover_background(paint::LIST_ROW_HOVER)
        .pressed_background(paint::LIST_ROW_PRESSED)
        .color_transition(Spring::QUICK)
}

/// How tall a row is at least, under a pointer or while the app is used by
/// touch, for an app's own rows to stand as tall as the toolkit's.
#[must_use]
pub fn row_height() -> f32 {
    crate::density::density_sized(ROW, ROW_TOUCH)
}

/// A row of a list, from [`list_row`]: its title, a subtitle under it, and
/// views before and after them. Told what to tell as it is pressed, the
/// whole row is a button; else it holds what is pressed in it under its
/// title.
#[must_use]
pub struct ListRow<M> {
    line: View<M>,
    title: String,
    subtitle: String,
    prefixes: Vec<View<M>>,
    suffixes: Vec<View<M>>,
    in_form: bool,
    ellipsize: bool,
}

/// A row titled `title`. Its title and subtitle are what they say, never
/// markup.
#[track_caller]
pub fn list_row<M>(title: impl Into<String>) -> ListRow<M> {
    ListRow {
        line: crate::overlay(Vec::<View<M>>::new()).into(),
        title: title.into(),
        subtitle: String::new(),
        prefixes: Vec::new(),
        suffixes: Vec::new(),
        in_form: false,
        ellipsize: false,
    }
}

impl<M> ListRow<M> {
    /// Its subtitle, under its title; none while empty.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// A view before its title, after the ones given before.
    pub fn prefix(mut self, prefix: impl IntoView<M>) -> Self {
        self.prefixes.push(prefix.into());
        self
    }

    /// Views before its title, after the ones given before.
    pub fn prefixes(mut self, prefixes: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.prefixes.extend(prefixes.into_iter().map(Into::into));
        self
    }

    /// A view after its title, after the ones given before.
    pub fn suffix(mut self, suffix: impl IntoView<M>) -> Self {
        self.suffixes.push(suffix.into());
        self
    }

    /// Views after its title, after the ones given before.
    pub fn suffixes(mut self, suffixes: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.suffixes.extend(suffixes.into_iter().map(Into::into));
        self
    }

    /// Laid out as a setting in a form, its one view after its title the
    /// row's control: at the row's end, as wide as every slider and field
    /// when it stretches as they do. A row with views before its title, or
    /// more than one after it, stays a row of a list.
    pub fn in_form(mut self) -> Self {
        self.in_form = true;
        self
    }

    /// Cuts title and subtitle short with an ellipsis on one line instead of
    /// wrapping across lines.
    pub fn ellipsize(mut self) -> Self {
        self.ellipsize = true;
        self
    }
}

impl<M> From<ListRow<M>> for View<M> {
    fn from(list_row: ListRow<M>) -> Self {
        let ListRow {
            mut line,
            title,
            subtitle,
            prefixes,
            mut suffixes,
            in_form,
            ellipsize,
        } = list_row;
        // A row pressed is a button; one that is not holds what is pressed
        // in it under its title. What the row was told of itself stands.
        let handlers = line.handlers_mut();
        let pressed = handlers.pressable();
        let access = handlers.access.get_or_insert_with(Box::default);
        if access.role.is_none() && !pressed {
            access.role = Some(Role::Group);
        }
        access.name.get_or_insert(title.clone());
        access.description.get_or_insert(subtitle.clone());
        if in_form && prefixes.is_empty() && suffixes.len() == 1 {
            let control = suffixes.remove(0).align(Align::Fill, Align::Center);
            return fill_line(line, form_line(title, subtitle, control));
        }
        let mut parts: Vec<View<M>> = prefixes
            .into_iter()
            .map(|prefix| prefix.align(Align::Center, Align::Center))
            .collect();
        parts.push(if ellipsize {
            ellipsized_titles(title, subtitle)
        } else {
            titles(title, subtitle)
        });
        // One that expands, as a slider does, fills the room it is given.
        parts.extend(
            suffixes
                .into_iter()
                .map(|suffix| suffix.align(Align::Fill, Align::Center)),
        );
        fill_line(line, row(parts).spacing(ROW_SPACING).into())
    }
}

impl<M> IntoView<M> for ListRow<M> {}

impl<M> Widget for ListRow<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            line: change(self.line),
            ..self
        }
    }
}

#[track_caller]
fn titles<M>(title: String, subtitle: String) -> View<M> {
    // Broken only between words, the title takes the room of its longest
    // word before what follows it does.
    let mut titles = vec![label(title).wrap_words().align(Align::Start, Align::Center)];
    if !subtitle.is_empty() {
        titles.push(
            label(subtitle)
                .font(Font::SMALL)
                .wrap()
                .color(Paint::Foreground(DIM))
                .align(Align::Start, Align::Center),
        );
    }
    column(titles)
        .align(Align::Fill, Align::Center)
        .expand_width()
        .key("titles")
        .into()
}

#[track_caller]
fn ellipsized_titles<M>(title: String, subtitle: String) -> View<M> {
    let mut titles = vec![label(title).ellipsize().align(Align::Start, Align::Center)];
    if !subtitle.is_empty() {
        titles.push(
            label(subtitle)
                .font(Font::SMALL)
                .ellipsize()
                .color(Paint::Foreground(DIM))
                .align(Align::Start, Align::Center),
        );
    }
    column(titles)
        .align(Align::Fill, Align::Center)
        .expand_width()
        .key("titles")
        .into()
}

fn form_line<M>(title: String, subtitle: String, control: impl IntoView<M>) -> View<M> {
    // Broken only between words, the title takes the room of its longest
    // word before the control does.
    let title = label(title).wrap_words().align(Align::Start, Align::Center);
    let subtitle = (!subtitle.is_empty()).then(|| {
        label(subtitle)
            .font(Font::SMALL)
            .wrap()
            .color(Paint::Foreground(DIM))
            .align(Align::Start, Align::Start)
            .into()
    });
    form_row(title, control, subtitle)
}

/// A box for what goes after an entry row's field, `content` in its
/// middle.
#[track_caller]
pub fn suffix<M>(content: impl IntoView<M>) -> View<M> {
    let content = content.into();
    crate::overlay![content.align(Align::Center, Align::Center)]
        .min_size(SUFFIX, SUFFIX)
        .radius(crate::button::SMALL_RADIUS)
        .align(Align::Center, Align::Center)
        .into()
}

fn error_label<M>(message: String) -> View<M> {
    label(message)
        .font(Font::SMALL)
        .color(paint::ERROR_TEXT)
        .wrap()
        .align(Align::Start, Align::Center)
        .margin(Insets {
            left: SPIN_BUTTON_TEXT,
            ..Insets::default()
        })
        .clip()
        .animate(Spring::QUICK)
        .collapse_transition()
        .key("error")
        .into()
}

/// A row with a field, from [`entry_row`]: its title, optional subtitle, the
/// field beside it as a pill, inline action icons inside the pill's right end,
/// optional external row-level suffixes, and optional validation error text.
#[must_use]
pub struct EntryRow<M> {
    line: View<M>,
    title: String,
    subtitle: String,
    field: View<M>,
    suffixes: Vec<View<M>>,
    row_suffixes: Vec<View<M>>,
    error: Option<String>,
}

/// A row titled `title` with `field` beside the title.
#[track_caller]
pub fn entry_row<M>(title: impl Into<String>, field: impl IntoView<M>) -> EntryRow<M> {
    EntryRow {
        line: crate::overlay(Vec::<View<M>>::new()).into(),
        title: title.into(),
        subtitle: String::new(),
        field: field.into(),
        suffixes: Vec::new(),
        row_suffixes: Vec::new(),
        error: None,
    }
}

impl<M> EntryRow<M> {
    /// Its subtitle, under its title; none while empty.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// An inline action icon inside the right end of the entry pill.
    pub fn suffix(mut self, suffix: impl IntoView<M>) -> Self {
        self.suffixes.push(suffix.into());
        self
    }

    /// Inline action icons inside the right end of the entry pill.
    pub fn suffixes(mut self, suffixes: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.suffixes.extend(suffixes.into_iter().map(Into::into));
        self
    }

    /// A row-level control placed outside the right edge of the entry pill
    /// (for example a row delete button).
    pub fn row_suffix(mut self, suffix: impl IntoView<M>) -> Self {
        self.row_suffixes.push(suffix.into());
        self
    }

    /// Row-level controls placed outside the right edge of the entry pill.
    pub fn row_suffixes(mut self, suffixes: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.row_suffixes
            .extend(suffixes.into_iter().map(Into::into));
        self
    }

    /// Shows an inline validation error under the field and rims the pill in
    /// the error color while `message` is non-empty.
    pub fn error(mut self, message: impl Into<String>) -> Self {
        let message = message.into();
        self.error = (!message.is_empty()).then_some(message);
        self
    }
}

/// Compacts icon-sized controls to fit concentrically inside the 28 px slot
/// of a 34 px entry pill without distorting text buttons.
fn compact_inline<M>(mut view: View<M>) -> View<M> {
    let [w, h] = view.layout.least;
    if (28.0..=44.0).contains(&w) && (28.0..=44.0).contains(&h) && (w - h).abs() <= 4.0 {
        view.layout.least = [SUFFIX, SUFFIX];
        if let Some(look) = view.look.get_mut() {
            look.radii = look.radii.map(|r| r.min(crate::button::SMALL_RADIUS));
        }
    }
    view.align(Align::Center, Align::Center)
}

impl<M> From<EntryRow<M>> for View<M> {
    fn from(row: EntryRow<M>) -> Self {
        let EntryRow {
            line,
            title,
            subtitle,
            mut field,
            suffixes,
            row_suffixes,
            error,
        } = row;
        let has_inline = !suffixes.is_empty() || !matches!(field.kind, Kind::Entry(_));
        if !name_entry(&mut field, title.clone()) {
            field = field.accessible_name(title.clone());
        }
        if field.key.is_none() {
            field = field.key("entry");
        }
        let inline = suffixes.into_iter().map(compact_inline);
        let inner: View<M> = crate::row![
            field.align(Align::Fill, Align::Center).expand_width(),
            ..inline,
        ]
        .spacing(INLINE_SPACING)
        .align(Align::Fill, Align::Center)
        .expand_width()
        .into();
        let mut pill = crate::overlay![
            inner
                .align(Align::Fill, Align::Center)
                .margin(Insets {
                    left: SPIN_BUTTON_TEXT,
                    right: if has_inline {
                        INLINE_INSET
                    } else {
                        SPIN_BUTTON_TEXT
                    },
                    ..Insets::default()
                })
                .key("field")
        ]
        .min_size(0.0, SPIN_BUTTON_HEIGHT)
        .radius(SPIN_BUTTON_RADIUS)
        .clip()
        .background(Paint::Foreground(0.1))
        .color_transition(Spring::QUICK)
        .focus_within()
        .expand_width();
        if error.is_some() {
            pill = pill.border(1.0, paint::ERROR);
        }
        let field_row: View<M> = crate::row![pill.key("pill"), ..row_suffixes]
            .spacing(ENTRY_ROW_SPACING)
            .align(Align::Fill, Align::Center)
            .expand_width()
            .key("field-row")
            .into();
        let error_view = error.map(error_label);
        let control: View<M> = crate::column![field_row, ..error_view]
            .spacing(4.0)
            .align(Align::Fill, Align::Center)
            .expand_width()
            .into();
        fill_line(line, form_line(title, subtitle, control))
    }
}

impl<M> IntoView<M> for EntryRow<M> {}

fn name_entry<M>(view: &mut View<M>, name: String) -> bool {
    if matches!(view.kind, Kind::Entry(_)) {
        view.handlers.access_mut().name.get_or_insert(name);
        return true;
    }
    match &mut view.kind {
        Kind::Boxed(boxed) => boxed
            .children
            .iter_mut()
            .any(|child| name_entry(child, name.clone())),
        Kind::Overlay(children) => children
            .iter_mut()
            .any(|child| name_entry(child, name.clone())),
        _ => false,
    }
}

impl<M> Widget for EntryRow<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            line: change(self.line),
            ..self
        }
    }
}

/// A row with a switch, from [`switch_row`]: its title, a subtitle under
/// it, and the switch at its end, which a press anywhere on the row flips.
#[must_use]
pub struct SwitchRow<M> {
    line: View<M>,
    title: String,
    subtitle: String,
    on: bool,
}

/// A row titled `title` with a switch, `on` or off, that tells `flipped`
/// as the row is pressed.
#[track_caller]
pub fn switch_row<M>(title: impl Into<String>, on: bool, flipped: M) -> SwitchRow<M> {
    SwitchRow {
        line: crate::overlay(Vec::<View<M>>::new())
            .on_press(flipped)
            .haptic(Haptic::Control)
            .into(),
        title: title.into(),
        subtitle: String::new(),
        on,
    }
}

impl<M> SwitchRow<M> {
    /// Its subtitle, under its title; none while empty.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }
}

impl<M> From<SwitchRow<M>> for View<M> {
    fn from(switch_row: SwitchRow<M>) -> Self {
        let SwitchRow {
            mut line,
            title,
            subtitle,
            on,
        } = switch_row;
        let access = line.handlers_mut().access.get_or_insert_with(Box::default);
        access.name.get_or_insert(title.clone());
        access.description.get_or_insert(subtitle.clone());
        fill_line(line, form_line(title, subtitle, switch(on)))
    }
}

impl<M> IntoView<M> for SwitchRow<M> {}

impl<M> Widget for SwitchRow<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            line: change(self.line),
            ..self
        }
    }
}

/// A row choosing one of its choices, from [`combo_row`]: its title, a
/// subtitle under it, and the choice made at its end. Pressed, it opens a
/// menu of the choices beside it, on the one chosen, Up and Down moving on
/// from there and Home and End to the ends; the menu closes as a choice in
/// it is pressed, by Escape, or pressed outside.
#[must_use]
pub struct ComboRow<M> {
    line: View<M>,
    title: String,
    subtitle: String,
    shown: String,
    menu: View<M>,
    closed: Option<M>,
    error: Option<String>,
}

#[track_caller]
fn choice_menu<M: 'static>(
    choices: &[String],
    chosen: usize,
    picked: impl Fn(usize) -> M,
) -> View<M> {
    let menu = column(choices.iter().enumerate().map(|(at, choice)| {
        let item = View::from(
            crate::overlay![
                crate::row![
                    label(choice.clone()).align(Align::Start, Align::Center),
                    icon("object-select-symbolic", 16.0)
                        .align(Align::Center, Align::Center)
                        .opacity(if at == chosen { 1.0 } else { 0.0 }),
                ]
                .spacing(6.0)
                .align(Align::Start, Align::Center)
                .margin(Insets {
                    top: 0.0,
                    right: MENU_ROW_SIDES,
                    bottom: 0.0,
                    left: MENU_ROW_SIDES,
                })
            ]
            .min_size(0.0, crate::menu::item_height()),
        )
        .styled(crate::menu::item_corners)
        .hover_background(paint::ROW_HOVER)
        .pressed_background(paint::LIST_ROW_PRESSED)
        .color_transition(Spring::QUICK)
        .on_press(picked(at))
        .accessible_name(choice.clone())
        .role(Role::MenuItemRadio)
        .toggled(at == chosen);
        // The keys go on from the one chosen, as the menu opens.
        if at == chosen { item.autofocus() } else { item }
    }))
    .arrow_navigation()
    .role(Role::Menu);
    popover_card(menu)
}

/// A row titled `title` showing which of `choices` is `chosen`, telling
/// `picked` with the one pressed in its menu.
#[doc(alias = "select")]
#[doc(alias = "picker")]
#[doc(alias = "combobox")]
#[track_caller]
pub fn combo_row<M: 'static>(
    title: impl Into<String>,
    choices: impl IntoIterator<Item = impl AsRef<str>>,
    chosen: usize,
    picked: impl Fn(usize) -> M,
) -> ComboRow<M> {
    let choices: Vec<String> = choices.into_iter().map(|s| s.as_ref().to_owned()).collect();
    ComboRow {
        line: opening_line(),
        title: title.into(),
        subtitle: String::new(),
        shown: choices.get(chosen).cloned().unwrap_or_default(),
        menu: choice_menu(&choices, chosen, picked),
        closed: None,
        error: None,
    }
}

/// A compact inline selector button, from [`dropdown`]: shows the chosen
/// choice beside a trailing chevron and opens a popover menu on press.
/// Fits directly inside a toolbar or compact filter bar.
#[must_use]
pub struct Dropdown<M> {
    button: View<M>,
    shown: String,
    menu: View<M>,
    closed: Option<M>,
    flat: bool,
    leading: Option<View<M>>,
}

/// A compact selector button showing `choices[chosen]` with a popover menu
/// of `choices` telling `picked` with the index pressed.
#[doc(alias = "select")]
#[doc(alias = "picker")]
#[doc(alias = "combobox")]
#[track_caller]
pub fn dropdown<M: 'static>(
    choices: impl IntoIterator<Item = impl AsRef<str>>,
    chosen: usize,
    picked: impl Fn(usize) -> M,
) -> Dropdown<M> {
    let choices: Vec<String> = choices.into_iter().map(|s| s.as_ref().to_owned()).collect();
    Dropdown {
        button: opening_line(),
        shown: choices.get(chosen).cloned().unwrap_or_default(),
        menu: choice_menu(&choices, chosen, picked),
        closed: None,
        flat: false,
        leading: None,
    }
}

impl<M> Dropdown<M> {
    /// Filled only under the pointer and while pressed, as toolbar buttons are.
    pub fn flat(mut self) -> Self {
        self.flat = true;
        self
    }

    /// A leading icon or indicator placed before the selected label.
    pub fn leading(mut self, view: impl IntoView<M>) -> Self {
        self.leading = Some(view.into());
        self
    }

    /// Tells `opened` when its menu opens.
    pub fn on_open(mut self, opened: M) -> Self {
        self.button.handlers_mut().press = Some(opened);
        self
    }

    /// Tells `closed` when its menu closes.
    pub fn on_close(mut self, closed: M) -> Self {
        self.closed = Some(closed);
        self
    }
}

impl<M: 'static> From<Dropdown<M>> for View<M> {
    fn from(dropdown: Dropdown<M>) -> Self {
        let Dropdown {
            mut button,
            shown,
            menu,
            closed,
            flat,
            leading,
        } = dropdown;
        let height = crate::button::REGULAR;
        let mut parts: Vec<View<M>> = Vec::with_capacity(3);
        if let Some(lead) = leading {
            parts.push(lead.align(Align::Center, Align::Center));
        }
        parts.push(
            label(shown.clone())
                .ellipsize()
                .align(Align::Start, Align::Center)
                .into(),
        );
        parts.push(
            icon("pan-down-symbolic", 16.0)
                .opacity(DIM)
                .align(Align::Center, Align::Center)
                .into(),
        );
        let content = row(parts)
            .spacing(6.0)
            .align(Align::Center, Align::Center)
            .margin(Insets {
                top: 0.0,
                right: crate::button::SIDES,
                bottom: 0.0,
                left: crate::button::SIDES,
            });
        button.kind = Kind::Overlay(vec![content.into()]);
        let access = button
            .handlers_mut()
            .access
            .get_or_insert_with(Box::default);
        access.role.get_or_insert(Role::ComboBox);
        access.name.get_or_insert(shown.clone());
        access.shows.get_or_insert(shown);
        let mut view = button
            .min_size(0.0, height)
            .radius(meridian_style::control_radius(height))
            .hover_background(paint::ROW_HOVER)
            .pressed_background(paint::LIST_ROW_PRESSED)
            .color_transition(Spring::QUICK)
            .press_scale()
            .owned_popover(Side::Bottom, menu, closed);
        if !flat {
            view = view.background(Paint::Foreground(0.08));
        }
        view
    }
}

impl<M: 'static> IntoView<M> for Dropdown<M> {}

impl<M: 'static> Widget for Dropdown<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            button: change(self.button),
            ..self
        }
    }
}

#[track_caller]
fn opening_line<M>() -> View<M> {
    let mut line: View<M> = crate::overlay(Vec::<View<M>>::new()).into();
    line.handlers_mut().opens_popover = true;
    line
}

impl<M> ComboRow<M> {
    /// Its subtitle, under its title; none while empty.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// Tells `opened` as its menu opens.
    pub fn on_open(mut self, opened: M) -> Self {
        self.line.handlers_mut().press = Some(opened);
        self
    }

    /// Tells `closed` as its menu closes, whatever closed it.
    pub fn on_close(mut self, closed: M) -> Self {
        self.closed = Some(closed);
        self
    }

    /// Shows an inline validation error under the choice while `message` is
    /// non-empty.
    pub fn error(mut self, message: impl Into<String>) -> Self {
        let message = message.into();
        self.error = (!message.is_empty()).then_some(message);
        self
    }
}

impl<M: 'static> From<ComboRow<M>> for View<M> {
    fn from(combo_row: ComboRow<M>) -> Self {
        let ComboRow {
            mut line,
            title,
            subtitle,
            shown,
            menu,
            closed,
            error,
        } = combo_row;
        let value = crate::row![
            label(shown.clone())
                .ellipsize()
                .align(Align::End, Align::Center),
            icon("pan-down-symbolic", 16.0).align(Align::Center, Align::Center),
        ]
        .spacing(6.0)
        .align(Align::End, Align::Center);
        let value = View::from(value).owned_popover(Side::Bottom, menu, closed);
        let control: View<M> = match error {
            Some(message) => crate::column![value, error_label(message)]
                .spacing(4.0)
                .align(Align::End, Align::Center)
                .into(),
            None => value,
        };
        let access = line.handlers_mut().access.get_or_insert_with(Box::default);
        access.role.get_or_insert(Role::ComboBox);
        access.name.get_or_insert(title.clone());
        access.description.get_or_insert(subtitle.clone());
        access.shows.get_or_insert(shown);
        fill_line(line, form_line(title, subtitle, control))
    }
}

impl<M: 'static> IntoView<M> for ComboRow<M> {}

impl<M: 'static> Widget for ComboRow<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            line: change(self.line),
            ..self
        }
    }
}

/// `list` on the card of a menu popped over what opened it.
#[track_caller]
pub fn popover_card<M>(list: impl IntoView<M>) -> View<M> {
    let list = list.into();
    View::from(
        crate::overlay![list.margin(Insets::all(MENU_PADDING))]
            .min_size(MENU_WIDTH, 0.0)
            .clip()
            .part(Tier::Menu),
    )
    .styled(crate::menu::card_corners)
}

/// How tall the list of a combo row with a search is at most.
pub(crate) const SEARCHED_LIST: f32 = 300.0;

/// A choice in a combo row with a search: its icon, if it has one, and
/// its name, which the search finds it by.
#[must_use]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub icon: Option<meridian_desktop::Icon>,
    pub name: String,
}

impl Choice {
    /// A choice named `name` with no icon.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            icon: None,
            name: name.into(),
        }
    }

    /// Sets the desktop icon displayed beside this choice.
    pub fn icon(mut self, icon: meridian_desktop::Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

pub(crate) const CHOICE_ICON: f32 = 24.0;

/// A combo row as [`combo_row`] is, from [`search_combo_row`], each choice
/// with an icon, and a field over the menu's list that keeps only those
/// named with its search in it. With one choice or none, it shows that one
/// and opens nothing.
#[must_use]
pub struct SearchComboRow<M> {
    line: View<M>,
    title: String,
    subtitle: String,
    shown: String,
    value: Vec<View<M>>,
    menu: Option<View<M>>,
    closed: Option<M>,
    error: Option<String>,
}

/// A row titled `title` showing which of `choices` is `chosen`, telling
/// `picked` with the one pressed in its menu, and `searched` with what is
/// typed in its field, which shows `search`.
#[track_caller]
pub fn search_combo_row<M: 'static>(
    title: impl Into<String>,
    choices: &[Choice],
    chosen: Option<usize>,
    search: &str,
    searched: impl Fn(String) -> M + 'static,
    picked: impl Fn(usize) -> M,
) -> SearchComboRow<M> {
    let several = choices.len() > 1;
    let shown = chosen.and_then(|at| choices.get(at));
    let mut value: Vec<View<M>> = Vec::new();
    if let Some(shown) = shown {
        value.extend(
            shown
                .icon
                .as_ref()
                .map(|icon| desktop_icon(icon, CHOICE_ICON)),
        );
        value.push(label(shown.name.clone()).ellipsize().into());
    }
    let menu = several.then(|| {
        let wanted = search.trim().to_lowercase();
        let mut first_match = None;
        let items: Vec<View<M>> = choices
            .iter()
            .enumerate()
            .filter_map(|(at, choice)| {
                if !wanted.is_empty() && !choice.name.to_lowercase().contains(&wanted) {
                    return None;
                }
                first_match.get_or_insert(at);
                let mut parts: Vec<View<M>> = choice
                    .icon
                    .iter()
                    .map(|icon| desktop_icon(icon, CHOICE_ICON))
                    .collect();
                parts.push(
                    label(choice.name.clone())
                        .ellipsize()
                        .align(Align::Start, Align::Center)
                        .expand_width()
                        .into(),
                );
                parts.push(
                    icon("object-select-symbolic", 16.0)
                        .opacity(if Some(at) == chosen { 1.0 } else { 0.0 })
                        .into(),
                );
                Some(
                    View::from(
                        crate::overlay![row(parts).spacing(8.0).margin(Insets {
                            top: 0.0,
                            right: MENU_ROW_SIDES,
                            bottom: 0.0,
                            left: MENU_ROW_SIDES,
                        })]
                        .min_size(0.0, crate::menu::item_height()),
                    )
                    .styled(crate::menu::item_corners)
                    .hover_background(paint::ROW_HOVER)
                    .pressed_background(paint::LIST_ROW_PRESSED)
                    .color_transition(Spring::QUICK)
                    .on_press(picked(at))
                    .accessible_name(choice.name.clone())
                    .role(Role::MenuItemRadio)
                    .toggled(Some(at) == chosen)
                    .key(("choice", at)),
                )
            })
            .collect();
        let list = scroll(
            Axis::Down,
            column(items).arrow_navigation().role(Role::Menu),
        )
        .max_content_size(SEARCHED_LIST);
        let mut filter = search_entry(search, "", searched).autofocus().key("search");
        if let Some(at) = first_match {
            filter = filter.on_submit(picked(at));
        }
        let menu = crate::column![filter, list.key("list")]
            .spacing(MENU_PADDING)
            .margin(Insets::all(MENU_PADDING));
        View::from(
            crate::overlay![menu]
                .min_size(SEARCHED_MENU_WIDTH, 0.0)
                .clip()
                .part(Tier::Menu),
        )
        .styled(crate::menu::card_corners)
    });
    SearchComboRow {
        line: if several {
            opening_line()
        } else {
            crate::overlay(Vec::<View<M>>::new()).into()
        },
        title: title.into(),
        subtitle: String::new(),
        shown: shown.map(|shown| shown.name.clone()).unwrap_or_default(),
        value,
        menu,
        closed: None,
        error: None,
    }
}

impl<M> SearchComboRow<M> {
    /// Its subtitle, under its title; none while empty.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// Tells `opened` as its menu opens.
    pub fn on_open(mut self, opened: M) -> Self {
        if self.menu.is_some() {
            self.line.handlers_mut().press = Some(opened);
        }
        self
    }

    /// Tells `closed` as its menu closes, whatever closed it.
    pub fn on_close(mut self, closed: M) -> Self {
        self.closed = Some(closed);
        self
    }

    /// Shows an inline validation error under the choice while `message` is
    /// non-empty.
    pub fn error(mut self, message: impl Into<String>) -> Self {
        let message = message.into();
        self.error = (!message.is_empty()).then_some(message);
        self
    }
}

impl<M: 'static> From<SearchComboRow<M>> for View<M> {
    fn from(search_combo_row: SearchComboRow<M>) -> Self {
        let SearchComboRow {
            mut line,
            title,
            subtitle,
            shown,
            mut value,
            menu,
            closed,
            error,
        } = search_combo_row;
        let several = menu.is_some();
        if let Some(menu) = menu {
            value.push(View::from(icon("pan-down-symbolic", 16.0)).owned_popover(
                Side::Bottom,
                menu,
                closed,
            ));
        }
        let value: View<M> = row(value
            .into_iter()
            .map(|part| part.align(Align::Center, Align::Center)))
        .spacing(8.0)
        .align(Align::End, Align::Center)
        .into();
        let control: View<M> = match error {
            Some(message) => crate::column![value, error_label(message)]
                .spacing(4.0)
                .align(Align::End, Align::Center)
                .into(),
            None => value,
        };
        let access = line.handlers_mut().access.get_or_insert_with(Box::default);
        access
            .role
            .get_or_insert(if several { Role::ComboBox } else { Role::Group });
        access.name.get_or_insert(title.clone());
        access.description.get_or_insert(subtitle.clone());
        access.shows.get_or_insert(shown);
        fill_line(line, form_line(title, subtitle, control))
    }
}

impl<M: 'static> IntoView<M> for SearchComboRow<M> {}

impl<M: 'static> Widget for SearchComboRow<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            line: change(self.line),
            ..self
        }
    }
}

pub(crate) const SPIN_FIELD: f32 = 48.0;
pub(crate) const SPIN_BUTTON: f32 = crate::button::SMALL;
pub(crate) const SPIN_SPACING: f32 = 8.0;
const NESTED_INDENT: f32 = 24.0;

/// The steps a spin row's value is kept within and moved by; past one
/// end, a value that wraps comes round to the other.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Steps {
    pub lower: f64,
    pub upper: f64,
    pub step: f64,
    pub wraps: bool,
}

impl Steps {
    /// Creates a non-wrapping numeric range from `lower` to `upper` advancing by `step`.
    #[must_use]
    pub const fn new(lower: f64, upper: f64, step: f64) -> Self {
        Self {
            lower,
            upper,
            step,
            wraps: false,
        }
    }

    /// Wraps values stepping past `upper` back to `lower` and vice versa.
    #[must_use]
    pub const fn wrapping(self) -> Self {
        Self {
            wraps: true,
            ..self
        }
    }

    fn within(self, value: f64) -> f64 {
        let lower = if self.lower.is_nan() { 0.0 } else { self.lower };
        let upper = if self.upper.is_nan() {
            lower
        } else {
            self.upper
        };
        let (lower, upper) = if lower <= upper {
            (lower, upper)
        } else {
            (upper, lower)
        };
        if value.is_nan() {
            return lower;
        }
        if self.wraps && value > upper {
            lower
        } else if self.wraps && value < lower {
            upper
        } else {
            value.clamp(lower, upper)
        }
    }

    fn can_lower(self, value: f64) -> bool {
        self.wraps || value > self.lower
    }

    fn can_raise(self, value: f64) -> bool {
        self.wraps || value < self.upper
    }
}

/// A row with a number, from [`spin_row`]: its title, a subtitle under
/// it, the number in a field, then a button down and a button up a step.
/// What is typed stays in the field until Enter is pressed or the field is
/// left, when it is read within its steps.
#[must_use]
pub struct SpinRow<M> {
    line: View<M>,
    title: String,
    subtitle: String,
    number: Number<M>,
    error: Option<String>,
}

struct Number<M> {
    text: String,
    value: f64,
    steps: Steps,
    set: Rc<dyn Fn(f64) -> M>,
}

impl<M: 'static> Number<M> {
    fn new(value: f64, steps: Steps, set: impl Fn(f64) -> M + 'static) -> Self {
        let text = if value.fract() == 0.0 {
            format!("{value:.0}")
        } else {
            value.to_string()
        };
        Self {
            text,
            value,
            steps,
            set: Rc::new(set),
        }
    }

    fn field(&self, field: crate::widgets::Entry<M>) -> View<M> {
        let (value, steps, set) = (self.value, self.steps, Rc::clone(&self.set));
        View::from(field.numeric()).on_read(move |typed| {
            let parsed = typed.trim().parse::<f64>().ok().filter(|n| n.is_finite())?;
            let typed = steps.within(parsed);
            #[expect(
                clippy::float_cmp,
                reason = "the number shown, read back unchanged, is the same number"
            )]
            let changed = typed != value;
            changed.then(|| set(typed))
        })
    }

    fn step(&self, name: &str, by: f64) -> View<M> {
        let can = if by < 0.0 {
            self.steps.can_lower(self.value)
        } else {
            self.steps.can_raise(self.value)
        };
        crate::overlay![icon(name, 16.0).align(Align::Center, Align::Center)]
            .accessible_name(step_name(name))
            .on_press((self.set)(
                self.steps.within(self.value + by * self.steps.step),
            ))
            .enabled(can)
            .opacity(if can { 1.0 } else { DISABLED })
            .key(name.to_owned())
            .into()
    }
}

/// A row titled `title` with `value` kept within `steps`, telling `set`
/// with each number it is set to.
#[track_caller]
pub fn spin_row<M: 'static>(
    title: impl Into<String>,
    value: f64,
    steps: Steps,
    set: impl Fn(f64) -> M + 'static,
) -> SpinRow<M> {
    SpinRow {
        line: crate::overlay(Vec::<View<M>>::new()).into(),
        title: title.into(),
        subtitle: String::new(),
        number: Number::new(value, steps, set),
        error: None,
    }
}

impl<M> SpinRow<M> {
    /// Its subtitle, under its title; none while empty.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// Its number written as `text`, in place of in plain digits.
    pub fn shown_as(mut self, text: impl Into<String>) -> Self {
        self.number.text = text.into();
        self
    }

    /// Shows an inline validation error under the field and rims the field in
    /// the error color while `message` is non-empty.
    pub fn error(mut self, message: impl Into<String>) -> Self {
        let message = message.into();
        self.error = (!message.is_empty()).then_some(message);
        self
    }
}

impl<M: 'static> From<SpinRow<M>> for View<M> {
    fn from(spin_row: SpinRow<M>) -> Self {
        let SpinRow {
            mut line,
            title,
            subtitle,
            number,
            error,
        } = spin_row;
        let access = line.handlers_mut().access.get_or_insert_with(Box::default);
        access.role.get_or_insert(Role::Group);
        access.name.get_or_insert(title.clone());
        access.description.get_or_insert(subtitle.clone());
        let mut field = crate::overlay![
            number
                .field(
                    entry(&number.text)
                        .accessible_name(title.clone())
                        .accessible_description(subtitle.clone())
                        .centered()
                        .max_width(SPIN_FIELD),
                )
                .align(Align::Fill, Align::Center)
                .margin(Insets::x(8.0))
        ]
        .min_size(SPIN_FIELD, SPIN_BUTTON)
        .radius(crate::button::SMALL_RADIUS)
        .clip()
        .background(Paint::Foreground(0.1))
        .focus_within()
        .align(Align::End, Align::Center)
        .key("field");
        if error.is_some() {
            field = field.border(1.0, paint::ERROR);
        }
        let step = |name: &str, by: f64| {
            number
                .step(name, by)
                .min_size(SPIN_BUTTON, SPIN_BUTTON)
                .radius(crate::button::SMALL_RADIUS)
                .align(Align::Center, Align::Center)
                .background(Paint::Foreground(0.1))
                .hover_background(Paint::Foreground(0.15))
                .pressed_background(Paint::Foreground(0.3))
                .color_transition(Spring::QUICK)
                .press_scale()
        };
        let row_controls = crate::row![
            field,
            step("list-remove-symbolic", -1.0),
            step("list-add-symbolic", 1.0),
        ]
        .spacing(SPIN_SPACING);
        let control: View<M> = match error {
            Some(message) => crate::column![row_controls, error_label(message)]
                .spacing(4.0)
                .align(Align::End, Align::Center)
                .into(),
            None => row_controls.into(),
        };
        fill_line(line, form_line(title, subtitle, control)).focus_within()
    }
}

impl<M: 'static> IntoView<M> for SpinRow<M> {}

impl<M: 'static> Widget for SpinRow<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            line: change(self.line),
            ..self
        }
    }
}

fn step_name(icon: &str) -> String {
    if icon == "list-remove-symbolic" {
        tr!("decrease")
    } else {
        tr!("increase")
    }
}

pub(crate) const SPIN_BUTTON_HEIGHT: f32 = 34.0;
pub(crate) const SPIN_BUTTON_RADIUS: f32 = crate::button::REGULAR_RADIUS;
pub(crate) const SPIN_BUTTON_STEP: f32 = 32.0;
pub(crate) const SPIN_BUTTON_TEXT: f32 = 14.0;

/// A number in a field with a button down and a button up a step after
/// it, all on one pill, from [`spin_button`]. What is typed stays in the
/// field until Enter is pressed or the field is left, when it is read
/// within its steps.
#[must_use]
pub struct SpinButton<M> {
    pill: View<M>,
    number: Number<M>,
}

/// A spin button with `value` kept within `steps`, telling `set` with each
/// number it is set to.
#[track_caller]
pub fn spin_button<M: 'static>(
    value: f64,
    steps: Steps,
    set: impl Fn(f64) -> M + 'static,
) -> SpinButton<M> {
    SpinButton {
        pill: crate::row(Vec::<View<M>>::new())
            .min_size(0.0, SPIN_BUTTON_HEIGHT)
            .radius(SPIN_BUTTON_RADIUS)
            .clip()
            .background(Paint::Foreground(0.1))
            .focus_within()
            .into(),
        number: Number::new(value, steps, set),
    }
}

impl<M> SpinButton<M> {
    /// Its number written as `text`, in place of in plain digits.
    pub fn shown_as(mut self, text: impl Into<String>) -> Self {
        self.number.text = text.into();
        self
    }
}

impl<M: 'static> From<SpinButton<M>> for View<M> {
    fn from(spin_button: SpinButton<M>) -> Self {
        let SpinButton { mut pill, number } = spin_button;
        // Named, it holds its field and buttons as one, the field called
        // as it is.
        let mut field = entry(&number.text).max_width(FIELD_WIDTH.0);
        if let Some(access) = pill.handlers.get_mut().and_then(|h| h.access.as_mut())
            && let Some(name) = access.name.clone()
        {
            access.role.get_or_insert(Role::Group);
            field = field.accessible_name(name);
        }
        let field = number
            .field(field)
            .align(Align::Start, Align::Center)
            .margin(Insets {
                left: SPIN_BUTTON_TEXT,
                ..Insets::default()
            })
            .key("field");
        let line = |at: &str| {
            empty()
                .min_size(1.0, 0.0)
                .background(Paint::Foreground(0.1))
                .key(("line", at.to_owned()))
        };
        let step = |name: &str, by: f64| {
            number
                .step(name, by)
                .min_size(SPIN_BUTTON_STEP, 0.0)
                .hover_background(Paint::Foreground(0.05))
                .pressed_background(Paint::Foreground(0.15))
                .color_transition(Spring::QUICK)
        };
        if let Kind::Boxed(boxed) = &mut pill.kind {
            boxed.children = vec![
                field,
                line("down"),
                step("list-remove-symbolic", -1.0),
                line("up"),
                step("list-add-symbolic", 1.0),
            ];
        }
        pill
    }
}

impl<M: 'static> IntoView<M> for SpinButton<M> {}

impl<M: 'static> Widget for SpinButton<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            pill: change(self.pill),
            ..self
        }
    }
}

/// A row over rows of its own, from [`expander_row`]: its title, a
/// subtitle under it and views before them, over the rows it shows while
/// expanded. It can carry a switch saying whether it may expand at all.
#[must_use]
pub struct ExpanderRow<M> {
    column: View<M>,
    title: String,
    subtitle: String,
    prefixes: Vec<View<M>>,
    controlled: Option<(bool, M)>,
    default_expanded: bool,
    enable: Option<(bool, M)>,
    rows: Vec<View<M>>,
}

/// A row titled `title` over `rows`; clicking its header expands or collapses
/// `rows` without component state unless [`ExpanderRow::on_expand`] is set.
#[doc(alias = "accordion")]
#[doc(alias = "collapsible")]
#[doc(alias = "disclosure")]
#[track_caller]
pub fn expander_row<M>(
    title: impl Into<String>,
    rows: impl IntoIterator<Item = impl IntoView<M>>,
) -> ExpanderRow<M> {
    ExpanderRow {
        column: column(Vec::<View<M>>::new()).into(),
        title: title.into(),
        subtitle: String::new(),
        prefixes: Vec::new(),
        controlled: None,
        default_expanded: false,
        enable: None,
        rows: rows.into_iter().map(Into::into).collect(),
    }
}

impl<M> ExpanderRow<M> {
    /// Its subtitle, under its title; none while empty.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// A view before its title, after the ones given before.
    pub fn prefix(mut self, prefix: impl IntoView<M>) -> Self {
        self.prefixes.push(prefix.into());
        self
    }

    /// Views before its title, after the ones given before.
    pub fn prefixes(mut self, prefixes: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.prefixes.extend(prefixes.into_iter().map(Into::into));
        self
    }

    /// Starts an uncontrolled expander row expanded or collapsed.
    pub fn default_expanded(mut self, expanded: bool) -> Self {
        self.default_expanded = expanded;
        self
    }

    /// Controls expansion from component state, telling `toggled` when the
    /// header is pressed.
    pub fn on_expand(mut self, expanded: bool, toggled: M) -> Self {
        self.controlled = Some((expanded, toggled));
        self
    }

    /// A switch on it, `on` or off, showing whether it may expand at all
    /// and telling `flipped` as it is pressed; it does not expand while
    /// off.
    pub fn enable_switch(mut self, on: bool, flipped: M) -> Self {
        self.enable = Some((on, flipped));
        self
    }
}

fn disclosure_chevron<M>(expanded: bool) -> View<M> {
    icon("go-next-symbolic", 16.0)
        .opacity(DIM)
        .align(Align::Center, Align::Center)
        .turn(if expanded { 90.0 } else { 0.0 })
        .animate(Spring::QUICK)
        .key("chevron")
        .into()
}

fn expander_rows_body<M>(rows: Vec<View<M>>) -> Vec<View<M>> {
    let mut body = Vec::with_capacity(rows.len() * 2);
    for (at, row) in rows.into_iter().enumerate() {
        body.push(
            empty()
                .min_size(0.0, 1.0)
                .background(paint::LIST_SEPARATOR)
                .hidden_from_access()
                .key(("sep", at)),
        );
        body.push(
            row.margin(Insets {
                left: NESTED_INDENT,
                ..Insets::default()
            })
            .key(("row", at)),
        );
    }
    body
}

fn enable_suffix<M>(title: &str, enable: Option<(bool, M)>) -> Vec<View<M>> {
    let mut suffixes = Vec::new();
    if let Some((on, flipped)) = enable {
        suffixes.push(
            switch(on)
                .on_press(flipped)
                .accessible_name(title.to_owned())
                .key("enable"),
        );
    }
    suffixes
}

impl<M> From<ExpanderRow<M>> for View<M> {
    fn from(expander_row: ExpanderRow<M>) -> Self {
        let ExpanderRow {
            mut column,
            title,
            subtitle,
            prefixes,
            controlled,
            default_expanded,
            enable,
            rows,
        } = expander_row;
        let enabled = enable.as_ref().is_none_or(|(on, _)| *on);
        let mut suffixes = enable_suffix(&title, enable);
        if let Some((expanded, toggled)) = controlled {
            let expanded = expanded && enabled;
            if enabled {
                suffixes.push(disclosure_chevron(expanded));
            }
            let mut header = list_row(title)
                .subtitle(subtitle)
                .prefixes(prefixes)
                .suffixes(suffixes)
                .in_form()
                .on_press_maybe(enabled.then_some(toggled))
                .key("header");
            if enabled {
                header = header.expanded(expanded);
            }
            let mut parts: Vec<View<M>> = vec![header.into()];
            if expanded {
                parts.push(
                    crate::column(expander_rows_body(rows))
                        .clip()
                        .animate(Spring::SWIFT)
                        .collapse_transition()
                        .key("rows")
                        .into(),
                );
            }
            column.kind = View::from(crate::column(parts)).kind;
            return column;
        }
        let initial = default_expanded && enabled;
        if enabled {
            let mut chevron = disclosure_chevron(initial);
            chevron.look_mut().owned_turn = Some((initial, 90.0));
            suffixes.push(chevron);
        }
        let mut header: View<M> = list_row(title)
            .subtitle(subtitle)
            .prefixes(prefixes)
            .suffixes(suffixes)
            .in_form()
            .key("header")
            .into();
        if !enabled {
            column.kind = View::from(crate::column([header])).kind;
            return column;
        }
        header.handlers_mut().toggle_expand = true;
        header = header
            .hover_background(paint::LIST_ROW_HOVER)
            .pressed_background(paint::LIST_ROW_PRESSED)
            .color_transition(Spring::QUICK);
        let body_stack: View<M> = crate::view::owned_stack(
            initial,
            [
                empty().key(false),
                crate::column(expander_rows_body(rows))
                    .clip()
                    .animate(Spring::SWIFT)
                    .collapse_transition()
                    .key(true)
                    .into(),
            ],
        )
        .key("rows")
        .into();
        column.kind = View::from(crate::column([header, body_stack])).kind;
        column
    }
}

impl<M> IntoView<M> for ExpanderRow<M> {}

impl<M> Widget for ExpanderRow<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            column: change(self.column),
            ..self
        }
    }
}

/// A styled multiline text area, from [`text_area`]: wraps an editable or
/// read-only multiline [`crate::Entry`] inside a rounded field container with
/// consistent padding, surface fill, and focus ring.
#[must_use]
pub struct TextArea<M> {
    box_view: View<M>,
    field: crate::widgets::Entry<M>,
    min_height: f32,
    max_height: Option<f32>,
    error: Option<String>,
}

const TEXT_AREA_MIN_HEIGHT: f32 = 88.0;
/// Inner padding around a [`TextArea`]'s text.
const TEXT_AREA_PADDING: f32 = 12.0;

/// A styled multiline text area holding `text`.
///
/// Borrows `text` as `&str` to match [`crate::entry`], since callers usually
/// pass a field from component state on every rebuild.
#[doc(alias = "multiline")]
#[doc(alias = "editor")]
#[track_caller]
pub fn text_area<M>(text: &str) -> TextArea<M> {
    TextArea {
        box_view: crate::overlay(Vec::<View<M>>::new())
            .radius(LIST_RADIUS)
            .clip()
            .background(Paint::Foreground(0.08))
            .focus_within()
            .into(),
        field: entry(text).multiline(),
        min_height: TEXT_AREA_MIN_HEIGHT,
        max_height: None,
        error: None,
    }
}

/// A read-only monospace multiline text view suited to streaming logs and
/// transcripts, backed by paragraph-incremental layout and viewport-sliced
/// rendering with full cross-line selection, find highlights, and copy.
///
/// Borrows `text` as `&str` to match [`crate::entry`], since callers usually
/// pass a buffer from component state on every rebuild.
#[doc(alias = "console")]
#[doc(alias = "transcript")]
#[track_caller]
pub fn log_view<M>(text: &str) -> TextArea<M> {
    text_area(text).font(Font::MONOSPACE).read_only()
}

impl<M> TextArea<M> {
    /// Dimmed placeholder text shown while empty.
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.field = self.field.placeholder(text);
        self
    }

    /// Sets the text font (`Font::BODY` by default).
    pub fn font(mut self, font: Font) -> Self {
        self.field = self.field.font(font);
        self
    }

    /// Disallows editing while keeping text selection and copy active.
    pub fn read_only(mut self) -> Self {
        self.field = self.field.read_only();
        self
    }

    /// Shows a left gutter with logical line numbers.
    pub fn line_numbers(mut self) -> Self {
        self.field = self.field.line_numbers();
        self
    }

    /// Highlights every case-insensitive occurrence of `query`, emphasizing
    /// match `active`.
    pub fn find(mut self, query: &str, active: Option<usize>) -> Self {
        self.field = self.field.find(query, active);
        self
    }

    /// Highlights byte `ranges`, emphasizing `active`.
    pub fn highlights(
        mut self,
        ranges: impl IntoIterator<Item = std::ops::Range<usize>>,
        active: Option<usize>,
    ) -> Self {
        self.field = self.field.highlights(ranges, active);
        self
    }

    /// Styles byte ranges of the text with colors, weights, italics,
    /// monospace, or underlines.
    pub fn spans(mut self, spans: impl IntoIterator<Item = crate::view::TextSpan>) -> Self {
        self.field = self.field.spans(spans);
        self
    }

    /// Sets minimum height in logical pixels (default 88 px).
    pub fn min_height(mut self, height: impl Into<Length>) -> Self {
        self.min_height = height.into().0;
        self
    }

    /// Caps height in logical pixels; lines past this scroll inside the field.
    pub fn max_height(mut self, height: impl Into<Length>) -> Self {
        self.max_height = Some(height.into().0);
        self
    }

    /// Shows an inline validation error under the text area and rims its box
    /// in the error color while `message` is non-empty.
    pub fn error(mut self, message: impl Into<String>) -> Self {
        let message = message.into();
        self.error = (!message.is_empty()).then_some(message);
        self
    }

    /// Tells what `edited` makes of the text after each edit.
    pub fn on_input(mut self, edited: impl Fn(String) -> M + 'static) -> Self {
        self.field = self.field.on_input(edited);
        self
    }

    /// Tells `message` on Ctrl+Enter (or plain Enter when [`Self::submit_on_enter`] is set).
    pub fn on_submit(mut self, message: M) -> Self {
        self.field = self.field.on_submit(message);
        self
    }

    /// Submits on plain Enter and inserts a newline on Shift+Enter.
    pub fn submit_on_enter(mut self) -> Self {
        self.field = self.field.submit_on_enter();
        self
    }
}

impl<M> From<TextArea<M>> for View<M> {
    fn from(area: TextArea<M>) -> Self {
        let TextArea {
            mut box_view,
            field,
            min_height,
            max_height,
            error,
        } = area;
        box_view.kind = Kind::Overlay(vec![
            crate::overlay![field.margin(Insets::all(TEXT_AREA_PADDING))]
                .radius(LIST_RADIUS)
                .clip()
                .into(),
        ]);
        box_view = box_view.min_size(0.0, min_height);
        if let Some(most) = max_height {
            box_view = box_view.max_height(most);
        }
        match error {
            Some(message) => {
                crate::column![box_view.border(1.0, paint::ERROR), error_label(message),]
                    .spacing(4.0)
                    .into()
            }
            None => box_view,
        }
    }
}

impl<M> IntoView<M> for TextArea<M> {}

impl<M> Widget for TextArea<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            box_view: change(self.box_view),
            ..self
        }
    }
}

/// A search field pill, from [`search_entry`]: leading search icon, text entry,
/// optional trailing clear button while non-empty, and optional trailing controls
/// (such as match counters or next/previous/close buttons).
///
/// Autofocus is opt-in via [`Self::autofocus`] so pages and settings dialogs do
/// not steal focus on open.
#[must_use]
pub struct SearchEntry<M> {
    pill: View<M>,
    text: String,
    placeholder: String,
    edited: Rc<dyn Fn(String) -> M>,
    autofocus: bool,
    focus_on_show: bool,
    enabled: bool,
    on_focus: Option<Rc<dyn Fn(bool) -> M>>,
    on_submit: Option<M>,
    suffixes: Vec<View<M>>,
}

/// A field `text` is searched for in, `placeholder` (or "Search" when that
/// is empty) dimmed in it while it is empty, a magnifier before it; typed in,
/// it tells `edited`. Shows a clear button at its trailing end while non-empty.
///
/// Borrows `text` as `&str` to match [`crate::entry`], since callers usually
/// pass a query string from component state on every rebuild.
#[track_caller]
pub fn search_entry<M: 'static>(
    text: &str,
    placeholder: impl Into<String>,
    edited: impl Fn(String) -> M + 'static,
) -> SearchEntry<M> {
    let placeholder = placeholder.into();
    let placeholder = if placeholder.is_empty() {
        tr!("search")
    } else {
        placeholder
    };
    SearchEntry {
        pill: crate::overlay(Vec::<View<M>>::new())
            .min_size(0.0, SPIN_BUTTON_HEIGHT)
            .radius(SPIN_BUTTON_RADIUS)
            .clip()
            .background(Paint::Foreground(0.1))
            .focus_within()
            .into(),
        text: text.to_owned(),
        placeholder,
        edited: Rc::new(edited),
        autofocus: false,
        focus_on_show: false,
        enabled: true,
        on_focus: None,
        on_submit: None,
        suffixes: Vec::new(),
    }
}

impl<M: 'static> SearchEntry<M> {
    /// Gives the inner search field keyboard focus when it first shows.
    pub fn autofocus(mut self) -> Self {
        self.autofocus = true;
        self
    }

    /// Gives the inner search field keyboard focus when shown if nothing else
    /// took focus.
    pub fn focus_on_show(mut self) -> Self {
        self.focus_on_show = true;
        self
    }

    /// Enables or disables the search field and its trailing controls.
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    /// Tells what `focused` makes of whether the inner search field has focus.
    pub fn on_focus(mut self, focused: impl Fn(bool) -> M + 'static) -> Self {
        self.on_focus = Some(Rc::new(focused));
        self
    }

    /// Tells `message` when Enter is pressed inside the search field.
    pub fn on_submit(mut self, message: M) -> Self {
        self.on_submit = Some(message);
        self
    }

    /// Appends a trailing control inside the right end of the search pill.
    pub fn suffix(mut self, view: impl IntoView<M>) -> Self {
        self.suffixes.push(view.into());
        self
    }

    /// Appends trailing controls inside the right end of the search pill.
    pub fn suffixes(mut self, views: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.suffixes.extend(views.into_iter().map(Into::into));
        self
    }
}

impl<M: 'static> From<SearchEntry<M>> for View<M> {
    fn from(search: SearchEntry<M>) -> Self {
        let SearchEntry {
            mut pill,
            text,
            placeholder,
            edited,
            autofocus,
            focus_on_show,
            enabled,
            on_focus,
            on_submit,
            suffixes,
        } = search;
        let clear = (!text.is_empty()).then(|| {
            crate::widgets::inline_icon_button("edit-clear-symbolic", tr!("clear"))
                .on_press(edited(String::new()))
                .fade_transition(Spring::QUICK)
                .key("clear")
        });
        let has_trailing = clear.is_some() || !suffixes.is_empty();
        let on_input = Rc::clone(&edited);
        let mut field = entry(&text)
            .placeholder(placeholder)
            .role(Role::SearchInput)
            .on_input(move |typed| on_input(typed))
            .expand_width()
            .align(Align::Fill, Align::Center)
            .key("field");
        if autofocus {
            field = field.autofocus();
        }
        if focus_on_show {
            field = field.focus_on_show();
        }
        if !enabled {
            field = field.enabled(false);
            pill = pill.enabled(false);
        }
        if let Some(focused) = on_focus {
            field = field.on_focus(move |has_focus| focused(has_focus));
        }
        if let Some(submitted) = on_submit {
            field = field.on_submit(submitted);
        }
        let trailing: Vec<View<M>> = suffixes.into_iter().map(compact_inline).collect();
        let inner = crate::row![
            icon("system-search-symbolic", 16.0)
                .opacity(DIM)
                .align(Align::Center, Align::Center),
            field,
            ..clear,
            ..trailing,
        ]
        .spacing(6.0)
        .margin(Insets {
            top: 0.0,
            right: if has_trailing { 3.0 } else { SPIN_BUTTON_TEXT },
            bottom: 0.0,
            left: SPIN_BUTTON_TEXT,
        });
        pill.kind = Kind::Overlay(vec![inner.into()]);
        pill
    }
}

impl<M: 'static> IntoView<M> for SearchEntry<M> {}

impl<M: 'static> Widget for SearchEntry<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            pill: change(self.pill),
            ..self
        }
    }
}

/// Reveals `content` smoothly on [`Spring::SWIFT`] while `revealed` is true
/// and collapses its height to zero when false.
#[doc(alias = "accordion")]
#[doc(alias = "collapsible")]
#[doc(alias = "disclosure")]
#[track_caller]
pub fn revealer<M>(revealed: bool, content: impl IntoView<M>) -> View<M> {
    let inner = revealed.then(|| {
        crate::overlay![content.into()]
            .clip()
            .animate(Spring::SWIFT)
            .collapse_transition()
            .key("revealer")
    });
    crate::column![..inner].into()
}

/// A collapsible bar holding `entry`, sliding and fading open on
/// [`Spring::SWIFT`] while `revealed` is true and folding shut when false.
#[track_caller]
pub fn search_bar<M>(revealed: bool, entry: impl IntoView<M>) -> View<M> {
    use crate::preferences::{NARROW_PAGE, NARROW_PAGE_SIDES, PAGE_MOST, PAGE_SIDES};
    let content_most = PAGE_MOST - 2.0 * PAGE_SIDES;
    revealer(
        revealed,
        crate::overlay![entry.into()]
            .clamp(content_most, content_most)
            .align(Align::Fill, Align::Center)
            .margin(Insets::xy(PAGE_SIDES, 6.0))
            .below_width(
                NARROW_PAGE,
                empty()
                    .clamp(content_most, content_most)
                    .align(Align::Fill, Align::Center)
                    .margin(Insets::xy(NARROW_PAGE_SIDES, 6.0)),
            ),
    )
}

/// A list row showing a title, optional subtitle, optional trailing value text
/// or accessories, and an inline progress or threshold level bar.
#[must_use]
pub struct ProgressRow<M> {
    line: View<M>,
    title: String,
    subtitle: String,
    value_text: String,
    fraction: f32,
    warn_at: Option<f32>,
    danger_at: Option<f32>,
    prefixes: Vec<View<M>>,
    suffixes: Vec<View<M>>,
}

/// A list row displaying `title` and a progress bar at `fraction` (`0.0..=1.0`).
#[track_caller]
pub fn progress_row<M>(title: impl Into<String>, fraction: f32) -> ProgressRow<M> {
    ProgressRow {
        line: crate::overlay(Vec::<View<M>>::new()).into(),
        title: title.into(),
        subtitle: String::new(),
        value_text: String::new(),
        fraction: if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        },
        warn_at: None,
        danger_at: None,
        prefixes: Vec::new(),
        suffixes: Vec::new(),
    }
}

impl<M> ProgressRow<M> {
    /// Sets secondary text shown under the title; omitted while empty.
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// Trailing tabular status label beside the title (for example `"42%"` or
    /// `"1.2 / 3.0 GB"`).
    pub fn value_text(mut self, text: impl Into<String>) -> Self {
        self.value_text = text.into();
        self
    }

    /// Switches the bar to a warning tint at or above `threshold` (`0.0..=1.0`).
    pub fn warn_at(mut self, threshold: f32) -> Self {
        self.warn_at = Some(threshold);
        self
    }

    /// Switches the bar to an error/destructive tint at or above `threshold` (`0.0..=1.0`).
    pub fn danger_at(mut self, threshold: f32) -> Self {
        self.danger_at = Some(threshold);
        self
    }

    /// Appends a leading widget before the title.
    pub fn prefix(mut self, view: impl IntoView<M>) -> Self {
        self.prefixes.push(view.into());
        self
    }

    /// Appends a trailing widget after the title and value text.
    pub fn suffix(mut self, view: impl IntoView<M>) -> Self {
        self.suffixes.push(view.into());
        self
    }
}

impl<M> From<ProgressRow<M>> for View<M> {
    fn from(row: ProgressRow<M>) -> Self {
        let ProgressRow {
            line,
            title,
            subtitle,
            value_text,
            fraction,
            warn_at,
            danger_at,
            prefixes,
            suffixes,
        } = row;
        let value = (!value_text.is_empty()).then(|| {
            label(value_text)
                .font(Font::SMALL.tabular())
                .color(Paint::Foreground(meridian_style::DIM))
                .align(Align::End, Align::Center)
        });
        let header = crate::row![
            ..prefixes
                .into_iter()
                .map(|view| view.align(Align::Start, Align::Center)),
            titles(title, subtitle).expand_width(),
            ..value,
            ..suffixes
                .into_iter()
                .map(|view| view.align(Align::End, Align::Center)),
        ]
        .spacing(ROW_SPACING);
        let bar: View<M> = if warn_at.is_some() || danger_at.is_some() {
            let clamped = if fraction.is_finite() {
                fraction.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut bar = crate::controls::level_bar(fraction, 1.0)
                .accessible_progress(f64::from(clamped) * 100.0, (0.0, 100.0));
            if let Some(threshold) = warn_at {
                bar = bar.warn_at(threshold);
            }
            if let Some(threshold) = danger_at {
                bar = bar.danger_at(threshold);
            }
            bar.into()
        } else {
            crate::controls::progress(paint::ACCENT, fraction)
        };
        let body = crate::column![header, bar]
            .spacing(6.0)
            .align(Align::Fill, Align::Center)
            .into();
        fill_line(line, body)
    }
}

impl<M> Widget for ProgressRow<M> {
    type Message = M;

    fn with_view(mut self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        self.line = change(self.line);
        self
    }
}

impl<M> IntoView<M> for ProgressRow<M> {}

/// One item of a [`toggle_group`]: text, a symbolic icon with tooltip, or a
/// custom view, telling its message when pressed.
#[must_use]
pub struct Toggle<M> {
    content: View<M>,
    accessible_name: String,
    tooltip: String,
    pressed: M,
}

impl<M> Toggle<M> {
    /// A text option in a [`toggle_group`].
    #[track_caller]
    pub fn text(text: impl Into<String>, pressed: M) -> Self {
        let text = text.into();
        Self {
            content: label(text.clone()).into(),
            accessible_name: text,
            tooltip: String::new(),
            pressed,
        }
    }

    /// A symbolic icon option in a [`toggle_group`], with `tooltip` as its
    /// accessible label and hover tooltip.
    #[track_caller]
    pub fn icon(icon_name: impl Into<String>, tooltip: impl Into<String>, pressed: M) -> Self {
        let tooltip = tooltip.into();
        Self {
            content: icon(icon_name, 16.0).into(),
            accessible_name: tooltip.clone(),
            tooltip,
            pressed,
        }
    }

    /// A custom view option in a [`toggle_group`].
    pub fn custom(view: impl IntoView<M>, pressed: M) -> Self {
        Self {
            content: view.into(),
            accessible_name: String::new(),
            tooltip: String::new(),
            pressed,
        }
    }

    /// Sets a hover tooltip (and accessible label when none is set) on this option.
    pub fn tooltip(mut self, tooltip: impl Into<String>) -> Self {
        let tooltip = tooltip.into();
        if self.accessible_name.is_empty() {
            self.accessible_name.clone_from(&tooltip);
        }
        self.tooltip = tooltip;
        self
    }

    /// Sets the accessible label on this option without adding a hover tooltip.
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = name.into();
        self
    }
}

fn toggle_track<M>(count: usize, chosen: Option<usize>, raised: Paint) -> View<M> {
    let slots = (0..count).map(|slot| {
        if chosen == Some(slot) {
            empty()
                .radius_within(TOGGLE_RADIUS, TOGGLE_PADDING)
                .background(raised)
                .animate(Spring::QUICK)
                .fade_transition(Spring::QUICK)
                .key("thumb")
                .styled(|look, style| {
                    if style.shadows_enabled {
                        look.box_shadow = Some(BoxShadow {
                            offset: Point { x: 0.0, y: 1.0 },
                            blur: 3.0,
                            spread: 1.0,
                            color: [0.0, 0.0, 0.024, 0.07],
                            inset: false,
                        });
                    }
                })
        } else {
            empty().key(("gap", slot))
        }
    });
    row(slots)
        .homogeneous()
        .spacing(TOGGLE_PADDING)
        .key("track")
        .into()
}

/// A toggle group: a few `toggles` side by side in a faint pill, the
/// one `chosen` raised on a card that glides between segments; each tells
/// its message as it is pressed.
#[track_caller]
pub fn toggle_group<M>(
    toggles: impl IntoIterator<Item = Toggle<M>>,
    chosen: Option<usize>,
) -> View<M> {
    let items: Vec<Toggle<M>> = toggles.into_iter().collect();
    let count = items.len();
    let raised = Paint::styled(|style| {
        Paint::Color(match style.scheme {
            Scheme::Light => [1.0, 1.0, 1.0, 1.0],
            Scheme::Dark => [1.0, 1.0, 1.0, 0.2],
        })
    });
    let track = toggle_track(count, chosen, raised);
    let buttons = row(items.into_iter().enumerate().map(
        |(
            at,
            Toggle {
                content,
                accessible_name,
                tooltip,
                pressed,
            },
        )| {
            let content = content.margin(Insets {
                left: TOGGLE_SIDES,
                right: TOGGLE_SIDES,
                ..Insets::default()
            });
            let toggle = crate::overlay![content.align(Align::Center, Align::Center)]
                .min_size(TOGGLE, TOGGLE - 2.0 * TOGGLE_PADDING)
                .radius_within(TOGGLE_RADIUS, TOGGLE_PADDING)
                .color_transition(Spring::QUICK)
                .on_press(pressed)
                .role(Role::RadioButton)
                .toggled(chosen == Some(at))
                .key(("toggle", at));
            let toggle = if accessible_name.is_empty() {
                toggle
            } else {
                toggle.accessible_name(accessible_name)
            };
            let toggle = if tooltip.is_empty() {
                toggle
            } else {
                toggle.tooltip(tooltip)
            };
            if chosen == Some(at) {
                View::from(toggle)
            } else {
                View::from(
                    toggle
                        .hover_background(Paint::Foreground(0.07))
                        .pressed_background(Paint::Foreground(0.16)),
                )
            }
        },
    ))
    .homogeneous()
    .spacing(TOGGLE_PADDING)
    .key("buttons");
    crate::overlay![track, buttons]
        .padding(Insets::all(TOGGLE_PADDING))
        .radius(TOGGLE_RADIUS)
        .background(Paint::Foreground(0.1))
        .align(Align::Center, Align::Center)
        .role(Role::RadioGroup)
        .into()
}

#[cfg(test)]
mod tests {
    use super::{SPIN_BUTTON, Steps, spin_row};
    use crate::{WidgetLayout, draw::drawn, tree::Node, view::Key};

    fn keyed<M>(node: &Node<M>, key: Key) -> Option<&Node<M>> {
        if node.key == Some(key) {
            return Some(node);
        }
        node.children.iter().find_map(|child| keyed(child, key))
    }

    #[test]
    fn a_spin_rows_buttons_are_round_in_a_row_of_two_lines() {
        let row = spin_row(
            "Room Between Tiled Windows",
            8.0,
            Steps::new(0.0, 48.0, 1.0),
            |_| (),
        )
        .subtitle("In pixels");
        let node = drawn(row, 600.0, 200.0);
        for name in ["list-remove-symbolic", "list-add-symbolic"] {
            let button = keyed(&node, Key::of(name)).expect(name);
            assert_eq!(
                (button.place.width, button.place.height),
                (SPIN_BUTTON, SPIN_BUTTON),
                "{name}"
            );
        }
    }

    #[test]
    fn a_rows_title_keeps_its_words_whole_beside_a_slider_that_gives_way() {
        use crate::Widget;
        let laid = |width: f32| {
            let slider = crate::empty::<()>()
                .min_size(96.0, 10.0)
                .max_width(280.0)
                .expand_width()
                .key("slider");
            let row = super::list_row("Volume").suffix(slider);
            let node = drawn(row, width, 60.0);
            let title = keyed(&node, Key::of("titles")).expect("titles").place.width;
            let slider = keyed(&node, Key::of("slider")).expect("slider").place.width;
            (title, slider)
        };
        let (title, slider) = laid(260.0);
        let mut typesetter = meridian_text::Typesetter::default();
        let word = typesetter
            .set("Volume", &meridian_text::Font::BODY, None)
            .width;
        assert!(title >= word.floor(), "{title} for a word {word} wide");
        assert!(slider > 96.0, "the slider takes what is left: {slider}");
        assert!((laid(800.0).1 - 280.0).abs() < 0.5, "no wider than it asks");

        let wide = crate::empty::<()>().min_size(280.0, 10.0);
        let row = super::list_row("Volume").suffix(wide);
        let node = drawn(row, 260.0, 60.0);
        let title = keyed(&node, Key::of("titles")).expect("titles").place.width;
        assert!(
            title >= word.floor(),
            "{title} beside one that does not give way"
        );
    }

    #[test]
    fn entry_row_keeps_entry_node_when_suffix_or_error_toggles() {
        use crate::{View, WidgetInput, entry, icon_button};
        let plain: View<()> = super::entry_row("Name", entry("Desk")).into();
        let mut node = drawn(plain, 600.0, 200.0);
        let before = keyed(&node, Key::of("entry"))
            .and_then(crate::input::id_of)
            .expect("drawn entry node");

        let edited: View<()> = super::entry_row("Name", entry("Desktop"))
            .suffix(icon_button("object-select-symbolic", "Apply").on_press(()))
            .error("Too short")
            .into();
        let mut gone = Vec::new();
        node.update(edited, &mut gone);
        let after = keyed(&node, Key::of("entry"))
            .and_then(crate::input::id_of)
            .expect("preserved entry node");
        assert_eq!(
            before, after,
            "entry identity preserved across suffix/error change"
        );
        assert!(gone.is_empty());
    }

    #[test]
    #[expect(
        clippy::allow_attributes,
        reason = "float_cmp in tests differs across clippy versions"
    )]
    #[allow(clippy::float_cmp, reason = "whole numbers")]
    fn steps_keep_a_value_within_them_or_bring_it_round() {
        let hours = Steps::new(0.0, 23.0, 1.0);
        assert_eq!(hours.within(24.0), 23.0);
        assert_eq!(hours.within(-1.0), 0.0);
        assert!(!hours.can_raise(23.0));
        let round = hours.wrapping();
        assert_eq!(round.within(24.0), 0.0);
        assert_eq!(round.within(-1.0), 23.0);
        assert!(round.can_raise(23.0) && round.can_lower(0.0));
    }

    #[test]
    #[expect(
        clippy::allow_attributes,
        reason = "float_cmp in tests differs across clippy versions"
    )]
    #[allow(clippy::float_cmp, reason = "exact boundary values")]
    fn steps_within_handles_inverted_and_nan_bounds() {
        let inverted = Steps::new(10.0, 2.0, 1.0);
        assert_eq!(inverted.within(0.0), 2.0);
        assert_eq!(inverted.within(5.0), 5.0);
        assert_eq!(inverted.within(20.0), 10.0);

        let wrapped = inverted.wrapping();
        assert_eq!(wrapped.within(11.0), 2.0);
        assert_eq!(wrapped.within(1.0), 10.0);

        assert_eq!(Steps::new(2.0, 10.0, 1.0).within(f64::NAN), 2.0);
        assert_eq!(Steps::new(f64::NAN, 10.0, 1.0).within(5.0), 5.0);
        assert_eq!(Steps::new(f64::NAN, 10.0, 1.0).within(-3.0), 0.0);
        assert_eq!(Steps::new(4.0, f64::NAN, 1.0).within(9.0), 4.0);
        assert_eq!(Steps::new(f64::NAN, f64::NAN, 1.0).within(f64::NAN), 0.0);
    }

    #[test]
    fn expander_row_hides_chevron_while_enable_switch_is_off() {
        let disabled_uncontrolled =
            super::expander_row("Proxy", [super::list_row("Host")]).enable_switch(false, ());
        let node = drawn(disabled_uncontrolled, 400.0, 120.0);
        assert!(
            keyed(&node, Key::of("chevron")).is_none(),
            "disabled uncontrolled expander should not show a disclosure chevron"
        );

        let disabled_controlled = super::expander_row("Proxy", [super::list_row("Host")])
            .on_expand(true, ())
            .enable_switch(false, ());
        let node = drawn(disabled_controlled, 400.0, 120.0);
        assert!(
            keyed(&node, Key::of("chevron")).is_none(),
            "disabled controlled expander should not show a disclosure chevron"
        );

        let enabled =
            super::expander_row("Proxy", [super::list_row("Host")]).enable_switch(true, ());
        let node = drawn(enabled, 400.0, 120.0);
        assert!(
            keyed(&node, Key::of("chevron")).is_some(),
            "enabled expander should show a disclosure chevron"
        );
    }

    #[test]
    fn toggle_text_sets_accessible_name_without_hover_tooltip() {
        let group = super::toggle_group(
            [
                super::Toggle::text("Create", 0),
                super::Toggle::text("Restore", 1),
            ],
            Some(0),
        );
        let node = drawn(group, 300.0, 60.0);
        let first = keyed(&node, Key::of(("toggle", 0usize))).expect("first toggle");
        let access = first
            .handlers
            .get()
            .and_then(|h| h.access.as_ref())
            .expect("access metadata");
        assert_eq!(access.name.as_deref(), Some("Create"));
        assert!(
            first
                .handlers
                .get()
                .and_then(|h| h.tooltip.as_ref())
                .is_none(),
            "plain text toggle should not attach a redundant hover tooltip"
        );
    }

    #[test]
    fn search_entry_autofocus_is_opt_in_and_builder_supports_suffix_focus_and_submit() {
        use crate::Widget;
        let plain = super::search_entry("hi", "Find", |_| 0u8);
        let node = drawn(plain, 300.0, 60.0);
        let field = keyed(&node, Key::of("field")).expect("inner entry");
        assert!(
            !field.handlers.autofocus(),
            "plain search_entry must not autofocus by default"
        );

        let rich = super::search_entry("hi", "Find", |_| 0u8)
            .autofocus()
            .on_focus(u8::from)
            .on_submit(7)
            .suffix(crate::label("1/3").key("matches"));
        let mut node = drawn(rich, 300.0, 60.0);
        let field = keyed(&node, Key::of("field")).expect("inner entry");
        assert!(field.handlers.autofocus());
        assert!(field.handlers.get().is_some_and(|h| h.focus.is_some()));
        assert!(keyed(&node, Key::of("matches")).is_some());

        let mut focus = crate::focus::Focus::default();
        let mut typesetter = meridian_text::Typesetter::default();
        focus.keyboard(true);
        focus.mark(&mut node);
        let mut told = Vec::new();
        let enter = crate::Keystroke {
            keysym: crate::Keysym::Return,
            plain: crate::Keysym::Return,
            latin_keysym: Some(crate::Keysym::Return),
            keycode: 36,
            pressed: true,
            repeat: false,
            modifiers: crate::Modifiers::default(),
            text: String::new(),
        };
        focus.key(&mut node, &enter, &mut typesetter, &mut told);
        assert_eq!(told, [7]);

        let shown = super::search_entry("", "Find", |_| 0u8).focus_on_show();
        let node = drawn(shown, 300.0, 60.0);
        let field = keyed(&node, Key::of("field")).expect("inner entry");
        assert!(field.handlers.take_focus());

        let disabled = super::search_entry("hi", "Find", |_| 0u8).enabled(false);
        let node = drawn(disabled, 300.0, 60.0);
        let field = keyed(&node, Key::of("field")).expect("inner entry");
        assert!(node.handlers.insensitive());
        assert!(field.handlers.insensitive());
    }

    #[test]
    fn search_bar_preserves_caller_margins_on_its_child() {
        use crate::{Insets, Widget, WidgetLayout};
        let child = super::search_entry("", "Find", |_| ())
            .margin(Insets {
                top: 40.0,
                ..Insets::default()
            })
            .key("inner");
        let bar = super::search_bar(true, child);
        let node = drawn(bar, 400.0, 120.0);
        let inner = keyed(&node, Key::of("inner")).expect("inner search entry");
        assert!(
            inner.place.y >= 40.0 - 0.5,
            "child top margin should be preserved inside search_bar, got y={}",
            inner.place.y
        );
    }

    #[test]
    fn search_bar_matches_sections_content_width_and_responsive_margins() {
        use crate::{
            Widget,
            preferences::{NARROW_PAGE_SIDES, PAGE_MOST, PAGE_SIDES},
        };

        fn absolute_x<M>(node: &Node<M>, target: Key, acc: f32) -> Option<(f32, f32)> {
            let x = acc + node.place.x;
            if node.key == Some(target) {
                return Some((x, node.place.width));
            }
            node.children
                .iter()
                .find_map(|child| absolute_x(child, target, x))
        }

        let content_most = PAGE_MOST - 2.0 * PAGE_SIDES;
        for (window_w, expected_x, expected_w) in [
            (800.0, (800.0 - content_most) / 2.0, content_most),
            (650.0, PAGE_SIDES, 650.0 - 2.0 * PAGE_SIDES),
            (360.0, NARROW_PAGE_SIDES, 360.0 - 2.0 * NARROW_PAGE_SIDES),
        ] {
            let bar = super::search_bar(true, super::search_entry("", "Find", |_| ()).key("entry"));
            let mut root = Node::new(bar);
            let mut typesetter = meridian_text::Typesetter::default();
            root.allocate_root(
                crate::tree::Place {
                    x: 0.0,
                    y: 0.0,
                    width: window_w,
                    height: 120.0,
                },
                &mut typesetter,
            );
            let (x, w) = absolute_x(&root, Key::of("entry"), 0.0).expect("entry");
            assert!(
                (x - expected_x).abs() < 0.5 && (w - expected_w).abs() < 0.5,
                "at width={window_w}: expected x={expected_x} w={expected_w}, got x={x} w={w}"
            );
        }
    }

    #[test]
    fn dropdown_shows_selected_choice_with_combobox_role_and_menu() {
        let choices = vec!["Name".to_owned(), "Date".to_owned(), "Size".to_owned()];
        let view = super::dropdown(&choices, 1, |idx| idx);
        let node = drawn(view, 200.0, 60.0);
        let update = crate::access::tree(&node, (crate::access::Role::Window, ""), None, &[]);
        let combo = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == accesskit::Role::ComboBox)
            .expect("combobox accessible node");
        assert_eq!(combo.1.label(), Some("Date"));
        assert_eq!(combo.1.value(), Some("Date"));
        assert!(node.closed_popover.is_some());
    }

    #[test]
    fn compact_inline_caps_each_corner_without_rounding_square_ones() {
        use crate::{Widget, WidgetLayout, WidgetLook, empty};

        let suffix = empty::<()>()
            .min_size(34.0, 34.0)
            .radii([9.0, 0.0, 0.0, 9.0])
            .key("custom-suffix");
        let row = super::entry_row("Name", crate::entry("Ada")).suffix(suffix);
        let node = drawn(row, 400.0, 60.0);
        let found = keyed(&node, Key::of("custom-suffix")).expect("inline suffix");
        assert_eq!(
            found.look.radii.map(f32::to_bits),
            [
                crate::button::SMALL_RADIUS,
                0.0,
                0.0,
                crate::button::SMALL_RADIUS,
            ]
            .map(f32::to_bits)
        );
    }

    #[test]
    fn revealer_collapses_when_hidden_and_shows_child_when_revealed() {
        use crate::{Widget, WidgetLayout, empty};

        let hidden = drawn(
            super::revealer::<()>(false, empty().min_size(100.0, 48.0).key("child"))
                .align(crate::Align::Start, crate::Align::Start),
            200.0,
            200.0,
        );
        assert!(hidden.place.height.abs() < 0.01);
        assert!(keyed(&hidden, Key::of("child")).is_none());

        let shown = drawn(
            super::revealer::<()>(true, empty().min_size(100.0, 48.0).key("child"))
                .align(crate::Align::Start, crate::Align::Start),
            200.0,
            200.0,
        );
        assert!(shown.place.height >= 48.0);
        assert!(keyed(&shown, Key::of("child")).is_some());
    }

    #[test]
    fn progress_row_renders_header_value_and_bar() {
        let row = super::progress_row::<()>("Downloading archive.tar.zst", 0.65)
            .subtitle("24 MB/s")
            .value_text("65%")
            .warn_at(0.8)
            .danger_at(0.95);
        let node = drawn(row, 400.0, 120.0);
        let update = crate::access::tree(&node, (crate::access::Role::Window, ""), None, &[]);
        let texts: Vec<&str> = update.nodes.iter().filter_map(|(_, n)| n.value()).collect();
        assert!(texts.contains(&"Downloading archive.tar.zst"));
        assert!(texts.contains(&"24 MB/s"));
        assert!(texts.contains(&"65%"));

        let nan_row = super::progress_row::<()>("Unknown", f32::NAN);
        assert!(nan_row.fraction.is_finite() && nan_row.fraction == 0.0);
    }

    fn spin_submit(
        focus: &mut crate::focus::Focus,
        node: &mut Node<f64>,
        text: &str,
        blur: bool,
    ) -> Vec<f64> {
        let mut typesetter = meridian_text::Typesetter::default();
        let mut send = |keysym: crate::Keysym, modifiers: crate::Modifiers, chars: &str| {
            let mut told = Vec::new();
            focus.key(
                node,
                &crate::Keystroke {
                    keysym,
                    plain: keysym,
                    latin_keysym: Some(keysym),
                    keycode: 0,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    text: chars.to_owned(),
                },
                &mut typesetter,
                &mut told,
            );
            told
        };
        let ctrl = crate::Modifiers {
            control: true,
            ..crate::Modifiers::default()
        };
        send(crate::Keysym::a, ctrl, "");
        for ch in text.chars() {
            let sym = crate::Keysym::new(u32::from(ch));
            send(sym, crate::Modifiers::default(), &ch.to_string());
        }
        let finish = if blur {
            crate::Keysym::Tab
        } else {
            crate::Keysym::Return
        };
        send(finish, crate::Modifiers::default(), "")
    }

    #[test]
    #[expect(
        clippy::allow_attributes,
        reason = "float_cmp in tests differs across clippy versions"
    )]
    #[allow(clippy::float_cmp, reason = "exact finite values")]
    fn spin_controls_reject_non_finite_input_and_guard_steps_within() {
        let steps = Steps::new(1.0, 10.0, 1.0);
        assert_eq!(steps.within(f64::NAN), 1.0);
        assert_eq!(steps.within(f64::INFINITY), 10.0);
        assert_eq!(steps.within(f64::NEG_INFINITY), 1.0);
        let wrapped = steps.wrapping();
        assert_eq!(wrapped.within(f64::NAN), 1.0);
        assert_eq!(wrapped.within(f64::INFINITY), 1.0);
        assert_eq!(wrapped.within(f64::NEG_INFINITY), 10.0);

        for view in [
            crate::View::from(spin_row("Count", 5.0, steps, |n| n)),
            crate::View::from(super::spin_button(5.0, steps, |n| n)),
        ] {
            let mut node = drawn(view, 400.0, 80.0);
            let mut focus = crate::focus::Focus::default();
            let mut typesetter = meridian_text::Typesetter::default();
            focus.keyboard(true);
            focus.key(
                &mut node,
                &crate::Keystroke {
                    keysym: crate::Keysym::Tab,
                    plain: crate::Keysym::Tab,
                    latin_keysym: Some(crate::Keysym::Tab),
                    keycode: 0,
                    pressed: true,
                    repeat: false,
                    modifiers: crate::Modifiers::default(),
                    text: String::new(),
                },
                &mut typesetter,
                &mut Vec::new(),
            );
            for bad in ["NaN", "nan", "inf", "-inf", "Infinity"] {
                let got = spin_submit(&mut focus, &mut node, bad, false);
                assert!(got.is_empty(), "{bad} must be rejected, got {got:?}");
            }
            assert_eq!(spin_submit(&mut focus, &mut node, "8", false), [8.0]);
            let blurred = spin_submit(&mut focus, &mut node, "NaN", true);
            assert!(
                blurred.is_empty(),
                "blurring NaN must be rejected, got {blurred:?}"
            );
        }
    }

    #[test]
    fn toggle_group_uses_inner_padding_segment_spacing_and_aligned_thumb() {
        let pad = super::TOGGLE_PADDING;
        for chosen in 0..3 {
            let group = super::toggle_group(
                [
                    super::Toggle::text("Day", 0),
                    super::Toggle::text("Week", 1),
                    super::Toggle::text("Month", 2),
                ],
                Some(chosen),
            );
            let root = drawn(group, 400.0, 80.0);
            let track = keyed(&root, Key::of("track")).expect("track");
            let buttons = keyed(&root, Key::of("buttons")).expect("buttons");
            let thumb = keyed(&root, Key::of("thumb")).expect("thumb");

            assert!((track.place.x - pad).abs() < 0.01, "left padding");
            assert!((track.place.y - pad).abs() < 0.01, "top padding");
            assert!((buttons.place.x - pad).abs() < 0.01, "buttons left padding");
            assert!((buttons.place.y - pad).abs() < 0.01, "buttons top padding");
            assert!(
                ((root.place.width - (buttons.place.x + buttons.place.width)) - pad).abs() < 0.01,
                "right padding"
            );
            assert!(
                ((root.place.height - (buttons.place.y + buttons.place.height)) - pad).abs() < 0.01,
                "bottom padding"
            );
            assert!((root.place.height - super::TOGGLE).abs() < 0.01);

            for pair in buttons.children.windows(2) {
                let gap = pair[1].place.x - (pair[0].place.x + pair[0].place.width);
                assert!(
                    (gap - pad).abs() < 0.01,
                    "inter-segment clearance must be {pad}, got {gap}"
                );
            }

            let active = &buttons.children[chosen];
            assert!(
                ((track.place.x + thumb.place.x) - (buttons.place.x + active.place.x)).abs() < 0.01
            );
            assert!(
                ((track.place.y + thumb.place.y) - (buttons.place.y + active.place.y)).abs() < 0.01
            );
            assert!((thumb.place.width - active.place.width).abs() < 0.01);
            assert!((thumb.place.height - active.place.height).abs() < 0.01);
        }
    }

    #[test]
    fn row_menus_expose_accessible_item_names() {
        use meridian_style::{Choices, Style};

        use crate::access::{self, Role};

        let style = Style::new(Choices::default());

        let choice_root = drawn(
            super::choice_menu(&["Small".to_owned(), "Large".to_owned()], 1, |i| i)
                .styled_in(&style),
            240.0,
            200.0,
        );
        let choice_tree = access::tree(&choice_root, (Role::Window, ""), None, &[]);
        let choice_names: Vec<Option<&str>> = choice_tree
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == accesskit::Role::MenuItemRadio)
            .map(|(_, node)| node.label())
            .collect();
        assert_eq!(
            choice_names,
            [Some("Small"), Some("Large")],
            "choice_menu items must carry accessible_name"
        );

        let choices = [
            super::Choice {
                icon: None,
                name: "Editor".to_owned(),
            },
            super::Choice {
                icon: None,
                name: "Viewer".to_owned(),
            },
        ];
        let combo = super::search_combo_row("App", &choices, Some(0), "", |_| 0, |i| i + 1);
        let combo_popup = combo.menu.expect("search combo popup").styled_in(&style);
        let combo_root = drawn(combo_popup, 300.0, 240.0);
        let combo_tree = access::tree(&combo_root, (Role::Window, ""), None, &[]);
        let combo_names: Vec<Option<&str>> = combo_tree
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == accesskit::Role::MenuItemRadio)
            .map(|(_, node)| node.label())
            .collect();
        assert_eq!(
            combo_names,
            [Some("Editor"), Some("Viewer")],
            "search_combo_row items must carry accessible_name"
        );
    }

    #[test]
    fn progress_row_and_disabled_expander_expose_accessible_state() {
        use meridian_style::{Choices, Style};

        use crate::access::{self, Role};

        let style = Style::new(Choices::default());

        let progress_view: crate::View<()> = super::progress_row("Disk", 0.75).warn_at(0.7).into();
        let progress_root = drawn(progress_view.styled_in(&style), 320.0, 80.0);
        let progress_tree = access::tree(&progress_root, (Role::Window, ""), None, &[]);
        let indicators: Vec<_> = progress_tree
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == accesskit::Role::ProgressIndicator)
            .map(|(_, node)| node)
            .collect();
        assert_eq!(
            indicators.len(),
            1,
            "ProgressRow with warn_at must preserve ProgressIndicator role"
        );
        assert_eq!(indicators[0].numeric_value(), Some(75.0));
        assert_eq!(indicators[0].min_numeric_value(), Some(0.0));
        assert_eq!(indicators[0].max_numeric_value(), Some(100.0));

        let disabled_expander: crate::View<i32> =
            super::expander_row("Advanced", [super::list_row("Inner")])
                .on_expand(false, 0)
                .enable_switch(false, 1)
                .into();
        let disabled_root = drawn(disabled_expander.styled_in(&style), 320.0, 120.0);
        let disabled_tree = access::tree(&disabled_root, (Role::Window, ""), None, &[]);
        assert!(
            disabled_tree
                .nodes
                .iter()
                .all(|(_, node)| node.is_expanded().is_none()
                    && !node.supports_action(accesskit::Action::Expand)
                    && !node.supports_action(accesskit::Action::Collapse)),
            "controlled ExpanderRow with enable_switch(false) must not expose expanded state"
        );

        let enabled_expander: crate::View<i32> =
            super::expander_row("Advanced", [super::list_row("Inner")])
                .on_expand(false, 0)
                .enable_switch(true, 1)
                .into();
        let enabled_root = drawn(enabled_expander.styled_in(&style), 320.0, 120.0);
        let enabled_tree = access::tree(&enabled_root, (Role::Window, ""), None, &[]);
        assert!(
            enabled_tree
                .nodes
                .iter()
                .any(|(_, node)| node.is_expanded() == Some(false)),
            "controlled ExpanderRow with enable_switch(true) keeps expanded state"
        );
    }

    fn collect_ring_rects<M>(
        node: &Node<M>,
        found: &mut Vec<(meridian_canvas::Rect, crate::tree::Place)>,
    ) {
        if let Some((_, meridian_canvas::NodeData::Rectangle(rect))) = &node.sent.ring {
            found.push((rect.rect, node.place));
        }
        for child in &node.children {
            collect_ring_rects(child, found);
        }
    }

    #[test]
    fn entry_pill_focus_rings_stay_within_bounds_like_spin_button() {
        use meridian_style::{Choices, Style};

        use crate::draw::{Ids, drawn_with};

        let style = Style::new(Choices::default());
        let steps = Steps::new(0.0, 10.0, 1.0);
        let cases: Vec<(&str, crate::View<()>)> = vec![
            ("spin_button", super::spin_button(1.0, steps, |_| ()).into()),
            (
                "entry_row",
                super::entry_row("Display Name", crate::entry("Alice")).into(),
            ),
            (
                "spin_row",
                super::spin_row("Port", 1.0, steps, |_| ()).into(),
            ),
            (
                "search_entry",
                super::search_entry("", "Search", |_| ()).into(),
            ),
            ("text_area", super::text_area("Notes").into()),
            (
                "color_chooser",
                crate::dialog::color_chooser("Color", None, "#112233", |_| (), |_| (), ()),
            ),
        ];

        for (name, view) in cases {
            let mut node = drawn(view.styled_in(&style), 400.0, 400.0);
            let mut focus = crate::focus::Focus::default();
            let mut typesetter = meridian_text::Typesetter::default();
            focus.keyboard(true);
            focus.show();
            let entry_id = find_entry_id(&node).expect("entry inside pill");
            focus.focus_on(entry_id);
            focus.mark(&mut node);
            drawn_with(
                &mut node,
                &mut typesetter,
                &mut Ids::default(),
                &mut Vec::new(),
            );

            let mut rings = Vec::new();
            collect_ring_rects(&node, &mut rings);
            assert!(!rings.is_empty(), "{name}: expected a drawn focus ring");
            for (ring, place) in rings {
                assert!(
                    ring.x >= 0.0
                        && ring.y >= 0.0
                        && (ring.width - place.width).abs() < 0.01
                        && (ring.height - place.height).abs() < 0.01,
                    "{name}: focus ring {ring:?} must stay within pill bounds {}x{}",
                    place.width,
                    place.height
                );
            }
        }
    }

    fn find_entry_id<M>(node: &Node<M>) -> Option<meridian_canvas::NodeId> {
        if matches!(node.shown, crate::tree::Shown::Entry(_)) {
            return crate::input::id_of(node);
        }
        node.children.iter().find_map(find_entry_id)
    }
}
