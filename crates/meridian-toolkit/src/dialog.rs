//! What a window shows over what is in it for a moment: a dialog on a
//! sheet, an alert asking for an answer, and a toast telling of something
//! done, and a choice of colors, with the shade dimming the window under
//! all but the toast. In a window too narrow for them, dialogs and alerts
//! lie along its bottom.

use std::time::Duration;

use meridian_style::{DISABLED, Scheme, Tier};
use meridian_text::Font;

use crate::{controls, paint};

use crate::access::Role;
use crate::button::button;
use crate::view::{
    Align, Insets, IntoView, Key, Keysym, Kind, Paint, Sink, View, Widget, WidgetAccess,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, column, empty, entry, grid, icon, label,
    overlay, responsive, row,
};

/// How round a dialog's sheet is, and an alert's.
pub const SHEET_RADIUS: f32 = 18.0;
pub(crate) const ALERT_RADIUS: f32 = 18.0;
pub(crate) const ALERT_WIDTH: f32 = 372.0;
pub(crate) const ALERT_SIDES: f32 = 24.0;
pub(crate) const ALERT_TOP: f32 = 32.0;
pub(crate) const ANSWER_SPACING: f32 = 12.0;
pub(crate) const DIALOG_ROOM: f32 = 24.0;
pub(crate) const BOTTOM_INSET: f32 = 8.0;
pub(crate) const BOTTOM_RADIUS: f32 = 20.0;
pub(crate) const BOTTOM_ANSWER: f32 = 50.0;
pub(crate) const BOTTOM_ANSWER_SPACING: f32 = 10.0;
pub(crate) const DIALOG_HEADER: f32 = 47.0;
pub(crate) const TOAST: f32 = 40.0;
pub(crate) const TOAST_BOTTOM: f32 = 24.0;
pub(crate) const TOAST_SIDES: f32 = 12.0;
const PALETTE: [[u32; 5]; 9] = [
    [0x99c1f1, 0x62a0ea, 0x3584e4, 0x1c71d8, 0x1a5fb4],
    [0x8ff0a4, 0x57e389, 0x33d17a, 0x2ec27e, 0x26a269],
    [0xf9f06b, 0xf8e45c, 0xf6d32d, 0xf5c211, 0xe5a50a],
    [0xffbe6f, 0xffa348, 0xff7800, 0xe66100, 0xc64600],
    [0xf66151, 0xed333b, 0xe01b24, 0xc01c28, 0xa51d2d],
    [0xdc8add, 0xc061cb, 0x9141ac, 0x813d9c, 0x613583],
    [0xcdab8f, 0xb5835a, 0x986a44, 0x865e3c, 0x63452c],
    [0xffffff, 0xf6f5f4, 0xdeddda, 0xc0bfbc, 0x9a9996],
    [0x77767b, 0x5e5c64, 0x3d3846, 0x241f31, 0x000000],
];
pub(crate) const SWATCH: f32 = 36.0;
pub(crate) const SWATCH_SPACING: f32 = 6.0;

/// How an alert's answer looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Plain,
    /// The one most asked for, filled with the accent.
    Suggested,
    /// One that loses something, filled with red.
    Destructive,
}

/// The window shaded under a dialog, which takes presses meant for what
/// is under it, telling `dismissed` of one.
#[track_caller]
pub fn scrim<M: Clone>(dismissed: Option<M>) -> View<M> {
    scrim_sink(dismissed.map(Sink::Tell))
}

#[track_caller]
pub(crate) fn scrim_sink<M: Clone>(dismissed: Option<Sink<M>>) -> View<M> {
    let shade = empty()
        .expand()
        .background(Paint::styled(|style| {
            Paint::Color(match style.scheme {
                Scheme::Light => [0.0, 0.0, 0.024, 0.14],
                Scheme::Dark => [0.0, 0.0, 0.024, 0.5],
            })
        }))
        .input_region()
        .hidden_from_access();
    match dismissed {
        Some(dismissed) => dismissed.attach_press(shade),
        None => shade,
    }
}

#[track_caller]
fn sheet<M>(radius: f32, width: f32, content: View<M>) -> View<M> {
    let along_bottom = empty()
        .radius(BOTTOM_RADIUS)
        .clip()
        .dialog()
        .align(Align::Fill, Align::End)
        .margin(Insets {
            top: BOTTOM_INSET,
            right: BOTTOM_INSET,
            bottom: BOTTOM_INSET,
            left: BOTTOM_INSET,
        });
    crate::overlay![content]
        .min_size(width, 0.0)
        .max_width(width)
        .radius(radius)
        .clip()
        .styled(|look, style| look.box_shadow = Some(controls::cast(style.shadows.dialog)))
        .background(paint::WINDOW)
        .foreground(paint::ON_WINDOW)
        .input_region()
        .align(Align::Center, Align::Center)
        .below_width(width + 2.0 * DIALOG_ROOM, along_bottom)
}

pub(crate) const BANNER_HEIGHT: f32 = 48.0;

/// A dialog titled `title` over `content`, `width` wide, a button and
/// Escape closing it telling `close`.
#[track_caller]
pub fn dialog<M: Clone>(
    title: impl Into<String>,
    width: f32,
    close: M,
    content: impl IntoView<M>,
) -> View<M> {
    dialog_sink(title, width, Sink::Tell(close), content)
}

#[track_caller]
pub(crate) fn dialog_sink<M: Clone>(
    title: impl Into<String>,
    width: f32,
    close: Sink<M>,
    content: impl IntoView<M>,
) -> View<M> {
    let content = content.into();
    let title: String = title.into();
    let escaped = close.clone();
    let close = crate::window_buttons::close_button_sink(close)
        .align(Align::End, Align::Center)
        .margin(Insets {
            right: 12.0,
            ..Insets::default()
        })
        .key("close");
    let header = crate::overlay![heading(title.clone(), 48.0), close,]
        .min_size(0.0, DIALOG_HEADER)
        .window_handle()
        .key("header");
    let view = sheet(
        SHEET_RADIUS,
        width,
        crate::column![header, content.expand().key("content")].into(),
    )
    .role(Role::Dialog)
    .accessible_name(title)
    .modal();
    escaped.attach_shortcut(view, "Escape")
}

#[track_caller]
fn heading<M>(title: String, end: f32) -> View<M> {
    let sides = end.max(ALERT_SIDES);
    label(title)
        .font(Font::HEADING)
        .ellipsize()
        .align(Align::Center, Align::Center)
        .margin(Insets {
            left: sides,
            right: sides,
            ..Insets::default()
        })
        .into()
}

/// A dialog titled `title` over `content`, `width` wide, asking for
/// something to be filled in: its answers at its end under the content,
/// `cancel`, telling its message as Escape does too, and the suggested
/// `confirm` after it, pressed only while it has one.
#[track_caller]
pub fn form_dialog<M: Clone>(
    title: impl Into<String>,
    width: f32,
    cancel: (String, M),
    confirm: (String, Option<M>),
    content: impl IntoView<M>,
) -> View<M> {
    let content = content.into();
    let escaped = cancel.1.clone();
    let cancel = button(cancel.0).on_press(cancel.1).key("cancel");
    let confirm = match confirm.1 {
        Some(pressed) => button(confirm.0).suggested().on_press(pressed),
        // A button still, though it does nothing yet.
        None => button(confirm.0)
            .suggested()
            .enabled(false)
            .opacity(DISABLED)
            .role(Role::Button),
    }
    .key("confirm");
    let title: String = title.into();
    let header = crate::overlay![heading(title.clone(), ALERT_SIDES)]
        .min_size(0.0, DIALOG_HEADER)
        .window_handle()
        .key("header");
    let answers = crate::row![cancel, confirm]
        .spacing(ANSWER_SPACING)
        .align(Align::End, Align::Center)
        .margin(Insets {
            top: 0.0,
            right: ALERT_SIDES,
            bottom: ALERT_SIDES,
            left: ALERT_SIDES,
        })
        .key("answers");
    sheet(
        SHEET_RADIUS,
        width,
        crate::column![header, content.expand().key("content"), answers].into(),
    )
    .role(Role::Dialog)
    .accessible_name(title)
    .modal()
    .shortcut("Escape", escaped)
}

/// An alert, from [`alert`]: its heading over its body, a view under
/// them if it has one, then its answers side by side, each telling its
/// message.
#[must_use]
pub struct Alert<M> {
    sheet: View<M>,
    heading: String,
    body: String,
    content: Option<View<M>>,
    answers: Vec<(String, Answer, M)>,
}

/// An alert headed `heading`, with no answers yet.
#[track_caller]
pub fn alert<M>(heading: impl Into<String>) -> Alert<M> {
    Alert {
        sheet: sheet(ALERT_RADIUS, ALERT_WIDTH, empty()).modal(),
        heading: heading.into(),
        body: String::new(),
        content: None,
        answers: Vec::new(),
    }
}

impl<M> Alert<M> {
    /// What it says under its heading; none while empty.
    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    /// A view under its body, such as a field to fill in.
    pub fn content(mut self, content: impl IntoView<M>) -> Self {
        self.content = Some(content.into());
        self
    }

    /// An answer labeled `label` after those it has, telling `answered`.
    pub fn answer(mut self, label: impl Into<String>, look: Answer, answered: M) -> Self {
        self.answers.push((label.into(), look, answered));
        self
    }

    /// `answers` after those it has, each its label, look and message.
    pub fn answers(mut self, answers: impl IntoIterator<Item = (String, Answer, M)>) -> Self {
        self.answers.extend(answers);
        self
    }
}

impl<M: Clone> From<Alert<M>> for View<M> {
    fn from(alert: Alert<M>) -> Self {
        let Alert {
            mut sheet,
            heading,
            body,
            content,
            answers,
        } = alert;
        let access = sheet.handlers.access_mut();
        access.role.get_or_insert(Role::AlertDialog);
        access.name.get_or_insert(heading.clone());
        access.description.get_or_insert(body.clone());
        let mut message: Vec<View<M>> = Vec::new();
        if !heading.is_empty() {
            message.push(
                label(heading)
                    .font(Font::TITLE)
                    .wrap()
                    .centered()
                    .key("heading")
                    .into(),
            );
        }
        if !body.is_empty() {
            message.push(label(body).wrap().centered().key("body").into());
        }
        if let Some(content) = content {
            message.push(content.margin(Insets {
                top: 8.0,
                ..Insets::default()
            }));
        }
        let message = column(message).spacing(10.0).margin(Insets {
            top: ALERT_TOP,
            right: ALERT_SIDES,
            bottom: 9.0,
            left: ALERT_SIDES,
        });
        let answer = |at: usize, (text, look, pressed): (String, Answer, M), along_bottom: bool| {
            let button = button(text).large();
            let button = match look {
                Answer::Plain => button,
                Answer::Suggested => button.suggested(),
                Answer::Destructive if along_bottom => button.foreground(paint::DESTRUCTIVE_TEXT),
                Answer::Destructive => button.destructive(),
            };
            let button = if along_bottom {
                button
                    .on_glass()
                    .min_size(0.0, BOTTOM_ANSWER)
                    .radius(BOTTOM_ANSWER / 2.0)
            } else {
                button
            }
            .on_press(pressed)
            .expand_width()
            .key(("answer", at));
            if at == 0 {
                button.focus_on_show()
            } else {
                button
            }
        };
        let beside = row(answers
            .iter()
            .cloned()
            .enumerate()
            .map(|(at, said)| answer(at, said, false)))
        .homogeneous()
        .spacing(ANSWER_SPACING);
        let stacked = column(
            answers
                .into_iter()
                .enumerate()
                .map(|(at, said)| answer(at, said, true)),
        )
        .spacing(BOTTOM_ANSWER_SPACING);
        let answers = responsive(ALERT_WIDTH + 2.0 * DIALOG_ROOM, stacked, beside).margin(Insets {
            top: 12.0,
            right: ALERT_SIDES,
            bottom: ALERT_SIDES,
            left: ALERT_SIDES,
        });
        sheet.kind = Kind::Overlay(vec![
            crate::column![message.key("message"), answers.key("answers")].into(),
        ]);
        sheet
    }
}

impl<M: Clone> IntoView<M> for Alert<M> {}

impl<M: Clone> Widget for Alert<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            sheet: change(self.sheet),
            ..self
        }
    }
}

/// A toast, from [`toast`]: what it tells along the bottom of the window,
/// with a button doing something about it if it has one, and a button
/// closing it.
#[must_use]
pub struct Toast<M> {
    bar: View<M>,
    text: String,
    action: Option<(String, Sink<M>)>,
    dismissed: Sink<M>,
    timeout: Option<Duration>,
}

/// A toast along the bottom of the window telling `text`, closed by its
/// button telling `dismissed`.
#[track_caller]
pub fn toast<M>(text: impl Into<String>, dismissed: M) -> Toast<M> {
    toast_sink(text, Sink::Tell(dismissed))
}

#[track_caller]
pub(crate) fn toast_sink<M>(text: impl Into<String>, dismissed: Sink<M>) -> Toast<M> {
    Toast {
        bar: overlay(Vec::<View<M>>::new())
            .min_size(0.0, TOAST)
            .radius(TOAST / 2.0)
            .part(Tier::Menu)
            .align(Align::Center, Align::End)
            .margin(Insets {
                top: TOAST_SIDES,
                right: TOAST_SIDES,
                bottom: TOAST_BOTTOM,
                left: TOAST_SIDES,
            }),
        text: text.into(),
        action: None,
        dismissed,
        timeout: None,
    }
}

impl<M> Toast<M> {
    /// A button labeled `label` before its close button, telling
    /// `pressed`.
    pub fn action(mut self, label: impl Into<String>, pressed: M) -> Self {
        self.action = Some((label.into(), Sink::Tell(pressed)));
        self
    }

    pub(crate) fn action_sink(mut self, label: impl Into<String>, pressed: Sink<M>) -> Self {
        self.action = Some((label.into(), pressed));
        self
    }

    /// Closes it too once it has shown for `after`, telling `dismissed`.
    /// The pointer or a finger on it holds it, and it waits all of `after`
    /// again once they leave; another text shown in it starts the wait
    /// again too.
    pub fn timeout(mut self, after: Duration) -> Self {
        self.timeout = Some(after);
        self
    }
}

impl<M: Clone> From<Toast<M>> for View<M> {
    fn from(toast: Toast<M>) -> Self {
        let Toast {
            mut bar,
            text,
            action,
            dismissed,
            timeout,
        } = toast;
        if let Some(after) = timeout {
            bar = dismissed.clone().attach_expires(bar, after);
            bar.key.get_or_insert(Key::of(&text));
        }
        let close = crate::window_buttons::close_button_sink(dismissed).key("close");
        let action = action.map(|(text, pressed)| {
            pressed.attach_press(
                crate::overlay![
                    label(text)
                        .font(Font::HEADING)
                        .align(Align::Center, Align::Center)
                        .margin(Insets {
                            left: 10.0,
                            right: 10.0,
                            ..Insets::default()
                        })
                ]
                .min_size(0.0, 28.0)
                .radius(14.0)
                .hover_background(Paint::Foreground(0.15))
                .pressed_background(Paint::Foreground(0.3))
                .key("action"),
            )
        });
        let content = crate::row![
            label(text)
                .wrap()
                .align(Align::Start, Align::Center)
                .expand_width()
                .margin(Insets {
                    left: 6.0,
                    right: 6.0,
                    ..Insets::default()
                }),
            ..action,
            close,
        ]
        .spacing(6.0)
        .margin(Insets {
            top: 6.0,
            right: 6.0,
            bottom: 6.0,
            left: 12.0,
        });
        bar.kind = Kind::Overlay(vec![content.into()]);
        bar
    }
}

impl<M: Clone> IntoView<M> for Toast<M> {}

impl<M: Clone> Widget for Toast<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            bar: change(self.bar),
            ..self
        }
    }
}

/// `color` as `#rrggbb`.
pub fn hex(color: u32) -> String {
    format!("#{:06x}", color & 0x00ff_ffff)
}

/// A color written `#rrggbb` or `rrggbb`.
pub fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    (digits.len() == 6)
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

/// `color`, `0xrrggbb`, as 0..1 RGBA.
pub fn color_of(color: u32) -> [f32; 4] {
    let [_, red, green, blue] = color.to_be_bytes();
    let channel = |value: u8| f32::from(value) / 255.0;
    [channel(red), channel(green), channel(blue), 1.0]
}

/// A dialog titled `title` offering the palette's colors and one typed,
/// `text` as typed so far; the one `chosen` ticked. A color pressed, or
/// one typed and entered, tells `picked`.
#[track_caller]
pub fn color_chooser<M: Clone + 'static>(
    title: impl Into<String>,
    chosen: Option<u32>,
    text: &str,
    edited: impl Fn(String) -> M + 'static,
    picked: impl Fn(u32) -> M,
    close: M,
) -> View<M> {
    let swatches = PALETTE.iter().enumerate().flat_map(|(column, shades)| {
        let picked = &picked;
        shades.iter().enumerate().map(move |(at, &color)| {
            let tick = (chosen == Some(color)).then(|| {
                let light = color_of(color)[..3].iter().sum::<f32>() > 2.0;
                icon("object-select-symbolic", 16.0)
                    .foreground(if light {
                        [0.0, 0.0, 0.0, 0.8]
                    } else {
                        [1.0, 1.0, 1.0, 1.0]
                    })
                    .align(Align::Center, Align::Center)
            });
            overlay(tick)
                .min_size(SWATCH, SWATCH)
                .radius(SWATCH / 2.0)
                .background(color_of(color))
                .border(1.0, Paint::Foreground(0.15))
                .tooltip(hex(color))
                .on_press(picked(color))
                .role(Role::RadioButton)
                .toggled(chosen == Some(color))
                .cell(column, at, 1, 1)
                .key(color)
        })
    });
    let typed = parse_hex(text);
    let field = crate::overlay![
        entry(text)
            .placeholder("#rrggbb")
            .on_input(edited)
            .align(Align::Fill, Align::Center)
            .margin(Insets {
                left: 9.0,
                right: 9.0,
                ..Insets::default()
            })
    ]
    .min_size(0.0, 34.0)
    .radius(9.0)
    .background(Paint::Foreground(0.1))
    .focus_within()
    .expand_width()
    .key("field");
    let preview = empty()
        .min_size(34.0, 34.0)
        .radius(9.0)
        .background(typed.map_or([0.0; 4], color_of))
        .border(1.0, Paint::Foreground(0.15))
        .key("preview");
    let entered = typed.map(&picked);
    let custom = crate::row![preview, field]
        .spacing(6.0)
        .on_key(move |keystroke| {
            (keystroke.pressed && matches!(keystroke.keysym, Keysym::Return | Keysym::KP_Enter))
                .then(|| entered.clone())
                .flatten()
        });
    let content = crate::column![
        grid(swatches)
            .spacing(SWATCH_SPACING)
            .align(Align::Center, Align::Start)
            .key("palette"),
        custom.key("custom"),
    ]
    .spacing(18.0)
    .margin(Insets {
        top: 6.0,
        right: 18.0,
        bottom: 18.0,
        left: 18.0,
    });
    #[expect(clippy::cast_precision_loss, reason = "nine columns")]
    let columns = PALETTE.len() as f32;
    let width = columns * SWATCH + (columns - 1.0) * SWATCH_SPACING + 2.0 * 18.0;
    dialog(title, width, close, content)
}

/// A banner, from [`banner`]: a message that stays above a page's content
/// while what it tells is so, as that the app is offline, with a button
/// doing something about it if it has one.
#[must_use]
pub struct Banner<M> {
    bar: View<M>,
    text: String,
    action: Option<(String, M)>,
}

/// A banner telling `text` above a page's content.
#[track_caller]
pub fn banner<M>(text: impl Into<String>) -> Banner<M> {
    Banner {
        bar: overlay(Vec::<View<M>>::new())
            .min_size(0.0, BANNER_HEIGHT)
            .radius(BANNER_HEIGHT / 2.0)
            .background(crate::paint::ACCENT.opacity(0.2))
            .role(Role::Group),
        text: text.into(),
        action: None,
    }
}

impl<M> Banner<M> {
    /// A button labeled `label` at its end, telling `pressed`.
    pub fn action(mut self, label: impl Into<String>, pressed: M) -> Self {
        self.action = Some((label.into(), pressed));
        self
    }
}

impl<M> From<Banner<M>> for View<M> {
    fn from(banner: Banner<M>) -> Self {
        let Banner {
            mut bar,
            text,
            action,
        } = banner;
        let content = crate::row![
            label(text)
                .wrap()
                .align(Align::Start, Align::Center)
                .expand_width(),
            ..action.map(|(text, pressed)| button(text).on_press(pressed).key("action")),
        ]
        .spacing(12.0)
        .margin(Insets {
            top: 8.0,
            right: 8.0,
            bottom: 8.0,
            left: 16.0,
        });
        bar.kind = Kind::Overlay(vec![content.into()]);
        bar
    }
}

impl<M> IntoView<M> for Banner<M> {}

impl<M> Widget for Banner<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            bar: change(self.bar),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use meridian_canvas::{Edit, NodeData};
    use meridian_style::{Choices, Scheme, Style};

    use crate::{draw::drawn_edits, view::View};

    #[test]
    fn a_dialog_casts_a_dialog_s_shadow_its_header_moving_the_window_its_title_centred() {
        fn keyed(
            node: &crate::tree::Node<()>,
            key: crate::view::Key,
        ) -> Option<&crate::tree::Node<()>> {
            if node.key == Some(key) {
                return Some(node);
            }
            node.children.iter().find_map(|child| keyed(child, key))
        }
        let style = Style::new(Choices {
            scheme: Scheme::Dark,
            glass: false,
            ..Choices::default()
        });
        let dialog: View<()> = super::dialog("Properties", 400.0, (), crate::view::empty());
        let edits = drawn_edits(dialog.styled_in(&style), 600.0, 400.0);
        let shadow = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Shadow(shadow),
                ..
            } => Some(shadow),
            _ => None,
        });
        assert_eq!(
            shadow.map(|shadow| shadow.blur),
            Some(style.shadows.dialog.blur)
        );

        let mut node =
            crate::tree::Node::new(super::dialog("Properties", 400.0, (), crate::view::empty()));
        node.allocate(
            crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width: 600.0,
                height: 400.0,
            },
            &mut meridian_text::Typesetter::default(),
        );
        let header = keyed(&node, crate::view::Key::of("header")).expect("the header");
        assert!(
            header.handlers.get().is_some_and(|h| h.moves_window),
            "the header moves the window"
        );
        let title = &header.children[0].place;
        let middle = header.place.x + header.place.width / 2.0;
        assert!(
            (title.x + title.width / 2.0 - middle).abs() < 1.0,
            "the title at {title:?} in the middle of {:?}",
            header.place
        );
    }

    #[test]
    fn a_dialog_that_is_the_whole_of_its_window_fills_it_and_one_over_a_window_lies_along_its_bottom()
     {
        use crate::WidgetLayout;
        // On a surface as large as it asks for, as a window sized to its
        // view is.
        let laid = |dialog: View<()>| {
            let mut typesetter = meridian_text::Typesetter::default();
            let mut node = crate::tree::Node::new(dialog);
            let height = node
                .measure(crate::Axis::Down, Some(400.0), &mut typesetter)
                .1;
            let whole = crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height,
            };
            node.allocate_root(whole, &mut typesetter);
            (whole, node.place)
        };
        let (_, over) = laid(super::dialog("Rename", 400.0, (), crate::view::empty()));
        assert_eq!(
            (over.x, over.width),
            (8.0, 384.0),
            "along the bottom: {over:?}"
        );
        let (whole, card) =
            laid(super::dialog("Rename", 400.0, (), crate::view::empty()).whole_window());
        assert_eq!(card, whole);
    }

    #[test]
    fn a_toast_floats_in_the_shade_and_shadow_of_a_pill() {
        let style = Style::new(Choices {
            scheme: Scheme::Dark,
            app: true,
            ..Choices::default()
        });
        let toast: View<()> = super::toast("Saved", ()).into();
        let edits = drawn_edits(toast.styled_in(&style), 300.0, 100.0);
        let nodes: Vec<&NodeData> = edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node { node, .. } => Some(node),
                _ => None,
            })
            .collect();
        let fill = nodes.iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        assert_eq!(fill.map(|fill| fill.color), Some(style.sidebar.background));
        let shadow = nodes.iter().find_map(|node| match node {
            NodeData::Shadow(shadow) => Some(shadow),
            _ => None,
        });
        let shadow = shadow.expect("a shadow");
        assert_eq!(
            (shadow.offset.y, shadow.blur, shadow.color),
            (
                style.shadows.bar.y,
                style.shadows.bar.blur,
                style.shadows.bar.color
            )
        );
    }
}
